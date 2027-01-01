//! Windows 11 Media & Audio Intelligence (v2.1):
//! - Paired thread-level RAII COM guard (`CoInitializeEx` / `CoUninitialize`, P2-01).
//! - Persistent `AudioMonitor` caching `IMMDeviceEnumerator`, active endpoint ID, friendly name,
//!   PnP `ContainerId`, and `IAudioMeterInformation` across 110ms ticks (rebuilt only on endpoint
//!   change or error; zero sampling when paused/idle/hidden, P2-09 & P2-11).
//! - WinRT SMTC playback control respecting actual Play/Pause/Toggle capabilities and boolean
//!   acceptance results, with short-TTL retry for transient thumbnail failures and RAII `Close()`
//!   guards on every WinRT stream/reader (P2-02 & P2-10).

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::model::{ActiveAudioEndpoint, MediaSnapshot, MediaStatus};

const THUMB_FAIL_RETRY_TTL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct ThumbCache {
    key: String,
    data_url: Option<String>,
    fetched_at: Option<Instant>,
}

fn thumb_cache() -> &'static Mutex<ThumbCache> {
    static CELL: OnceLock<Mutex<ThumbCache>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(ThumbCache::default()))
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use base64::Engine;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    };
    use windows::Storage::Streams::{
        Buffer, DataReader, IRandomAccessStreamWithContentType, InputStreamOptions,
    };
    use windows::Win32::Devices::FunctionDiscovery::{
        PKEY_Device_ContainerId, PKEY_Device_FriendlyName,
    };
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, STGM_READ,
    };

    /// P2-01: Paired RAII COM apartment guard — matches `CoUninitialize` strictly to `S_OK`/`S_FALSE`.
    pub struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        pub fn enter() -> Option<Self> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Some(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                // Thread already initialized STA — COM/WinRT usable, do NOT uninitialize another owner's apartment.
                Some(Self {
                    should_uninit: false,
                })
            } else {
                None
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct StreamGuard(IRandomAccessStreamWithContentType);
    impl Drop for StreamGuard {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }

    struct DataReaderGuard(DataReader);
    impl Drop for DataReaderGuard {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }

    /// Persistent Core Audio + WASAPI Peak Monitor meant to live on one dedicated thread (P2-04, P2-09).
    /// `_com` is strictly the LAST field so COM interfaces release BEFORE `CoUninitialize()`.
    pub struct AudioMonitor {
        enumerator: Option<IMMDeviceEnumerator>,
        cached_endpoint_id: Option<String>,
        cached_endpoint: ActiveAudioEndpoint,
        cached_meter: Option<IAudioMeterInformation>,
        _com: Option<ComGuard>,
    }

    impl Drop for AudioMonitor {
        fn drop(&mut self) {
            // Explicitly drop all COM interface pointers before `_com` runs `CoUninitialize()`.
            self.cached_meter = None;
            self.cached_endpoint_id = None;
            self.enumerator = None;
        }
    }

    impl AudioMonitor {
        pub fn new() -> Self {
            let com = ComGuard::enter();
            let enumerator = if com.is_some() {
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
            } else {
                None
            };
            Self {
                enumerator,
                cached_endpoint_id: None,
                cached_endpoint: ActiveAudioEndpoint::default(),
                cached_meter: None,
                _com: com,
            }
        }

        fn ensure_enumerator(&mut self) -> Option<&IMMDeviceEnumerator> {
            self._com.as_ref()?;
            if self.enumerator.is_none() {
                self.enumerator =
                    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
            }
            self.enumerator.as_ref()
        }

        fn invalidate_endpoint(&mut self) {
            self.cached_endpoint_id = None;
            self.cached_endpoint = ActiveAudioEndpoint::default();
            self.cached_meter = None;
        }

        /// Checks default multimedia render endpoint ID; rebuilds PropertyStore & WASAPI meter
        /// ONLY when the default endpoint actually changed (eliminating 9x/s COM thrash).
        pub fn refresh_endpoint(&mut self, need_meter: bool) -> ActiveAudioEndpoint {
            let Some(enumerator) = self.ensure_enumerator().cloned() else {
                return ActiveAudioEndpoint::default();
            };

            unsafe {
                let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
                    self.invalidate_endpoint();
                    return ActiveAudioEndpoint::default();
                };

                let ep_id = device
                    .GetId()
                    .ok()
                    .and_then(|pw| {
                        let s = pw.to_string().ok();
                        CoTaskMemFree(Some(pw.0.cast()));
                        s
                    })
                    .unwrap_or_default();

                let changed = self.cached_endpoint_id.as_deref() != Some(ep_id.as_str());
                if changed {
                    let store = device.OpenPropertyStore(STGM_READ).ok();
                    let friendly = store
                        .as_ref()
                        .and_then(|st| st.GetValue(&PKEY_Device_FriendlyName).ok())
                        .and_then(|pv| {
                            let pwstr = PropVariantToStringAlloc(&pv).ok()?;
                            let s = pwstr.to_string().ok();
                            CoTaskMemFree(Some(pwstr.0.cast()));
                            s
                        })
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());

                    let container_id = store
                        .as_ref()
                        .and_then(|st| st.GetValue(&PKEY_Device_ContainerId).ok())
                        .and_then(|pv| {
                            let pwstr = PropVariantToStringAlloc(&pv).ok()?;
                            let s = pwstr.to_string().ok();
                            CoTaskMemFree(Some(pwstr.0.cast()));
                            s
                        })
                        .map(|s| {
                            s.trim()
                                .trim_start_matches('{')
                                .trim_end_matches('}')
                                .to_ascii_lowercase()
                        })
                        .filter(|s| !s.is_empty() && s != "00000000-0000-0000-0000-000000000000");

                    self.cached_endpoint_id = Some(ep_id);
                    self.cached_endpoint = ActiveAudioEndpoint {
                        name: friendly,
                        container_id,
                    };
                    self.cached_meter = None;
                }

                if need_meter && self.cached_meter.is_none() {
                    self.cached_meter = device
                        .Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
                        .ok();
                }
            }

            self.cached_endpoint.clone()
        }

        pub fn sample_peak_only(&mut self) -> f32 {
            if self.cached_meter.is_none() {
                self.refresh_endpoint(true);
            }
            if let Some(ref meter) = self.cached_meter {
                match unsafe { meter.GetPeakValue() } {
                    Ok(v) => return v.clamp(0.0, 1.0),
                    Err(_) => {
                        // Endpoint invalidated (e.g. headphones unplugged): refresh once and retry.
                        self.invalidate_endpoint();
                        self.refresh_endpoint(true);
                        if let Some(ref m2) = self.cached_meter
                            && let Ok(v) = unsafe { m2.GetPeakValue() }
                        {
                            return v.clamp(0.0, 1.0);
                        }
                    }
                }
            }
            0.0
        }

        pub fn query_smtc_snapshot(&mut self, allow_peak_sample: bool) -> MediaSnapshot {
            if self._com.is_none() {
                return MediaSnapshot::default();
            }

            // Refresh endpoint metadata cheaply (reuses cached friendly name & ContainerId unless device switched).
            let ep = self.refresh_endpoint(false);

            let Ok(mgr_op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            else {
                return MediaSnapshot {
                    active_output_name: ep.name,
                    active_output_container_id: ep.container_id,
                    ..Default::default()
                };
            };
            let Ok(mgr) = mgr_op.join() else {
                return MediaSnapshot {
                    active_output_name: ep.name,
                    active_output_container_id: ep.container_id,
                    ..Default::default()
                };
            };
            let Ok(session) = mgr.GetCurrentSession() else {
                return MediaSnapshot {
                    active_output_name: ep.name,
                    active_output_container_id: ep.container_id,
                    ..Default::default()
                };
            };

            let pb_info = session.GetPlaybackInfo().ok();
            let status = match pb_info.as_ref().and_then(|p| p.PlaybackStatus().ok()) {
                Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing) => {
                    MediaStatus::Playing
                }
                Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused) => {
                    MediaStatus::Paused
                }
                _ => MediaStatus::Idle,
            };

            // P2-12: Compute state-aware Play/Pause availability accurately!
            let (can_play_pause, can_next, can_prev) = pb_info
                .as_ref()
                .and_then(|p| p.Controls().ok())
                .map(|c| {
                    let can_toggle = c.IsPlayPauseToggleEnabled().unwrap_or(false);
                    let can_play = c.IsPlayEnabled().unwrap_or(false);
                    let can_pause = c.IsPauseEnabled().unwrap_or(false);
                    let pp = can_toggle
                        || if status == MediaStatus::Playing {
                            can_pause
                        } else {
                            can_play
                        };
                    (
                        pp,
                        c.IsNextEnabled().unwrap_or(false),
                        c.IsPreviousEnabled().unwrap_or(false),
                    )
                })
                .unwrap_or((false, false, false));

            let raw_aumid = session
                .SourceAppUserModelId()
                .map(|h| h.to_string_lossy().trim().to_string())
                .unwrap_or_default();
            let app_id = clean_app_id(&raw_aumid);

            let props = session
                .TryGetMediaPropertiesAsync()
                .and_then(|op| op.join())
                .ok();

            let title = props
                .as_ref()
                .and_then(|p| p.Title().ok())
                .map(|h| h.to_string_lossy().trim().to_string())
                .unwrap_or_default();
            let artist = props
                .as_ref()
                .and_then(|p| p.Artist().ok())
                .map(|h| h.to_string_lossy().trim().to_string())
                .unwrap_or_default();
            let album = props
                .as_ref()
                .and_then(|p| p.AlbumTitle().ok())
                .map(|h| h.to_string_lossy().trim().to_string())
                .unwrap_or_default();

            let effective_status = if title.is_empty() {
                MediaStatus::Idle
            } else {
                status
            };

            // P2-09: NEVER touch WASAPI meter when paused, idle, or hidden!
            let audio_peak = if allow_peak_sample && effective_status == MediaStatus::Playing {
                self.sample_peak_only()
            } else {
                0.0
            };

            let cache_key = format!("{raw_aumid}|{title}|{artist}|{album}");
            let thumbnail_data_url = if title.is_empty() {
                None
            } else {
                let now = Instant::now();
                let cached = {
                    let guard = thumb_cache().lock().unwrap_or_else(|e| e.into_inner());
                    if guard.key == cache_key {
                        // P2-10: Do NOT cache thumbnail failure (`None`) permanently — retry after 5s!
                        if guard.data_url.is_some()
                            || guard.fetched_at.is_some_and(|t| {
                                now.saturating_duration_since(t) < THUMB_FAIL_RETRY_TTL
                            })
                        {
                            Some(guard.data_url.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(hit) = cached {
                    hit
                } else {
                    let fetched = props.as_ref().and_then(read_thumbnail_data_url);
                    let mut guard = thumb_cache().lock().unwrap_or_else(|e| e.into_inner());
                    guard.key = cache_key;
                    guard.data_url = fetched.clone();
                    guard.fetched_at = Some(now);
                    fetched
                }
            };

            MediaSnapshot {
                status: effective_status,
                title,
                artist,
                album,
                app_id,
                raw_aumid,
                thumbnail_data_url,
                can_play_pause,
                can_next,
                can_prev,
                audio_peak,
                active_output_name: ep.name,
                active_output_container_id: ep.container_id,
            }
        }
    }

    fn read_thumbnail_data_url(
        props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
    ) -> Option<String> {
        let thumb = props.Thumbnail().ok()?;
        let raw_stream = thumb.OpenReadAsync().ok()?.join().ok()?;
        let stream = StreamGuard(raw_stream);
        let size = stream.0.Size().ok()? as usize;
        if size == 0 || size > 262_144 {
            return None;
        }
        let buf = Buffer::Create(size as u32).ok()?;
        let read_buf = stream
            .0
            .ReadAsync(&buf, size as u32, InputStreamOptions::ReadAhead)
            .ok()?
            .join()
            .ok()?;
        let len = read_buf.Length().ok()? as usize;
        if len == 0 {
            return None;
        }
        let raw_reader = DataReader::FromBuffer(&read_buf).ok()?;
        let reader = DataReaderGuard(raw_reader);
        let mut bytes = vec![0u8; len];
        reader.0.ReadBytes(&mut bytes).ok()?;

        let mime = if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
            "image/png"
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "image/jpeg"
        } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            "image/webp"
        } else {
            "image/jpeg"
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Some(format!("data:{mime};base64,{encoded}"))
    }

    /// P2-10: Invokes Play / Pause / Toggle / Next / Prev matching actual SMTC controls and checks bool acceptance.
    pub fn send_media_command(action: &str) -> Result<(), String> {
        let _com = ComGuard::enter().ok_or_else(|| "COM 初始化失败".to_string())?;
        let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|e| e.to_string())?;
        let session = mgr.GetCurrentSession().map_err(|e| e.to_string())?;

        let accepted = match action {
            "play_pause" => {
                let pb_info = session.GetPlaybackInfo().ok();
                let is_playing = pb_info.as_ref().and_then(|p| p.PlaybackStatus().ok())
                    == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
                let controls = pb_info.as_ref().and_then(|p| p.Controls().ok());
                let can_toggle = controls
                    .as_ref()
                    .and_then(|c| c.IsPlayPauseToggleEnabled().ok())
                    .unwrap_or(false);
                let can_play = controls
                    .as_ref()
                    .and_then(|c| c.IsPlayEnabled().ok())
                    .unwrap_or(false);
                let can_pause = controls
                    .as_ref()
                    .and_then(|c| c.IsPauseEnabled().ok())
                    .unwrap_or(false);

                if can_toggle {
                    session
                        .TryTogglePlayPauseAsync()
                        .map_err(|e| e.to_string())?
                        .join()
                        .map_err(|e| e.to_string())?
                } else if is_playing && can_pause {
                    session
                        .TryPauseAsync()
                        .map_err(|e| e.to_string())?
                        .join()
                        .map_err(|e| e.to_string())?
                } else if !is_playing && can_play {
                    session
                        .TryPlayAsync()
                        .map_err(|e| e.to_string())?
                        .join()
                        .map_err(|e| e.to_string())?
                } else {
                    return Err("当前媒体会话不支持该播放状态切换".into());
                }
            }
            "next" => session
                .TrySkipNextAsync()
                .map_err(|e| e.to_string())?
                .join()
                .map_err(|e| e.to_string())?,
            "prev" => session
                .TrySkipPreviousAsync()
                .map_err(|e| e.to_string())?
                .join()
                .map_err(|e| e.to_string())?,
            _ => return Err("unknown media action".into()),
        };

        if !accepted {
            return Err("媒体应用未接受该控制指令".into());
        }
        Ok(())
    }

    fn clean_app_id(raw: &str) -> String {
        let s = raw.trim();
        let lower = s.to_ascii_lowercase();
        if lower.contains("spotify") {
            "Spotify".into()
        } else if lower.contains("cloudmusic") {
            "网易云音乐".into()
        } else if lower.contains("qqmusic") {
            "QQ 音乐".into()
        } else if lower.contains("applemusic") {
            "Apple Music".into()
        } else if lower.contains("bodian") {
            "波点音乐".into()
        } else if lower.contains("360chromex") {
            "360ChromeX".into()
        } else if lower.contains("360chrome") {
            "360Chrome".into()
        } else if lower.contains("brave") {
            "Brave".into()
        } else if lower.contains("vivaldi") {
            "Vivaldi".into()
        } else if lower.contains("waterfox") {
            "Waterfox".into()
        } else if lower.contains("floorp") {
            "Floorp".into()
        } else if lower.contains("zen") && lower.contains("browser") {
            "Zen".into()
        } else if lower.contains("thebrowsercompany.arc") || lower == "arc" || lower == "arc.exe" {
            "Arc".into()
        } else if lower.contains("opera") {
            "Opera".into()
        } else if lower.contains("qqbrowser") {
            "QQBrowser".into()
        } else if lower.contains("quark") {
            "Quark".into()
        } else if lower.contains("centbrowser") {
            "CentBrowser".into()
        } else if lower.contains("chrome") {
            "Chrome".into()
        } else if lower.contains("msedge") || lower.contains("microsoftedge") {
            "Edge".into()
        } else if lower.contains("firefox") {
            "Firefox".into()
        } else if lower.contains("foobar") {
            "foobar2000".into()
        } else if lower.contains("potplayer") {
            "PotPlayer".into()
        } else if lower.contains("bilibili") {
            "Bilibili".into()
        } else {
            s.rsplit(['\\', '!'])
                .next()
                .unwrap_or(s)
                .trim_end_matches(".exe")
                .to_string()
        }
    }
}

/// Persistent single-thread Core Audio + SMTC monitor wrapper.
pub struct AudioMonitor {
    #[cfg(windows)]
    inner: win_impl::AudioMonitor,
}

impl Default for AudioMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioMonitor {
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            inner: win_impl::AudioMonitor::new(),
        }
    }

    pub fn query_media(&mut self, allow_peak_sample: bool) -> MediaSnapshot {
        #[cfg(windows)]
        {
            self.inner.query_smtc_snapshot(allow_peak_sample)
        }
        #[cfg(not(windows))]
        {
            let _ = allow_peak_sample;
            MediaSnapshot::default()
        }
    }

    pub fn sample_peak_only(&mut self) -> f32 {
        #[cfg(windows)]
        {
            self.inner.sample_peak_only()
        }
        #[cfg(not(windows))]
        {
            0.0
        }
    }
}

/// One-shot SMTC + Core Audio snapshot (used by CLI probe & immediate media control refresh).
pub fn query_media(allow_peak_sample: bool) -> MediaSnapshot {
    let mut monitor = AudioMonitor::new();
    monitor.query_media(allow_peak_sample)
}

pub fn query_active_audio_endpoint() -> ActiveAudioEndpoint {
    #[cfg(windows)]
    {
        let mut monitor = win_impl::AudioMonitor::new();
        monitor.refresh_endpoint(false)
    }
    #[cfg(not(windows))]
    {
        ActiveAudioEndpoint::default()
    }
}

pub fn control_media(action: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::send_media_command(action)
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err("SMTC media control requires Windows".into())
    }
}

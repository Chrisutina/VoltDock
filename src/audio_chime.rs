//! Subtle pure-Rust PCM WAV chime synthesizer played asynchronously via Win32 `PlaySoundW`.
//! Implements P1-11: strict priority aggregation (`Critical > Urgent > Plugin`), urgent preemption
//! (omitting `SND_NOSTOP` for Urgent/Critical so Plugin never swallows low-battery alerts),
//! and checked OS return status.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChimeKind {
    Plugin = 1,
    Urgent = 2,
    Critical = 3,
}

fn build_wav(kind: ChimeKind) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 22_050;
    let duration_sec = match kind {
        ChimeKind::Plugin => 0.25_f32,
        ChimeKind::Urgent => 0.32_f32,
        ChimeKind::Critical => 0.42_f32,
    };
    let num_samples = (SAMPLE_RATE as f32 * duration_sec) as usize;
    let data_bytes = (num_samples * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);

    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let mut phase = 0.0_f32;
    for i in 0..num_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let (freq, env) = match kind {
            ChimeKind::Plugin => {
                let glide = (t / 0.14).clamp(0.0, 1.0);
                let f = 523.25 * (783.99 / 523.25_f32).powf(glide);
                let attack = (t / 0.02).clamp(0.0, 1.0);
                let decay = ((duration_sec - t) / (duration_sec - 0.02))
                    .clamp(0.0, 1.0)
                    .powf(2.0);
                (f, 0.09 * attack * decay)
            }
            ChimeKind::Urgent => {
                let f = if t < 0.12 { 660.0 } else { 493.88 };
                let attack = (t / 0.015).clamp(0.0, 1.0);
                let decay = ((duration_sec - t) / (duration_sec - 0.015))
                    .clamp(0.0, 1.0)
                    .powf(1.8);
                (f, 0.10 * attack * decay)
            }
            ChimeKind::Critical => {
                // Crisp dual descending pulse for Critical <= 5%
                let f = if t < 0.11 {
                    740.0
                } else if t < 0.22 {
                    554.37
                } else {
                    440.0
                };
                let attack = (t / 0.012).clamp(0.0, 1.0);
                let decay = ((duration_sec - t) / (duration_sec - 0.012))
                    .clamp(0.0, 1.0)
                    .powf(1.6);
                (f, 0.12 * attack * decay)
            }
        };
        phase += std::f32::consts::TAU * freq / SAMPLE_RATE as f32;
        let sample = (phase.sin() * env * i16::MAX as f32) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

static PLUGIN_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static URGENT_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static CRITICAL_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static CRITICAL_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

/// Plays a subtle non-blocking chime directly from static memory via Win32 `PlaySoundW`.
/// Returns `true` if Windows accepted playback. Urgent/Critical preempt Plugin, while an active
/// Critical chime cannot be truncated mid-pulse by a lower-priority Urgent chime.
pub fn play_chime(kind: ChimeKind) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn PlaySoundW(psz_sound: *const u16, hmod: isize, fdw_sound: u32) -> i32;
        }
        const SND_ASYNC: u32 = 0x0001;
        const SND_NODEFAULT: u32 = 0x0002;
        const SND_MEMORY: u32 = 0x0004;
        const SND_NOSTOP: u32 = 0x0010;

        let now = crate::model::now_ms();
        if kind == ChimeKind::Urgent && now < CRITICAL_UNTIL_MS.load(Ordering::Acquire) {
            return false;
        }

        let buf = match kind {
            ChimeKind::Plugin => PLUGIN_WAV.get_or_init(|| build_wav(ChimeKind::Plugin)),
            ChimeKind::Urgent => URGENT_WAV.get_or_init(|| build_wav(ChimeKind::Urgent)),
            ChimeKind::Critical => CRITICAL_WAV.get_or_init(|| build_wav(ChimeKind::Critical)),
        };
        let flags = match kind {
            ChimeKind::Plugin => SND_MEMORY | SND_ASYNC | SND_NODEFAULT | SND_NOSTOP,
            ChimeKind::Urgent | ChimeKind::Critical => SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        };
        let ok = unsafe { PlaySoundW(buf.as_ptr() as *const u16, 0, flags) != 0 };
        if ok && kind == ChimeKind::Critical {
            CRITICAL_UNTIL_MS.store(now.saturating_add(440), Ordering::Release);
        }
        ok
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        false
    }
}

/// Halts any active asynchronous `PlaySoundW` buffer playback cleanly before process teardown.
pub fn stop_chimes() {
    #[cfg(windows)]
    {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn PlaySoundW(psz_sound: *const u16, hmod: isize, fdw_sound: u32) -> i32;
        }
        unsafe {
            let _ = PlaySoundW(std::ptr::null(), 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chime_priority_ordering_and_valid_wav_headers() {
        assert!(ChimeKind::Critical > ChimeKind::Urgent);
        assert!(ChimeKind::Urgent > ChimeKind::Plugin);
        for kind in [ChimeKind::Plugin, ChimeKind::Urgent, ChimeKind::Critical] {
            let wav = build_wav(kind);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(wav.len() > 44);
        }
    }
}

//! Root GPUI view (`VoltDockView`) delegating state transitions to the pure `HudState` reducer.
//! Implements:
//! - P0-02: Read-only fallback protection & checked preference persistence
//! - P1-01 / P1-03: Win32 WM_ENTERSIZEMOVE/EXITSIZEMOVE snapping + full `GeometryKey` cache
//! - P1-02: UI-thread verified input mode sync
//! - P1-16 / P1-17: Real GPUI Chinese IME `AliasEditor` entity with safe lifecycle transitions
//! - P1-21: Background downscaled 96px album art with explicit `Image::remove_asset(cx)` eviction
//! - P2-01 / P2-02: One-shot timers + visibility-gated frame clock + isolated `MediaPeakView`

pub mod alias_editor;
pub mod deck;
pub mod ecg;
pub mod gauges;
pub mod icons;
pub mod motion;
pub mod peak_view;
pub mod pill;
pub mod pixel_bar;
pub mod theme;

use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use gpui::{
    AppContext, Context, Entity, FocusHandle, Image, ImageFormat, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, ScrollHandle, Styled, Window, div, px,
};
use image::ImageReader;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::audio_chime::play_chime;
use crate::engine::{AlertToken, EngineEvent, EngineHandle};
use crate::hud_state::{DeckTab, HudEffect, HudState};
use crate::model::{
    DeviceBattery, DeviceKind, DockEdge, HudVisibility, MediaStatus, UnrecognizedDevice, now_ms,
};
use crate::prefs::{
    HudPreferences, ReadOnlyReason, TrackedScannedDevice, canonical_physical_key, load_preferences,
    restore_preferences, save_preferences,
};

use crate::ui::alias_editor::AliasEditor;
use crate::ui::deck::render_expanded_deck;
use crate::ui::motion::MotionEngine;
use crate::ui::peak_view::MediaPeakView;
use crate::ui::pill::render_collapsed_pill;
use crate::ui::theme::GlassTheme;
use crate::window_ctrl::{self, GeometryKey};

const MAX_ALBUM_ART_PIXELS: u64 = 16_000_000;
const ALBUM_ART_THUMB_DIM: u32 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NativeWindowPlan {
    resize: bool,
    visibility: Option<bool>,
    activate: bool,
}

impl NativeWindowPlan {
    // A later geometry-only event can supersede a queued show/hide or wakeup activation.
    // Reconcile from the latest state, not just the effects of the last event in the FIFO.
    fn for_hud(
        hud: &HudState,
        native_visible: bool,
        native_focused: bool,
        pending_activate: bool,
        geometry_dirty: bool,
        dragging: bool,
    ) -> Self {
        let visible = hud.effective_visible();
        let activate = pending_activate && visible && hud.expanded && !dragging && !native_focused;
        Self {
            resize: geometry_dirty && !dragging,
            visibility: (visible != native_visible).then_some(visible),
            activate,
        }
    }

    /// Run only on the owning UI thread, outside of GPUI entity borrows.
    /// Hide before shrinking, reveal after restoring final geometry, and activate last.
    fn apply<T>(self, hwnd: isize, resize: impl FnOnce() -> T) -> (Option<T>, bool) {
        if self.visibility == Some(false) {
            window_ctrl::set_window_visible(hwnd, false);
        }
        let result = self.resize.then(resize);
        if self.visibility == Some(true) {
            window_ctrl::set_window_visible(hwnd, true);
        }
        let activated = if self.activate {
            window_ctrl::activate_overlay_window(hwnd)
        } else {
            false
        };
        (result, activated)
    }
}

// Windows, not preferences.json, is the authority for this toggle. Keep the
// exact failed operation so a retry cannot invert it or save unrelated settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupAction {
    Reconcile,
    Read,
    Set(bool),
}

#[derive(Default)]
struct StartupControl {
    enabled: bool,
    failure: Option<(StartupAction, String)>,
}

impl StartupControl {
    fn run(&mut self, action: StartupAction) {
        let result = match action {
            StartupAction::Reconcile => crate::autostart::reconcile_on_startup(),
            StartupAction::Read => crate::autostart::is_enabled(),
            StartupAction::Set(target) => crate::autostart::set_enabled(target).map(|()| target),
        };
        if result.is_err()
            && matches!(action, StartupAction::Set(_))
            && let Ok(actual) = crate::autostart::is_enabled()
        {
            self.enabled = actual;
        }
        self.record(action, result);
    }

    fn record(&mut self, action: StartupAction, result: Result<bool, String>) {
        match result {
            Ok(enabled) => {
                self.enabled = enabled;
                // Passive tab refreshes must not discard a pending write or path repair.
                if action == StartupAction::Read {
                    match &self.failure {
                        Some((StartupAction::Set(target), _)) if *target != enabled => return,
                        Some((StartupAction::Reconcile, _)) => return,
                        _ => {}
                    }
                }
                self.failure = None;
            }
            Err(message) if action != StartupAction::Read || self.failure.is_none() => {
                self.failure = Some((action, message));
            }
            Err(_) => {}
        }
    }
}

pub struct VoltDockView {
    pub engine: Arc<EngineHandle>,
    pub hwnd: isize,
    pub focus_handle: FocusHandle,
    scroll_handles: [ScrollHandle; 3],
    pub hud: HudState,
    startup: StartupControl,
    pub motion: MotionEngine,
    pub first_backdrop_snapped: bool,

    pub alias_editor: Entity<AliasEditor>,
    pub pill_peak_view: Entity<MediaPeakView>,
    pub deck_peak_view: Entity<MediaPeakView>,

    pub media_art_key: Option<String>,
    pub media_art: Option<Arc<Image>>,
    pub media_art_gen: u64,

    pub started_at: Instant,
    pub last_geometry_key: Option<GeometryKey>,
    drag_origin_rect: Option<window_ctrl::PhysicalRect>,
    frame_time: Instant,
    continuous: bool,
    oneshot: Option<(Instant, gpui::Task<()>)>,
    geometry_gen: u64,
    geometry_retries: u8,
    pending_native_activate: bool,
    activation_retries: u8,
}

impl VoltDockView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        engine: Arc<EngineHandle>,
        hwnd: isize,
        prefs: HudPreferences,
        prefs_read_only: Option<ReadOnlyReason>,
        prefs_error: Option<String>,
        mut rx: UnboundedReceiver<EngineEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let initial_backdrop = engine.state.last_backdrop();
        let initial_scene = engine.state.last_scene();
        let initial_media = engine.state.last_media();

        let alias_editor = cx.new(|cx| AliasEditor::new(String::new(), cx));
        // Observe AliasEditor so Enter/Escape commit or cancel cleanly!
        cx.observe_in(&alias_editor, window, |this, ed, window, cx| {
            let (submit, cancel) = ed.update(cx, |e, _| {
                let s = std::mem::take(&mut e.pending_submit);
                let c = std::mem::take(&mut e.pending_cancel);
                (s, c)
            });
            if submit {
                this.commit_device_edit(window, cx);
            } else if cancel {
                this.cancel_device_edit(window, cx);
            }
        })
        .detach();

        let init_theme = GlassTheme::resolve(prefs.theme, &initial_backdrop, None, false);
        let pill_peak_view = cx.new(|_| MediaPeakView::new(init_theme.charge, 12.0));
        let deck_peak_view = cx.new(|_| MediaPeakView::new(init_theme.charge, 10.0));

        // Zero-polling event pump driven directly by EngineHandle's unbounded channel
        let pump_engine = Arc::clone(&engine);
        cx.spawn_in(window, async move |this, cx| {
            while let Some(ev) = rx.recv().await {
                match ev {
                    EngineEvent::RunOnMainThread(task) => {
                        task();
                    }
                    EngineEvent::ApplyInputMode(mode) => {
                        // P0-01 / P1-02: Execute SetWindowPos(SWP_FRAMECHANGED) OUTSIDE `this.update_in`
                        // (zero GPUI `AppCell` borrow held) so synchronous Win32 messages never re-enter!
                        pump_engine.state.apply_input_mode_on_ui_thread(mode);
                    }
                    EngineEvent::QuitRequested => {
                        let _ = cx.update(|_window, app| {
                            app.quit();
                        });
                        break;
                    }
                    other => {
                        let res = this.update_in(cx, |view, window, cx| {
                            view.handle_engine_event(other, window, cx);
                        });
                        if res.is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .detach();

        let mut startup = StartupControl::default();
        startup.run(StartupAction::Reconcile);

        let hud = HudState::new(
            prefs,
            prefs_read_only,
            prefs_error,
            initial_scene,
            initial_media,
            initial_backdrop,
        );
        let motion = MotionEngine::new(init_theme, hud.is_ghosted());

        let mut view = Self {
            engine,
            hwnd,
            focus_handle,
            scroll_handles: Default::default(),
            hud,
            startup,
            motion,
            first_backdrop_snapped: false,
            alias_editor,
            pill_peak_view,
            deck_peak_view,
            media_art_key: None,
            media_art: None,
            media_art_gen: 0,
            started_at: Instant::now(),
            last_geometry_key: None,
            drag_origin_rect: None,
            frame_time: Instant::now(),
            continuous: false,
            oneshot: None,
            geometry_gen: 0,
            geometry_retries: 0,
            pending_native_activate: false,
            activation_retries: 0,
        };
        view.sync_toggle_motion();

        // Consume telemetry exclusively in FIFO order, including events queued before window creation.
        // Leave the surface transparent until the first sample, with a bounded startup fallback.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = this.update_in(cx, |view, _, cx| {
                if !view.first_backdrop_snapped {
                    view.first_backdrop_snapped = true;
                    cx.notify();
                }
            });
        })
        .detach();
        view.sync_motion_targets(false, window, cx);
        view.sync_window_geometry(window, cx, true);
        view
    }

    fn sync_toggle_motion(&mut self) {
        let p = &self.hud.prefs;
        self.motion
            .sync_toggle("tog-autostart", self.startup.enabled);
        self.motion.sync_toggle("tog-game", p.auto_game_mode);
        self.motion.sync_toggle("tog-cinema", p.auto_cinema_hide);
        self.motion.sync_toggle("tog-alt", p.alt_peek_enabled);
        self.motion.sync_toggle("tog-media", p.media_pill_enabled);
        self.motion.sync_toggle("tog-sound", p.alert_sound_enabled);
        self.motion
            .sync_toggle("tog-sysbat", p.include_system_battery);
        self.motion
            .sync_toggle("tog-airpods", p.experimental_airpods_ble);
    }

    fn sync_motion_targets(
        &mut self,
        snap_if_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let target = GlassTheme::resolve(
            self.hud.prefs.theme,
            &self.hud.backdrop,
            self.hud.last_resolved_tone,
            self.hud.has_sampled_backdrop,
        );
        self.hud.last_resolved_tone = Some(target.tone);

        if snap_if_first && !self.first_backdrop_snapped && self.hud.has_sampled_backdrop {
            self.first_backdrop_snapped = true;
            self.motion.snap_theme(target);
        } else {
            self.motion.set_target_theme(target, now);
        }
        self.motion.set_ghost(self.hud.is_ghosted());
        self.motion.set_tab(self.hud.deck_tab.index(), now);

        self.hud.refresh_presentation();
        if let Some(hero) = self.hud.presentation.hero() {
            let pct = if hero.telemetry_unavailable {
                0.0
            } else {
                hero.percent.min(100) as f32
            };
            let animate_charge = self.hud.expanded
                && self.hud.deck_tab == DeckTab::Overview
                && self.hud.effective_visible()
                && window_ctrl::os_animations_enabled();
            self.motion.set_hero_percent(&hero.id, pct);
            self.motion.set_hero_charging(
                &hero.id,
                crate::telemetry_ui::is_live_charging(hero),
                animate_charge,
                now,
            );
        } else {
            self.motion.clear_hero();
        }
        self.sync_toggle_motion();
        self.ensure_animation_loop(window, cx);
    }

    pub fn trigger_click_pulse(
        &mut self,
        id: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.motion.trigger_click(id, Instant::now());
        self.ensure_animation_loop(window, cx);
        cx.notify();
    }

    pub fn anim_secs(&self) -> f32 {
        self.frame_time
            .saturating_duration_since(self.started_at)
            .as_secs_f32()
    }

    pub fn burst_progress(&self, id: &str) -> Option<f32> {
        let started = self.hud.plugin_bursts.get(id)?;
        let elapsed = self
            .frame_time
            .saturating_duration_since(*started)
            .as_secs_f32();
        if elapsed < 0.85 {
            Some(elapsed / 0.85)
        } else {
            None
        }
    }

    pub fn full_flash_progress(&self, id: &str) -> Option<f32> {
        let started = self.hud.full_flashes.get(id)?;
        let elapsed = self
            .frame_time
            .saturating_duration_since(*started)
            .as_secs_f32();
        if elapsed < 1.1 {
            Some(elapsed / 1.1)
        } else {
            None
        }
    }

    // Only input changes compute visibility. Frame callbacks never re-resolve targets.
    fn ensure_animation_loop(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.continuous = self.hud.needs_continuous_animation(now);
        if self.continuous || self.motion.is_active(now) {
            cx.notify();
        }
    }

    fn schedule_oneshot_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let Some(delay) = self.hud.next_oneshot_deadline(now) else {
            self.oneshot = None;
            return;
        };
        let deadline = now + delay;
        if self.oneshot.as_ref().is_some_and(|(t, _)| *t <= deadline) {
            return;
        }
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.oneshot.as_ref().map(|(d, _)| *d) != Some(deadline) {
                    return;
                }
                if let Some((_, task)) = view.oneshot.take() {
                    task.detach();
                }
                let eff = view.hud.tick_timers(Instant::now());
                view.run_effects(eff, window, cx);
            });
        });
        self.oneshot = Some((deadline, task));
    }

    fn run_effects(
        &mut self,
        effects: Vec<HudEffect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut need_geom = false;
        let mut need_notify = false;
        let mut persist = false;
        let mut sync_visibility = false;

        for ef in effects {
            match ef {
                HudEffect::SyncVisibility(_) => {
                    self.engine.state.set_manual_hidden(self.hud.manual_hidden);
                    sync_visibility = true;
                }
                HudEffect::SyncGeometry => need_geom = true,
                HudEffect::PlayChime(kind) => {
                    let _ = play_chime(kind);
                }
                HudEffect::ScheduleTimer(_) => {} // globally reconciled below
                HudEffect::PersistPreferences => persist = true,
                HudEffect::NotifyUi => need_notify = true,
            }
        }

        if persist {
            self.persist_preferences_checked(cx);
        }
        self.engine
            .state
            .set_expanded_overview(self.hud.expanded && self.hud.deck_tab == DeckTab::Overview);
        if !self.hud.expanded {
            self.engine.state.set_ghost_deck_pinned(false);
        }

        if !self.hud.expanded || !self.hud.effective_visible() {
            self.pending_native_activate = false;
            self.activation_retries = 0;
        }

        if need_geom || sync_visibility || self.pending_native_activate {
            self.sync_window_geometry(window, cx, false);
        }
        self.schedule_oneshot_timer(window, cx);
        let opening_deck = (sync_visibility || self.pending_native_activate)
            && self.hud.expanded
            && self.hud.effective_visible();
        if self.hud.editing_device_id.is_none()
            && (opening_deck || self.alias_editor.read(cx).focus_handle.is_focused(window))
        {
            window.focus(&self.focus_handle, cx);
        }
        if !self.hud.expanded && need_geom {
            self.scroll_handles = Default::default();
        }
        if need_notify || persist || need_geom {
            self.sync_motion_targets(false, window, cx);
        } else {
            self.ensure_animation_loop(window, cx);
        }
        if need_notify {
            cx.notify();
        }
    }

    fn handle_engine_event(
        &mut self,
        ev: EngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        match ev {
            EngineEvent::Telemetry(mut snap) => {
                self.engine.state.filter_obsolete_airpods(&mut snap);
                let eff = self.hud.apply_telemetry(snap, now);
                self.run_effects(eff, window, cx);
            }
            EngineEvent::Scan(status) => {
                let effects = self.hud.apply_scan_status(status);
                if !effects.is_empty() {
                    self.run_effects(effects, window, cx);
                }
            }
            EngineEvent::Scene(snap) => {
                let eff = self.hud.apply_scene(snap, now);
                self.run_effects(eff, window, cx);
            }
            EngineEvent::ApplyInputMode(mode) => {
                // P1-02: Apply Win32 click-through strictly on UI thread!
                self.engine.state.apply_input_mode_on_ui_thread(mode);
            }
            EngineEvent::Media(snap) => {
                let prev_wing = self.hud.show_pill_media_wing();
                let prev_deck_bar = self.hud.show_deck_media_bar();
                self.update_media_art_async(&snap.thumbnail_data_url, window, cx);
                let playing = snap.status == MediaStatus::Playing;
                let peak = snap.audio_peak;
                self.hud.media = snap;
                self.pill_peak_view
                    .update(cx, |v, cx| v.update_peak(peak, playing, cx));
                self.deck_peak_view
                    .update(cx, |v, cx| v.update_peak(peak, playing, cx));
                if self.hud.show_pill_media_wing() != prev_wing
                    || self.hud.show_deck_media_bar() != prev_deck_bar
                {
                    self.sync_window_geometry(window, cx, false);
                }
                cx.notify();
            }
            EngineEvent::MediaPeak(peak) => {
                // P2-02: Update ONLY the isolated MediaPeakView entities (zero root `cx.notify()`!)
                let playing = self.hud.media.status == MediaStatus::Playing;
                self.hud.media.audio_peak = peak;
                self.pill_peak_view
                    .update(cx, |v, cx| v.update_peak(peak, playing, cx));
                self.deck_peak_view
                    .update(cx, |v, cx| v.update_peak(peak, playing, cx));
            }
            EngineEvent::Backdrop(bg) => {
                self.hud.backdrop = bg;
                self.hud.has_sampled_backdrop = true;
                self.sync_motion_targets(true, window, cx);
                cx.notify();
            }
            EngineEvent::SetEdge(edge) => {
                self.set_edge(edge, window, cx);
            }
            EngineEvent::DragStarted(origin) => {
                // P1-01: Authentic Win32 WM_ENTERSIZEMOVE
                self.engine.state.set_dragging(true);
                self.drag_origin_rect = origin;
            }
            EngineEvent::DragFinished { rect, cursor } => {
                // Arbitrary-position drag-and-drop with automatic corner-aware Island/Rail morphing
                // and persistent multi-monitor memory; ignore <=1px accidental handle clicks.
                self.engine.state.set_dragging(false);
                let origin = self.drag_origin_rect.take();
                self.last_geometry_key = None;
                if let Some(cur_rect) = window_ctrl::moved_drop_rect(origin, rect) {
                    let (_, dpi, work) =
                        window_ctrl::query_monitor_context_for_placement(self.hwnd, cursor);
                    let scale = (dpi as f64 / 96.0).max(0.25);
                    let prev_edge = self.hud.prefs.edge;
                    let new_edge = window_ctrl::classify_drop_edge(
                        cur_rect,
                        cursor,
                        scale,
                        work,
                        prev_edge,
                        self.hud.expanded,
                    );
                    let morphed = !self.hud.expanded
                        && crate::telemetry_ui::is_vertical_edge(prev_edge)
                            != crate::telemetry_ui::is_vertical_edge(new_edge);
                    let target_rect = if morphed {
                        self.hud.prefs.edge = new_edge;
                        let (lw, lh) = self.hud.window_dimensions(now);
                        self.hud.prefs.edge = prev_edge;
                        let nw = (lw * scale).round().max(1.0) as u32;
                        let nh = (lh * scale).round().max(1.0) as u32;
                        window_ctrl::project_morphed_rect(
                            cur_rect, cursor, new_edge, nw, nh, scale, work,
                        )
                    } else {
                        cur_rect
                    };
                    let (pos, anchor) = window_ctrl::capture_custom_position_for_edge(
                        target_rect,
                        work,
                        Some(new_edge),
                    );
                    if morphed {
                        self.motion.trigger_expand_reveal(now);
                        self.motion.trigger_glass_sheen(now);
                    }
                    let eff = self.hud.set_free_drop_placement(new_edge, pos, anchor);
                    if eff.is_empty() {
                        self.sync_window_geometry(window, cx, true);
                    } else {
                        self.run_effects(eff, window, cx);
                    }
                } else {
                    self.sync_window_geometry(window, cx, true);
                }
                self.engine.trigger_backdrop_sample(true);
                cx.notify();
            }
            EngineEvent::DisplayChanged => {
                // P1-03: Monitor switch / DPI change / taskbar work-area change -> invalidate cache & re-dock!
                self.last_geometry_key = None;
                self.sync_window_geometry(window, cx, true);
                self.engine.notify_desktop_context_changed();
                cx.notify();
            }
            EngineEvent::DesktopContextChanged => {
                self.engine.notify_desktop_context_changed();
            }
            EngineEvent::ToggleExpand => {
                self.engine.state.lift_auto_scene_override();
                if !self.hud.expanded || !self.hud.effective_visible() {
                    self.reveal_and_focus_deck(window, cx);
                } else {
                    self.set_expanded(false, window, cx);
                }
            }
            EngineEvent::ToggleShow => {
                if !self.hud.effective_visible() {
                    self.engine.state.lift_auto_scene_override();
                }
                let eff = self.hud.toggle_manual_hidden();
                if self.hud.effective_visible() && self.hud.expanded {
                    self.pending_native_activate = true;
                    self.activation_retries = 0;
                    self.focus_deck_target(window, cx);
                }
                self.run_effects(eff, window, cx);
            }
            EngineEvent::RevealRequested => {
                self.engine.state.lift_auto_scene_override();
                self.reveal_and_focus_deck(window, cx);
            }
            EngineEvent::QuitRequested => {
                if let Some(old_img) = self.media_art.take() {
                    old_img.remove_asset(cx);
                }
                self.engine.shutdown_cleanly();
                cx.quit();
            }
            EngineEvent::RunOnMainThread(task) => task(),
        }
    }

    /// P1-21: Background downscale to 96x96 PNG with strict pixel limit + explicit `Image::remove_asset(cx)` eviction!
    fn update_media_art_async(
        &mut self,
        data_url: &Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_art_key == *data_url {
            return;
        }
        self.media_art_key = data_url.clone();
        self.media_art_gen = self.media_art_gen.wrapping_add(1);
        let my_gen = self.media_art_gen;

        // Explicitly evict previous decoded asset from GPUI's AssetCache!
        if let Some(old_img) = self.media_art.take() {
            old_img.remove_asset(cx);
        }

        let Some(url) = data_url.clone() else {
            return;
        };

        cx.spawn_in(window, async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { decode_and_downscale_data_url(&url) })
                .await;
            let _ = this.update_in(cx, |view, _window, cx| {
                if view.media_art_gen != my_gen {
                    return;
                }
                if let Some(old_img) = view.media_art.take() {
                    old_img.remove_asset(cx);
                }
                view.media_art = decoded;
                cx.notify();
            });
        })
        .detach();
    }

    /// P1-03: Full `GeometryKey` cache (monitor + DPI + work_area + edge + logical size),
    /// updated ONLY AFTER `SetWindowPos` succeeds on the UI thread!
    pub fn sync_window_geometry(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        force: bool,
    ) {
        let (w, mut h) = self.hud.window_dimensions(Instant::now());
        if self.hud.expanded && self.hud.is_settings_open() && self.startup.failure.is_some() {
            h = (h + 42.0).min(720.0);
        }
        let placement = self.hud.prefs.placement_spec();
        let (mon, dpi, work) = window_ctrl::query_monitor_context_for_placement(
            self.hwnd,
            placement.target_monitor_point(),
        );
        let desired_key = GeometryKey::for_placement(mon, dpi, work, placement, w, h);
        // Invalidate pending submissions even when a rapid A -> B -> A change happens.
        let geometry_dirty = force || self.last_geometry_key != Some(desired_key);
        if geometry_dirty {
            self.last_geometry_key = None;
        }
        self.geometry_gen = self.geometry_gen.wrapping_add(1);
        let generation = self.geometry_gen;
        let hwnd = self.hwnd;
        let eng = Arc::clone(&self.engine);
        let pad = if self.hud.expanded { 10.0 } else { 8.0 };
        cx.spawn_in(window, async move |this, cx| {
            // CRITICAL GPUI 0.3 Windows invariant: `SetWindowPos` & `ShowWindow` synchronously dispatch
            // `WM_SIZE` / `WM_SHOWWINDOW`. They MUST execute OUTSIDE `this.update_in` (zero `AppCell` borrow held)!
            let Ok(Some(plan)) = this.read_with(cx, |view, _| {
                (view.geometry_gen == generation).then(|| {
                    NativeWindowPlan::for_hud(
                        &view.hud,
                        window_ctrl::is_window_visible(hwnd),
                        window_ctrl::is_window_focused(hwnd),
                        view.pending_native_activate,
                        geometry_dirty,
                        view.engine.state.is_dragging(),
                    )
                })
            }) else {
                return;
            };
            if plan.activate {
                // Guarantee WS_EX_TRANSPARENT click-through is cleared BEFORE SetForegroundWindow/SetFocus!
                let cur_mode = eng.state.last_scene().input_mode;
                let interactive_mode = if cur_mode == crate::model::InputMode::Ghost {
                    crate::model::InputMode::TemporaryInteractive
                } else {
                    cur_mode
                };
                eng.state.apply_input_mode_on_ui_thread(interactive_mode);
            }
            let (applied, activated_ok) = plan.apply(hwnd, || {
                window_ctrl::set_transparent_margin_logical(pad);
                window_ctrl::apply_placement_geometry(hwnd, placement, w, h)
            });
            let retry = this.update_in(cx, |view, window, cx| {
                if view.geometry_gen != generation || view.engine.state.is_dragging() {
                    return false;
                }
                let mut need_activate_retry = false;
                if plan.activate {
                    view.focus_deck_target(window, cx);
                    if activated_ok || view.activation_retries >= 2 {
                        view.pending_native_activate = false;
                        view.activation_retries = 0;
                    } else {
                        view.activation_retries = view.activation_retries.saturating_add(1);
                        need_activate_retry = true;
                    }
                } else if view.pending_native_activate
                    && (!view.hud.expanded
                        || !view.hud.effective_visible()
                        || window_ctrl::is_window_focused(hwnd))
                {
                    view.focus_deck_target(window, cx);
                    view.pending_native_activate = false;
                    view.activation_retries = 0;
                }
                match applied {
                    Some(Ok((key, _))) => {
                        view.last_geometry_key = Some(key);
                        view.geometry_retries = 0;
                        eng.trigger_backdrop_sample(true);
                        cx.notify();
                        need_activate_retry
                    }
                    Some(Err(_)) => {
                        view.geometry_retries = view.geometry_retries.saturating_add(1);
                        view.geometry_retries <= 3 || need_activate_retry
                    }
                    None => need_activate_retry,
                }
            });
            if matches!(retry, Ok(true)) {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let _ = this.update_in(cx, |view, window, cx| {
                    if generation == view.geometry_gen {
                        view.sync_window_geometry(window, cx, true);
                    }
                });
            }
        })
        .detach();
    }

    /// P0-02: Never overwrite disk while in `prefs_read_only`; surface errors visibly in UI!
    fn persist_preferences_checked(&mut self, cx: &mut Context<Self>) {
        let _ = self
            .engine
            .set_preferences(self.hud.prefs.to_backend_prefs());
        if self.hud.prefs_read_only.is_some() {
            self.hud.prefs_dirty = true;
            cx.notify();
            return;
        }
        match save_preferences(&self.hud.prefs) {
            Ok(()) => {
                self.hud.prefs_dirty = false;
                self.hud.prefs_error = None;
            }
            Err(err) => {
                self.hud.prefs_dirty = true;
                self.hud.prefs_error = Some(err);
            }
        }
        cx.notify();
    }

    pub fn retry_persist_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.hud.prefs_read_only {
            None => {
                self.persist_preferences_checked(cx);
                self.sync_window_geometry(window, cx, false);
                return;
            }
            Some(ReadOnlyReason::BackupRecovered) => match restore_preferences() {
                Ok(prefs) => {
                    self.hud.prefs = prefs;
                    self.hud.prefs_read_only = None;
                    self.hud.prefs_error = None;
                }
                Err(err) => {
                    self.hud.prefs_read_only = Some(ReadOnlyReason::ReadFailed);
                    self.hud.prefs_error = Some(err);
                    cx.notify();
                    return;
                }
            },
            Some(_) => {
                let (prefs, reason, err, _) = load_preferences().into_parts();
                self.hud.prefs = prefs;
                self.hud.prefs_read_only = reason;
                self.hud.prefs_error = err;
            }
        }
        self.hud.prefs_dirty = false;
        self.hud.reconcile_selection_and_editor();
        let _ = self
            .engine
            .set_preferences(self.hud.prefs.to_backend_prefs());
        self.run_effects(
            vec![HudEffect::SyncGeometry, HudEffect::NotifyUi],
            window,
            cx,
        );
    }

    fn focus_deck_target(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hud.editing_device_id.is_some() {
            let ed_focus = self.alias_editor.read(cx).focus_handle.clone();
            if !ed_focus.is_focused(window) {
                window.focus(&ed_focus, cx);
            }
        } else if !self.focus_handle.is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Explicitly unhides, expands, focuses GPUI's `FocusHandle`, AND schedules Win32 HWND
    /// foreground keyboard activation (used for 2nd-instance wakeup & tray open).
    pub fn reveal_and_focus_deck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_native_activate = true;
        self.activation_retries = 0;
        if !self.hud.expanded || !self.hud.effective_visible() {
            self.set_expanded(true, window, cx);
        } else {
            self.focus_deck_target(window, cx);
            self.sync_window_geometry(window, cx, false);
            cx.notify();
        }
    }

    pub fn set_expanded(&mut self, expanded: bool, window: &mut Window, cx: &mut Context<Self>) {
        if expanded {
            self.pending_native_activate = true;
            self.activation_retries = 0;
        } else {
            self.pending_native_activate = false;
            self.activation_retries = 0;
        }
        if self.hud.expanded != expanded {
            self.motion.trigger_expand_reveal(Instant::now());
        }
        let was_ghost_family = self.hud.is_ghosted() || self.hud.is_temp_interactive();
        let eff = self.hud.set_expanded(expanded);
        if expanded && was_ghost_family {
            self.engine.state.set_ghost_deck_pinned(true);
            let _ = crate::engine::evaluate_and_sync_scene(&self.engine.state);
        } else if !expanded && was_ghost_family {
            self.engine.state.set_ghost_deck_pinned(false);
            let _ = crate::engine::evaluate_and_sync_scene(&self.engine.state);
        }
        if expanded {
            self.focus_deck_target(window, cx);
        }
        self.run_effects(eff, window, cx);
    }

    pub fn select_device_and_expand(
        &mut self,
        device_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_native_activate = true;
        self.activation_retries = 0;
        self.motion.trigger_expand_reveal(Instant::now());
        let was_ghost_family = self.hud.is_ghosted() || self.hud.is_temp_interactive();
        let mut eff = self.hud.set_focused_device(Some(device_id));
        eff.extend(self.hud.set_expanded(true));
        if was_ghost_family {
            self.engine.state.set_ghost_deck_pinned(true);
            let _ = crate::engine::evaluate_and_sync_scene(&self.engine.state);
        }
        self.focus_deck_target(window, cx);
        self.run_effects(eff, window, cx);
    }

    pub fn set_focused_device(
        &mut self,
        device_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let eff = self.hud.set_focused_device(device_id);
        self.run_effects(eff, window, cx);
    }

    pub fn set_edge(&mut self, edge: DockEdge, window: &mut Window, cx: &mut Context<Self>) {
        self.motion
            .trigger_click(format!("set-edge-{edge:?}"), Instant::now());
        self.motion.trigger_glass_sheen(Instant::now());
        let anchor = window_ctrl::current_monitor_anchor_for_hwnd(self.hwnd);
        let eff = self.hud.set_edge_on_monitor(edge, anchor);
        self.last_geometry_key = None;
        self.run_effects(eff, window, cx);
    }

    pub fn cycle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.motion.trigger_click("footer-theme", now);
        let _ = self.hud.cycle_theme();
        self.persist_preferences_checked(cx);
        self.sync_motion_targets(false, window, cx);
    }

    pub fn commit_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.persist_preferences_checked(cx);
        self.sync_motion_targets(false, window, cx);
    }

    fn update_startup(
        &mut self,
        action: StartupAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.startup.run(action);
        self.sync_toggle_motion();
        self.sync_window_geometry(window, cx, false);
        self.ensure_animation_loop(window, cx);
        cx.notify();
    }

    pub fn set_deck_tab(&mut self, tab: DeckTab, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.motion
            .trigger_click(format!("deck-tab-{}", tab.index()), now);
        if tab == DeckTab::Settings {
            if self.hud.is_settings_open() {
                self.update_startup(StartupAction::Read, window, cx);
                return;
            }
            self.startup.run(StartupAction::Read);
        }
        let eff = self.hud.set_deck_tab(tab);
        self.run_effects(eff, window, cx);
    }

    pub fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.motion.trigger_click("btn-settings", now);
        let eff = self.hud.toggle_settings();
        if self.hud.deck_tab == DeckTab::Settings {
            self.startup.run(StartupAction::Read);
        }
        self.run_effects(eff, window, cx);
    }

    pub fn toggle_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.motion.trigger_click("deck-tab-1", now);
        let eff = self.hud.toggle_diagnostics();
        self.run_effects(eff, window, cx);
    }

    pub fn refresh_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.motion.trigger_click("btn-refresh", now);
        self.motion.trigger_glass_sheen(now);
        self.engine.refresh_now();
        self.ensure_animation_loop(window, cx);
        cx.notify();
    }

    pub fn toggle_ghost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hud.scene.ghost_available {
            return;
        }
        self.motion.trigger_click("btn-ghost", Instant::now());
        let _ = self.engine.toggle_ghost_mode(None);
        self.ensure_animation_loop(window, cx);
        cx.notify();
    }

    pub fn snooze_alert(
        &mut self,
        token: &AlertToken,
        minutes: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.engine.snooze_alert(token, minutes)
            && self.hud.alert_island_id.as_deref() == Some(token.device_id.as_str())
        {
            self.hud.alert_island_id = None;
            self.hud.alert_island_until = None;
            self.sync_window_geometry(window, cx, false);
        }
        cx.notify();
    }

    pub fn dismiss_alert(
        &mut self,
        token: &AlertToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.engine.dismiss_alert(token)
            && self.hud.alert_island_id.as_deref() == Some(token.device_id.as_str())
        {
            self.hud.alert_island_id = None;
            self.hud.alert_island_until = None;
            self.sync_window_geometry(window, cx, false);
        }
        cx.notify();
    }

    pub fn toggle_pin(&mut self, device_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.motion.trigger_click("hero-pin", Instant::now());
        let entry = self
            .hud
            .prefs
            .overrides
            .entry(device_id.to_string())
            .or_default();
        entry.pinned = !entry.pinned;
        self.commit_preferences(window, cx);
    }

    pub fn toggle_edit_device(
        &mut self,
        device_id: &str,
        current_name: &str,
        current_kind: DeviceKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hud.editing_device_id.as_deref() == Some(device_id) {
            self.cancel_device_edit(window, cx);
        } else {
            self.hud.editing_device_id = Some(device_id.to_string());
            self.hud.kind_draft = current_kind;
            let name_owned = current_name.to_string();
            let ed_focus = self.alias_editor.update(cx, |ed, cx| {
                ed.reset(name_owned, cx);
                ed.focus_handle.clone()
            });
            window.focus(&ed_focus, cx);
            self.sync_window_geometry(window, cx, false);
            cx.notify();
        }
    }

    pub fn commit_device_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.alias_editor.read(cx).text().to_string();
        let eff = self.hud.commit_device_edit(&draft);
        window.focus(&self.focus_handle, cx);
        self.run_effects(eff, window, cx);
    }

    pub fn cancel_device_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let eff = self.hud.leave_editor();
        window.focus(&self.focus_handle, cx);
        self.run_effects(eff, window, cx);
    }

    pub fn block_live_device(
        &mut self,
        device: &DeviceBattery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let eff = self.hud.block_live_device_at(device, Instant::now());
        self.run_effects(eff, window, cx);
    }

    pub fn add_scanned_device(
        &mut self,
        dev: &UnrecognizedDevice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = canonical_physical_key(&dev.id);
        let ts = now_ms();
        self.hud.prefs.added_scanned_devices.insert(
            key,
            TrackedScannedDevice {
                id: dev.id.clone(),
                name: dev.name.clone(),
                vendor: dev.vendor.clone(),
                kind: dev.kind,
                transport_label: dev.transport_label.clone(),
                vid_pid: dev.vid_pid.clone(),
                reason: dev.reason.clone(),
                added_at_ms: ts,
                last_seen_ms: ts,
                connected: dev.connected,
            },
        );
        self.commit_preferences(window, cx);
        self.sync_window_geometry(window, cx, false);
    }

    pub fn remove_scanned_device(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let key = canonical_physical_key(id);
        self.hud.prefs.added_scanned_devices.remove(&key);
        self.hud.reconcile_selection_and_editor();
        self.commit_preferences(window, cx);
        self.sync_window_geometry(window, cx, false);
    }

    pub fn block_device(
        &mut self,
        dev: &UnrecognizedDevice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let eff = self.hud.block_scanned_device(dev, Instant::now());
        self.run_effects(eff, window, cx);
    }

    pub fn undo_last_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.motion.trigger_click("undo-block-btn", Instant::now());
        let eff = self.hud.undo_last_block();
        self.run_effects(eff, window, cx);
    }

    pub fn unblock_device(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let key = canonical_physical_key(id);
        self.hud.prefs.blocked_devices.remove(&key);
        self.commit_preferences(window, cx);
        self.sync_window_geometry(window, cx, false);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // When AliasEditor is focused it handles its own keys.
        if self.hud.editing_device_id.is_some() || !self.hud.expanded {
            return;
        }
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        match ks.key.as_str() {
            "escape" => self.set_expanded(false, window, cx),
            "1" if !mods.alt && !mods.platform => {
                self.set_deck_tab(DeckTab::Overview, window, cx);
            }
            "2" if !mods.alt && !mods.platform => {
                self.set_deck_tab(DeckTab::Devices, window, cx);
            }
            "3" if !mods.alt && !mods.platform => {
                self.set_deck_tab(DeckTab::Settings, window, cx);
            }
            "," if mods.control => {
                self.toggle_settings(window, cx);
            }
            "tab" if mods.control => {
                let next = match (self.hud.deck_tab, mods.shift) {
                    (DeckTab::Overview, false) => DeckTab::Devices,
                    (DeckTab::Devices, false) => DeckTab::Settings,
                    (DeckTab::Settings, false) => DeckTab::Overview,
                    (DeckTab::Overview, true) => DeckTab::Settings,
                    (DeckTab::Devices, true) => DeckTab::Overview,
                    (DeckTab::Settings, true) => DeckTab::Devices,
                };
                self.set_deck_tab(next, window, cx);
            }
            "up" if self.hud.deck_tab == DeckTab::Overview => {
                let eff = self.hud.cycle_focused_device(-1);
                self.run_effects(eff, window, cx);
            }
            "down" if self.hud.deck_tab == DeckTab::Overview => {
                let eff = self.hud.cycle_focused_device(1);
                self.run_effects(eff, window, cx);
            }
            "f5" => self.refresh_now(window, cx),
            "r" if mods.control => self.refresh_now(window, cx),
            "t" if mods.control && mods.shift => self.cycle_theme(window, cx),
            "z" if mods.control && self.hud.active_blocked_undo(Instant::now()).is_some() => {
                self.undo_last_block(window, cx);
            }
            _ => {}
        }
    }
}

impl Render for VoltDockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.frame_time = now;
        let moving = self.motion.advance(now);
        if self.hud.effective_visible()
            && self.first_backdrop_snapped
            && (moving || self.continuous)
        {
            window.request_animation_frame();
        }
        let theme = self.motion.current_theme;

        // Keep child entities' palette synced without triggering extra notify
        self.alias_editor.update(cx, |ed, _| {
            ed.set_palette(theme.ink, theme.ink_subtle, theme.charge_text, theme.card);
        });
        self.pill_peak_view.update(cx, |p, _| {
            p.set_style(theme.charge, 12.0);
        });
        self.deck_peak_view.update(cx, |p, _| {
            p.set_style(theme.charge, 10.0);
        });

        let reduced_motion = !window_ctrl::os_animations_enabled();
        let anchor_edge = self.hud.prefs.effective_anchor_edge();
        let (exp_opacity, exp_dx, exp_dy) =
            self.motion
                .expand_motion_for_edge(anchor_edge, reduced_motion, now);
        let content = if self.hud.scene.visibility == HudVisibility::Hidden {
            div().w(px(1.0)).h(px(1.0)).into_any_element()
        } else if self.hud.expanded {
            render_expanded_deck(self, &theme, cx, now)
        } else {
            render_collapsed_pill(self, &theme, cx, now)
        };

        // Anchor to the active dock/custom polarity so switching tabs NEVER makes the header jump,
        // and slide physically out of the true anchor direction (or pure fade under reduced motion).
        let root = div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .font_family("Segoe UI Variable Text")
            .flex()
            .justify_center()
            .size_full()
            .pl(px((10.0 + exp_dx).max(2.0)))
            .pr(px((10.0 - exp_dx).max(2.0)))
            .pt(px((8.0 + exp_dy).max(2.0)))
            .pb(px((12.0 - exp_dy).max(4.0)))
            .opacity(if self.first_backdrop_snapped {
                exp_opacity
            } else {
                0.0
            });

        let root = match anchor_edge {
            DockEdge::TopCenter | DockEdge::TopRight => root.items_start(),
            DockEdge::BottomRight => root.items_end(),
            DockEdge::LeftRail | DockEdge::RightRail => root.items_center(),
        };

        root.child(content)
    }
}

/// P1-21: Bounds decoded pixel count BEFORE allocation and downscales album art to crisp 96x96 PNG.
fn decode_and_downscale_data_url(url: &str) -> Option<Arc<Image>> {
    let (_, b64) = url.split_once(',')?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || (w as u64).saturating_mul(h as u64) > MAX_ALBUM_ART_PIXELS {
        return None;
    }
    let dyn_img = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let thumb = if w > ALBUM_ART_THUMB_DIM || h > ALBUM_ART_THUMB_DIM {
        dyn_img.thumbnail(ALBUM_ART_THUMB_DIM, ALBUM_ART_THUMB_DIM)
    } else {
        dyn_img
    };
    let mut png_bytes = Vec::new();
    thumb
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes)))
}

#[cfg(test)]
mod startup_tests {
    use super::{
        HudEffect, HudState, HudVisibility, Instant, NativeWindowPlan, StartupAction,
        StartupControl,
    };
    use crate::model::{InputMode, SceneKind, SceneSnapshot};

    #[test]
    fn geometry_only_scene_after_reveal_still_shows_the_hidden_hwnd() {
        let mut hud = HudState::new(
            Default::default(),
            None,
            None,
            SceneSnapshot {
                scene: SceneKind::Cinema,
                visibility: HudVisibility::Hidden,
                input_mode: InputMode::Ghost,
                ..Default::default()
            },
            Default::default(),
            Default::default(),
        );
        let first = hud.toggle_manual_hidden();
        assert!(first.contains(&HudEffect::SyncVisibility(true)));
        // Scene is already queued. It replaces the first native submission
        // before ShowWindow runs and does not repeat the visibility effect.
        let second = hud.apply_scene(SceneSnapshot::default(), Instant::now());
        assert!(second.contains(&HudEffect::SyncGeometry));
        assert!(!second.contains(&HudEffect::SyncVisibility(true)));
        for (dirty, dragging, resize) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ] {
            assert_eq!(
                NativeWindowPlan::for_hud(&hud, false, false, false, dirty, dragging),
                NativeWindowPlan {
                    resize,
                    visibility: Some(true),
                    activate: false,
                }
            );
        }
        assert_eq!(
            NativeWindowPlan::for_hud(&hud, true, false, false, false, false).visibility,
            None
        );
        hud.toggle_manual_hidden();
        assert_eq!(
            NativeWindowPlan::for_hud(&hud, true, false, false, false, false).visibility,
            Some(false)
        );
        assert_eq!(
            NativeWindowPlan::for_hud(&hud, false, false, false, true, false).visibility,
            None
        );
    }

    #[test]
    fn second_launch_reveal_plan_preserves_activation_across_superseding_scene_and_already_expanded_deck()
     {
        let mut hud = HudState::new(
            Default::default(),
            None,
            None,
            SceneSnapshot::default(),
            Default::default(),
            Default::default(),
        );
        // 1. Default startup state: visible collapsed pill, unfocused in Win32.
        // Second launch expands the deck + sets pending_activate = true, then a queued Scene
        // update supersedes the geometry submission before ShowWindow/SetWindowPos executes.
        hud.set_expanded(true);
        hud.apply_scene(SceneSnapshot::default(), Instant::now());
        assert_eq!(
            NativeWindowPlan::for_hud(&hud, true, false, true, true, false),
            NativeWindowPlan {
                resize: true,
                visibility: None,
                activate: true,
            }
        );

        // 2. Already-expanded deck sitting unfocused behind Explorer (`geometry_dirty = false`):
        // Second launch still emits `activate: true` even when no resize or visibility change is needed!
        assert_eq!(
            NativeWindowPlan::for_hud(&hud, true, false, true, false, false),
            NativeWindowPlan {
                resize: false,
                visibility: None,
                activate: true,
            }
        );

        // 3. Once Win32 HWND already holds foreground + focus, or if passive background updates run
        // (`pending_activate = false`), zero redundant focus stealing occurs!
        assert!(
            !NativeWindowPlan::for_hud(&hud, true, true, true, false, false).activate,
            "already-focused HWND must not re-run foreground activation"
        );
        assert!(
            !NativeWindowPlan::for_hud(&hud, true, false, false, true, false).activate,
            "passive telemetry/scene updates must never steal foreground focus"
        );
    }

    #[cfg(windows)]
    #[test]
    fn superseding_geometry_submission_restores_real_native_visibility_and_focus() {
        use crate::window_ctrl::{has_thread_keyboard_focus, is_window_visible};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        use windows::core::w;

        // Own a detached, offscreen test HWND. No system tray, global hotkey,
        // real device scanning or user settings participate in this test.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                -32000,
                -32000,
                1,
                1,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let hwnd = window.0 as isize;
        let mut hud = HudState::new(
            Default::default(),
            None,
            None,
            SceneSnapshot {
                visibility: HudVisibility::Hidden,
                ..Default::default()
            },
            Default::default(),
            Default::default(),
        );
        assert!(!is_window_visible(hwnd));
        // Simulate second-launch wakeup from hidden state -> expands & requests native activation,
        // followed by a superseding Scene event before the UI executor runs the native plan.
        hud.set_expanded(true);
        hud.apply_scene(SceneSnapshot::default(), Instant::now());

        let latest = NativeWindowPlan::for_hud(
            &hud,
            is_window_visible(hwnd),
            crate::window_ctrl::is_window_focused(hwnd),
            true,
            true,
            false,
        );
        assert!(latest.activate);
        let (resized, _) = latest.apply(hwnd, || is_window_visible(hwnd));
        assert_eq!(resized, Some(false));
        assert!(is_window_visible(hwnd));
        // Thread keyboard focus (`GetFocus`) must now point directly to `hwnd` without any mouse click!
        assert!(has_thread_keyboard_focus(hwnd));

        hud.toggle_manual_hidden();
        let hide = NativeWindowPlan::for_hud(
            &hud,
            is_window_visible(hwnd),
            crate::window_ctrl::is_window_focused(hwnd),
            false,
            false,
            false,
        );
        assert_eq!(hide.apply(hwnd, || ()), (None, false));
        assert!(!is_window_visible(hwnd));
        unsafe { DestroyWindow(window) }.unwrap();
    }

    #[test]
    fn registry_retry_keeps_its_original_target_across_settings_tab_refreshes() {
        let mut startup = StartupControl::default();
        let enable = StartupAction::Set(true);
        startup.record(enable, Err("拒绝访问".into()));
        startup.record(StartupAction::Read, Ok(false));
        startup.record(StartupAction::Read, Err("暂不可用".into()));
        let (retry, message) = startup.failure.clone().unwrap();
        assert_eq!(retry, enable);
        assert_eq!(message, "拒绝访问");
        startup.record(retry, Ok(true));
        assert!(startup.enabled);
        assert!(startup.failure.is_none());

        startup.record(StartupAction::Set(false), Err("暂不可用".into()));
        assert!(startup.enabled);
        startup.record(StartupAction::Read, Ok(false));
        assert!(!startup.enabled);
        assert!(startup.failure.is_none());
    }

    #[test]
    fn opening_settings_does_not_clear_a_failed_startup_path_repair() {
        let mut startup = StartupControl::default();
        startup.record(StartupAction::Reconcile, Err("路径更新失败".into()));
        startup.record(StartupAction::Read, Ok(true));
        assert_eq!(
            startup.failure.as_ref().unwrap().0,
            StartupAction::Reconcile
        );
        startup.record(StartupAction::Reconcile, Ok(true));
        assert!(startup.failure.is_none());
    }
}

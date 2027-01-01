//! Frame-time exponential motion & Optical Interpolation Engine (`MotionEngine`).
//! - Continuous RGBA glass theme crossfading (`tone_blend` + 4-quadrant desktop refraction)
//! - Smooth sliding segmented tab indicator & layout-stable tab content reveal
//! - Expand/collapse entrance reveal, hero gauge arc sweep, smooth toggle switch thumbs
//! - Tactile click pulse glow (`240ms ease-out`) and interactive diagonal glass sheen (`440ms`)
//! - Strict P2-01 zero-idle-CPU discipline: sleeps completely (`0 Hz`) once every channel settles.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{BorderStyle, Bounds, Corners, Edges, Hsla, Pixels, Window, px, quad};

use crate::model::DockEdge;
use crate::ui::theme::{GlassTheme, lerp_hsla_rgba};

const SETTLE_EPS: f32 = 0.0025;
const CLICK_PULSE_SECS: f32 = 0.24;
const TAB_REVEAL_SECS: f32 = 0.20;
const EXPAND_REVEAL_SECS: f32 = 0.22;
const GLASS_SHEEN_SECS: f32 = 0.44;
const HERO_CHARGE_DURATION: Duration = Duration::from_millis(560);

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fade text through zero where the displayed charging state switches at 50%.
pub fn charge_label_opacity(mix: f32) -> f32 {
    smoothstep((mix - 0.5).abs() * 3.3)
}

/// Keep the *linear* playhead, not the eased mix. Reversing a transition
/// retraces exactly the same frames, without restarting a fresh 560 ms tween.
struct HeroCharge {
    id: String,
    phase: Duration,
    anchor: Instant,
    charging: bool,
}

impl HeroCharge {
    fn phase_at(&self, now: Instant) -> Duration {
        let elapsed = now.saturating_duration_since(self.anchor);
        if self.charging {
            self.phase.saturating_add(elapsed).min(HERO_CHARGE_DURATION)
        } else {
            self.phase.saturating_sub(elapsed)
        }
    }
}

/// Cubic ease-out `1 - (1 - t)^3`.
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Frame-rate-independent exponential smoothing factor `1 - exp(-dt / tau)`.
pub fn exp_alpha(dt_secs: f32, tau_secs: f32) -> f32 {
    if tau_secs <= 1e-5 {
        return 1.0;
    }
    1.0 - (-dt_secs.max(0.0) / tau_secs).exp()
}

pub struct MotionEngine {
    pub current_theme: GlassTheme,
    theme_from: GlassTheme,
    pub target_theme: GlassTheme,
    theme_progress: f32,
    pub ghost_blend: f32,
    pub ghost_target: f32,

    /// Continuous segmented tab indicator coordinate (`0.0` = Overview, `1.0` = Devices, `2.0` = Settings).
    pub tab_indicator: f32,
    pub tab_target: f32,
    pub tab_reveal_started: Option<Instant>,

    /// Smooth entrance reveal when switching Collapsed Pill <-> Expanded Deck.
    pub expand_reveal_started: Option<Instant>,

    /// Smoothly interpolated Hero battery percentage for radial ring sweep.
    pub hero_ring_pct: f32,
    pub hero_target_pct: f32,
    hero_device_id: Option<String>,
    hero_charge: Option<HeroCharge>,

    /// Smoothly gliding toggle thumb positions (`0.0` = off, `1.0` = on).
    pub toggles: HashMap<&'static str, (f32, f32)>,

    /// Per-control click pulse timestamps (`240ms` tactile feedback wash).
    pub click_pulses: HashMap<String, Instant>,

    /// Diagonal glass specular sweep timestamp (`440ms` shimmer on theme/tab/refresh).
    pub glass_sheen_started: Option<Instant>,

    last_tick: Instant,
}

impl MotionEngine {
    pub fn new(initial_theme: GlassTheme, initial_ghost: bool) -> Self {
        let g = if initial_ghost { 1.0 } else { 0.0 };
        Self {
            current_theme: initial_theme,
            theme_from: initial_theme,
            target_theme: initial_theme,
            theme_progress: 1.0,
            ghost_blend: g,
            ghost_target: g,
            tab_indicator: 0.0,
            tab_target: 0.0,
            tab_reveal_started: None,
            expand_reveal_started: None,
            hero_ring_pct: 0.0,
            hero_target_pct: 0.0,
            hero_device_id: None,
            hero_charge: None,
            toggles: HashMap::new(),
            click_pulses: HashMap::new(),
            glass_sheen_started: None,
            last_tick: Instant::now(),
        }
    }

    pub fn set_target_theme(&mut self, target: GlassTheme, now: Instant) {
        if target.max_visual_diff(&self.target_theme) <= SETTLE_EPS {
            return;
        }
        if !self.has_interpolation() {
            self.last_tick = now;
        }
        self.theme_from = self.current_theme;
        self.target_theme = target;
        self.theme_progress = 0.0;
    }

    pub fn snap_theme(&mut self, theme: GlassTheme) {
        self.current_theme = theme;
        self.theme_from = theme;
        self.target_theme = theme;
        self.theme_progress = 1.0;
    }

    pub fn set_ghost(&mut self, ghosted: bool) {
        let next = if ghosted { 1.0 } else { 0.0 };
        if (next - self.ghost_target).abs() > SETTLE_EPS && !self.has_interpolation() {
            self.last_tick = Instant::now();
        }
        self.ghost_target = next;
    }

    pub fn set_tab(&mut self, idx: usize, now: Instant) {
        let next = (idx.min(2)) as f32;
        if (next - self.tab_target).abs() > 0.01 {
            if !self.has_interpolation() {
                self.last_tick = now;
            }
            self.tab_target = next;
            self.tab_reveal_started = Some(now);
        }
    }

    pub fn trigger_expand_reveal(&mut self, now: Instant) {
        if !self.has_interpolation() {
            self.last_tick = now;
        }
        self.expand_reveal_started = Some(now);
        self.trigger_glass_sheen(now);
    }

    pub fn trigger_glass_sheen(&mut self, now: Instant) {
        self.glass_sheen_started = Some(now);
    }

    pub fn trigger_click(&mut self, id: impl Into<String>, now: Instant) {
        self.click_pulses.insert(id.into(), now);
    }

    pub fn set_hero_percent(&mut self, id: &str, pct: f32) {
        let clamped = pct.clamp(0.0, 100.0);
        if self.hero_device_id.as_deref() != Some(id) {
            if self.hero_charge.as_ref().is_some_and(|c| c.id != id) {
                self.hero_charge = None;
            }
            self.hero_device_id = Some(id.to_owned());
            self.hero_target_pct = clamped;
            self.hero_ring_pct = clamped;
        } else {
            if (clamped - self.hero_target_pct).abs() > 0.12 && !self.has_interpolation() {
                self.last_tick = Instant::now();
            }
            self.hero_target_pct = clamped;
        }
    }

    pub fn clear_hero(&mut self) {
        self.hero_device_id = None;
        self.hero_charge = None;
        self.hero_ring_pct = 0.0;
        self.hero_target_pct = 0.0;
    }

    /// Only animate a change on the same visible card. A hidden card, a new
    /// device, or a first sample starts directly at its correct endpoint.
    pub fn set_hero_charging(&mut self, id: &str, charging: bool, animate: bool, now: Instant) {
        let target = if charging {
            HERO_CHARGE_DURATION
        } else {
            Duration::ZERO
        };
        if let Some(state) = self.hero_charge.as_mut().filter(|s| s.id == id) {
            if animate && state.charging == charging {
                return;
            }
            state.phase = if animate { state.phase_at(now) } else { target };
            state.anchor = now;
            state.charging = charging;
        } else {
            self.hero_charge = Some(HeroCharge {
                id: id.to_owned(),
                phase: target,
                anchor: now,
                charging,
            });
        }
    }

    pub fn hero_charge_mix(&self, now: Instant) -> f32 {
        self.hero_charge.as_ref().map_or(0.0, |state| {
            smoothstep(state.phase_at(now).div_duration_f32(HERO_CHARGE_DURATION))
        })
    }

    pub fn hero_charge_active(&self, now: Instant) -> bool {
        self.hero_charge.as_ref().is_some_and(|state| {
            let phase = state.phase_at(now);
            if state.charging {
                phase < HERO_CHARGE_DURATION
            } else {
                !phase.is_zero()
            }
        })
    }

    pub fn sync_toggle(&mut self, key: &'static str, checked: bool) {
        let target = if checked { 1.0 } else { 0.0 };
        let changed = self
            .toggles
            .get(key)
            .is_some_and(|&(_, prev)| (prev - target).abs() > SETTLE_EPS);
        if changed && !self.has_interpolation() {
            self.last_tick = Instant::now();
        }
        self.toggles
            .entry(key)
            .and_modify(|(_, tgt)| *tgt = target)
            .or_insert((target, target));
    }

    pub fn toggle_pos(&self, key: &'static str, checked: bool) -> f32 {
        self.toggles
            .get(key)
            .map(|(cur, _)| *cur)
            .unwrap_or(if checked { 1.0 } else { 0.0 })
    }

    /// Returns remaining tactile click pulse strength in `0.0..=1.0` (`1.0` right on click -> `0.0` done).
    pub fn click_pulse_strength(&self, id: &str, now: Instant) -> f32 {
        let Some(&started) = self.click_pulses.get(id) else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        if elapsed >= CLICK_PULSE_SECS {
            0.0
        } else {
            1.0 - ease_out_cubic(elapsed / CLICK_PULSE_SECS)
        }
    }

    pub fn tab_content_opacity(&self, now: Instant) -> f32 {
        self.tab_reveal_started.map_or(1.0, |started| {
            let elapsed = now.saturating_duration_since(started).as_secs_f32();
            0.95 + 0.05 * ease_out_cubic(elapsed / TAB_REVEAL_SECS)
        })
    }

    /// Returns smooth `(opacity, offset_y_px)` for Deck/Pill entrance reveal.
    pub fn expand_motion(&self, now: Instant) -> (f32, f32) {
        let (op, _, dy) = self.expand_motion_for_edge(DockEdge::TopCenter, false, now);
        (op, dy)
    }

    /// Edge-aware physical entrance reveal `(opacity, offset_x_px, offset_y_px)`:
    /// slides out from the actual docked screen edge, or pure opacity fade under OS reduced motion.
    pub fn expand_motion_for_edge(
        &self,
        edge: DockEdge,
        reduced_motion: bool,
        now: Instant,
    ) -> (f32, f32, f32) {
        let Some(started) = self.expand_reveal_started else {
            return (1.0, 0.0, 0.0);
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        if elapsed >= EXPAND_REVEAL_SECS {
            return (1.0, 0.0, 0.0);
        }
        let e = ease_out_cubic(elapsed / EXPAND_REVEAL_SECS);
        if reduced_motion {
            return (0.40 + 0.60 * e, 0.0, 0.0);
        }
        let opacity = 0.25 + 0.75 * e;
        let travel = (1.0 - e) * 6.0;
        let (dx, dy) = match edge {
            DockEdge::TopCenter | DockEdge::TopRight => (0.0, -travel),
            DockEdge::BottomRight => (0.0, travel),
            DockEdge::LeftRail => (-travel, 0.0),
            DockEdge::RightRail => (travel, 0.0),
        };
        (opacity, dx, dy)
    }

    pub fn sheen_progress(&self, now: Instant) -> Option<f32> {
        let started = self.glass_sheen_started?;
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        if elapsed >= GLASS_SHEEN_SECS {
            None
        } else {
            Some(ease_out_cubic(elapsed / GLASS_SHEEN_SECS))
        }
    }

    fn has_interpolation(&self) -> bool {
        if self.theme_progress < 1.0 {
            return true;
        }
        if (self.ghost_blend - self.ghost_target).abs() > SETTLE_EPS {
            return true;
        }
        if (self.tab_indicator - self.tab_target).abs() > SETTLE_EPS {
            return true;
        }
        if (self.hero_ring_pct - self.hero_target_pct).abs() > 0.12 {
            return true;
        }
        if self
            .toggles
            .values()
            .any(|(cur, tgt)| (*cur - *tgt).abs() > SETTLE_EPS)
        {
            return true;
        }
        false
    }

    pub fn is_active(&self, now: Instant) -> bool {
        if self.hero_charge_active(now) || self.has_interpolation() {
            return true;
        }
        if self
            .tab_reveal_started
            .is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() < TAB_REVEAL_SECS)
        {
            return true;
        }
        if self
            .expand_reveal_started
            .is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() < EXPAND_REVEAL_SECS)
        {
            return true;
        }
        if self
            .glass_sheen_started
            .is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() < GLASS_SHEEN_SECS)
        {
            return true;
        }
        self.click_pulses
            .values()
            .any(|&t| now.saturating_duration_since(t).as_secs_f32() < CLICK_PULSE_SECS)
    }

    /// Advances all smooth transitions to `now`. Returns `true` if another frame is needed.
    pub fn advance(&mut self, now: Instant) -> bool {
        let raw_dt = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        // Smooth exponential integration; only snap if an actual OS stall exceeded 300ms mid-flight.
        let alpha = |tau: f32| {
            if raw_dt >= 0.30 {
                1.0
            } else {
                exp_alpha(raw_dt.clamp(0.001, 0.05), tau)
            }
        };
        // 1. Single-pass endpoint glass theme interpolation (tau = 85ms -> silky ~260ms visual glide,
        // settles cleanly to 0 Hz in ~510ms with zero linear-toe sRGB drift and zero mid-flight strobe!)
        if self.theme_progress < 1.0 {
            self.theme_progress += (1.0 - self.theme_progress) * alpha(0.085);
            if 1.0 - self.theme_progress <= SETTLE_EPS {
                self.theme_progress = 1.0;
                self.theme_from = self.target_theme;
                self.current_theme = self.target_theme;
            } else {
                self.current_theme = self
                    .theme_from
                    .lerp_toward(&self.target_theme, self.theme_progress);
            }
        }

        // 2. Ghost mode translucency fade (tau = 75ms)
        if (self.ghost_blend - self.ghost_target).abs() > SETTLE_EPS {
            self.ghost_blend += (self.ghost_target - self.ghost_blend) * alpha(0.075);
        } else {
            self.ghost_blend = self.ghost_target;
        }

        // 3. Segmented tab sliding capsule (tau = 62ms -> crisp ~200ms zero-bounce glide)
        if (self.tab_indicator - self.tab_target).abs() > SETTLE_EPS {
            self.tab_indicator += (self.tab_target - self.tab_indicator) * alpha(0.062);
        } else {
            self.tab_indicator = self.tab_target;
        }

        // 4. Hero ring arc sweep (tau = 78ms)
        if (self.hero_ring_pct - self.hero_target_pct).abs() > 0.12 {
            self.hero_ring_pct += (self.hero_target_pct - self.hero_ring_pct) * alpha(0.078);
        } else {
            self.hero_ring_pct = self.hero_target_pct;
        }

        // 5. Settings toggle switch thumbs (tau = 52ms -> crisp ~170ms glide)
        let toggle_a = alpha(0.052);
        for (cur, tgt) in self.toggles.values_mut() {
            if (*cur - *tgt).abs() > SETTLE_EPS {
                *cur += (*tgt - *cur) * toggle_a;
            } else {
                *cur = *tgt;
            }
        }

        // 6. Prune expired one-shot motion effects
        if self
            .tab_reveal_started
            .is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() >= TAB_REVEAL_SECS)
        {
            self.tab_reveal_started = None;
        }
        if self
            .expand_reveal_started
            .is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() >= EXPAND_REVEAL_SECS)
        {
            self.expand_reveal_started = None;
        }
        if self
            .glass_sheen_started
            .is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() >= GLASS_SHEEN_SECS)
        {
            self.glass_sheen_started = None;
        }
        self.click_pulses
            .retain(|_, t| now.saturating_duration_since(*t).as_secs_f32() < CLICK_PULSE_SECS);

        self.is_active(now)
    }
}

/// Blends an interactive control's background with a crisp tactile click pulse highlight.
pub fn apply_click_pulse_bg(base: Hsla, accent: Hsla, pulse: f32) -> Hsla {
    if pulse <= 0.005 {
        base
    } else {
        lerp_hsla_rgba(base, accent.opacity(0.32), pulse * 0.72)
    }
}

/// Paints a smooth sliding segmented-control capsule inside a 3-slot tab bar track.
pub fn paint_segmented_tab_indicator(
    bounds: Bounds<Pixels>,
    indicator_pos: f32,
    count: usize,
    theme: &GlassTheme,
    window: &mut Window,
) {
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw < 12.0 || bh < 8.0 || count == 0 {
        return;
    }
    let pad = 2.5_f32;
    let inner_w = (bw - pad * 2.0).max(4.0);
    let slot_w = inner_w / count as f32;
    let clamped_pos = indicator_pos.clamp(0.0, (count.saturating_sub(1)) as f32);
    let x = f32::from(bounds.origin.x) + pad + clamped_pos * slot_w;
    let y = f32::from(bounds.origin.y) + pad;
    let h = (bh - pad * 2.0).max(4.0);
    let capsule = Bounds {
        origin: gpui::point(px(x), px(y)),
        size: gpui::size(px(slot_w), px(h)),
    };
    let dark_bg = lerp_hsla_rgba(theme.card, gpui::white().opacity(0.24), 0.35);
    let light_bg = lerp_hsla_rgba(theme.card, theme.surface_solid, 0.55);
    let bg = lerp_hsla_rgba(dark_bg, light_bg, theme.ink_blend);
    window.paint_quad(quad(
        capsule,
        Corners::all(px(9.5)),
        bg,
        Edges::all(px(1.0)),
        theme.rim_outer_tl.opacity(0.65),
        BorderStyle::Solid,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BackdropSnapshot;
    use crate::prefs::ThemeMode;

    fn idle_motion() -> MotionEngine {
        let theme = GlassTheme::resolve(ThemeMode::Auto, &BackdropSnapshot::default(), None, true);
        MotionEngine::new(theme, false)
    }

    #[test]
    fn charge_preview_tracks_absolute_time_and_sleeps_at_560ms() {
        let mut motion = idle_motion();
        let now = Instant::now();
        motion.set_hero_charging("mouse", false, true, now);
        let start = now + Duration::from_secs(90);
        motion.set_hero_charging("mouse", true, true, start);
        assert!(motion.advance(start));
        assert_eq!(motion.hero_charge_mix(start), 0.0);
        let at = |ms| start + Duration::from_millis(ms);
        for (ms, expected) in [(140, 0.15625), (280, 0.5), (420, 0.84375)] {
            // Frequent telemetry or theme refreshes must not restart the tween.
            motion.set_hero_charging("mouse", true, true, at(ms));
            assert_eq!(motion.hero_charge_mix(at(ms)), expected);
            assert!(motion.advance(at(ms)));
        }
        assert!(motion.advance(at(559)));
        assert!(!motion.advance(at(560)));
        assert_eq!(motion.hero_charge_mix(at(560)), 1.0);
        motion.set_hero_charging("mouse", false, true, at(600));
        assert_eq!(motion.hero_charge_mix(at(740)), 0.84375);
        assert!(motion.is_active(at(1159)));
        assert!(!motion.advance(at(1160)));
        assert_eq!(motion.hero_charge_mix(at(1160)), 0.0);
    }

    #[test]
    fn rapid_charge_reversal_retraces_phase_even_without_rendering() {
        let mut motion = idle_motion();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        motion.set_hero_charging("mouse", true, true, start);
        assert_eq!(motion.hero_charge_mix(start), 1.0);
        assert!(!motion.is_active(start));
        motion.set_hero_charging("mouse", false, true, start);
        let before = motion.hero_charge_mix(at(210));
        let pivot = motion.hero_charge_mix(at(350));
        motion.set_hero_charging("mouse", true, true, at(350));
        assert_eq!(motion.hero_charge_mix(at(350)), pivot);
        assert_eq!(motion.hero_charge_mix(at(490)), before);
        assert!(!motion.advance(at(700)));
        assert_eq!(motion.hero_charge_mix(at(700)), 1.0);
    }

    #[test]
    fn hidden_or_replaced_hero_never_replays_plug_animation() {
        let mut motion = idle_motion();
        let now = Instant::now();
        motion.set_hero_percent("mouse", 68.0);
        motion.set_hero_charging("mouse", false, true, now);
        motion.set_hero_charging("mouse", true, true, now);
        let mid = now + Duration::from_millis(280);
        assert_eq!(motion.hero_charge_mix(mid), 0.5);
        motion.set_hero_charging("mouse", true, false, mid);
        assert_eq!(motion.hero_charge_mix(mid), 1.0);
        assert!(!motion.is_active(mid));
        motion.set_hero_charging("mouse", false, true, mid);
        motion.set_hero_percent("keyboard", 100.0);
        motion.set_hero_charging("keyboard", false, true, mid);
        assert_eq!(motion.hero_charge_mix(mid), 0.0);
        assert!(!motion.is_active(mid));
        motion.clear_hero();
        motion.set_hero_charging("keyboard", true, true, mid);
        assert_eq!(motion.hero_charge_mix(mid), 1.0);
        assert!(!motion.is_active(mid));
    }

    #[test]
    fn charge_labels_are_invisible_only_at_the_switch_point() {
        assert_eq!(charge_label_opacity(0.0), 1.0);
        assert_eq!(charge_label_opacity(1.0), 1.0);
        assert_eq!(charge_label_opacity(0.5), 0.0);
        for n in 1..=50 {
            let t = n as f32 / 100.0;
            let a = charge_label_opacity(t);
            assert!((a - charge_label_opacity(1.0 - t)).abs() < 1e-6);
            assert!(a <= charge_label_opacity(t - 0.01));
        }
    }

    #[test]
    fn glass_theme_interpolates_smoothly_and_settles_to_zero_idle() {
        let dark_bg = BackdropSnapshot {
            luminance: 0.12,
            complexity: 0.2,
            recommended_tone: "dark".into(),
            quad_tl: [15, 22, 36],
            quad_tr: [18, 25, 40],
            quad_bl: [12, 18, 30],
            quad_br: [20, 28, 44],
        };
        let light_bg = BackdropSnapshot {
            luminance: 0.92,
            complexity: 0.4,
            recommended_tone: "light".into(),
            quad_tl: [242, 246, 252],
            quad_tr: [238, 242, 250],
            quad_bl: [240, 244, 252],
            quad_br: [236, 240, 248],
        };
        let dark_theme = GlassTheme::resolve(ThemeMode::Obsidian, &dark_bg, None, true);
        let light_theme = GlassTheme::resolve(ThemeMode::Porcelain, &light_bg, None, true);

        let t0 = Instant::now();
        let mut engine = MotionEngine::new(dark_theme, false);
        engine.last_tick = t0;
        engine.set_target_theme(light_theme, t0);
        assert!(engine.is_active(t0));

        // Step 60fps for 900ms: tone_blend must rise monotonically and settle cleanly!
        let mut prev_blend = 0.0_f32;
        let mut t = t0;
        for _ in 0..55 {
            t += Duration::from_millis(16);
            engine.advance(t);
            assert!(
                engine.current_theme.tone_blend >= prev_blend - 1e-5,
                "tone_blend regressed: {} < {}",
                engine.current_theme.tone_blend,
                prev_blend
            );
            prev_blend = engine.current_theme.tone_blend;
        }
        assert!(
            !engine.is_active(t),
            "motion engine must auto-sleep after settling"
        );
        assert!((engine.current_theme.tone_blend - 1.0).abs() < 1e-4);
    }

    #[test]
    fn segmented_tab_indicator_retargets_midflight_continuously() {
        let bg = BackdropSnapshot::default();
        let theme = GlassTheme::resolve(ThemeMode::Auto, &bg, None, false);
        let t0 = Instant::now();
        let mut engine = MotionEngine::new(theme, false);
        engine.last_tick = t0;

        engine.set_tab(2, t0);
        let t1 = t0 + Duration::from_millis(80);
        engine.advance(t1);
        let mid = engine.tab_indicator;
        assert!(
            mid > 0.4 && mid < 1.9,
            "expected mid-flight indicator, got {mid}"
        );

        // Reverse direction mid-flight -> must not teleport!
        engine.set_tab(0, t1);
        let t2 = t1 + Duration::from_millis(16);
        engine.advance(t2);
        assert!(engine.tab_indicator < mid && (mid - engine.tab_indicator) < 0.6);
    }

    #[test]
    fn hero_identity_and_long_frame_recovery() {
        let bg = BackdropSnapshot::default();
        let t = Instant::now();
        let light = GlassTheme::resolve(ThemeMode::Porcelain, &bg, None, true);
        let dark = GlassTheme::resolve(ThemeMode::Obsidian, &bg, None, true);
        let mut motion = MotionEngine::new(light, false);
        motion.set_hero_percent("A", 100.0);
        motion.set_hero_percent("B", 4.0);
        assert_eq!(motion.hero_ring_pct, 4.0);
        motion.set_target_theme(dark, t);
        motion.set_hero_percent("B", 5.0);
        motion.set_tab(2, t);
        motion.trigger_click("hero-pin", t);
        motion.trigger_expand_reveal(t);
        motion.sync_toggle("test", false);
        motion.sync_toggle("test", true);
        motion.advance(t + Duration::from_millis(16));
        assert!((4.0..5.0).contains(&motion.hero_ring_pct) && motion.hero_ring_pct > 4.0);
        motion.advance(t + Duration::from_millis(340));
        assert_eq!(motion.hero_ring_pct, 5.0);
        assert_eq!(motion.tab_indicator, 2.0);
        assert_eq!(motion.toggle_pos("test", false), 1.0);
        assert_eq!(motion.current_theme.max_visual_diff(&dark), 0.0);
        assert!(motion.click_pulses.is_empty());
        assert!(motion.expand_reveal_started.is_none());
        motion.clear_hero();
        motion.set_hero_percent("B", 3.0);
        assert_eq!(motion.hero_ring_pct, 3.0);
    }

    #[test]
    fn repeated_tab_does_not_restart_fade_and_click_pulses_are_renderable() {
        let theme = GlassTheme::resolve(ThemeMode::Auto, &BackdropSnapshot::default(), None, true);
        let mut motion = MotionEngine::new(theme, false);
        let t = Instant::now();
        motion.set_tab(1, t);
        motion.set_tab(1, t + Duration::from_millis(100));
        assert_eq!(motion.tab_reveal_started, Some(t));
        for key in ["hero-pin", "th-dec", "th-inc"] {
            motion.trigger_click(key, t);
            let bg = apply_click_pulse_bg(
                theme.card,
                theme.charge,
                motion.click_pulse_strength(key, t),
            );
            assert_ne!(bg, theme.card);
            let pulse = motion.click_pulse_strength(key, t + Duration::from_millis(250));
            assert_eq!(
                apply_click_pulse_bg(theme.card, theme.charge, pulse),
                theme.card
            );
        }
    }

    #[test]
    fn theme_transition_is_strictly_monotonic_with_zero_strobe_and_translucent_glass() {
        let luma = |c: Hsla| -> f32 {
            let r: gpui::Rgba = c.into();
            0.2126 * r.r + 0.7152 * r.g + 0.0722 * r.b
        };
        let dark_bg = BackdropSnapshot {
            luminance: 0.14,
            complexity: 0.30,
            recommended_tone: "dark".into(),
            quad_tl: [16, 22, 34],
            quad_tr: [20, 28, 42],
            quad_bl: [14, 18, 28],
            quad_br: [22, 30, 46],
        };
        let light_bg = BackdropSnapshot {
            luminance: 0.88,
            complexity: 0.35,
            recommended_tone: "light".into(),
            quad_tl: [238, 242, 250],
            quad_tr: [232, 238, 248],
            quad_bl: [236, 240, 248],
            quad_br: [228, 236, 248],
        };
        let light = GlassTheme::resolve(ThemeMode::Porcelain, &light_bg, None, true);
        let dark = GlassTheme::resolve(ThemeMode::Obsidian, &dark_bg, None, true);

        // Glass translucency invariant: genuine translucent Apple Liquid Glass, never >46% solid frost veil!
        assert!(light.effective_veil() <= 0.46 && light.effective_veil() >= 0.18);
        assert!(dark.effective_veil() <= 0.46 && dark.effective_veil() >= 0.22);

        // Light -> Dark transition across 40 frames at 16ms: EVERY key token moves monotonically with zero strobe!
        let t0 = Instant::now();
        let mut motion = MotionEngine::new(light, false);
        motion.last_tick = t0;
        motion.set_target_theme(dark, t0);

        let mut prev_tone = motion.current_theme.tone_blend;
        let mut prev_ink_luma = luma(motion.current_theme.ink);
        let mut prev_card_luma = luma(motion.current_theme.card);
        let mut prev_badge_luma = luma(motion.current_theme.native_badge().0);
        let mut t = t0;
        for frame in 1..=40 {
            t += Duration::from_millis(16);
            motion.advance(t);
            let cur = motion.current_theme;
            let ink_l = luma(cur.ink);
            let card_l = luma(cur.card);
            let badge_l = luma(cur.native_badge().0);

            assert!(
                cur.tone_blend <= prev_tone + 1e-5,
                "frame {frame}: tone_blend reversed"
            );
            assert!(
                (prev_tone - cur.tone_blend) <= 0.25,
                "frame {frame}: tone_blend teleported"
            );
            assert!(
                ink_l >= prev_ink_luma - 1e-4,
                "frame {frame}: ink flashed backward"
            );
            assert!(
                card_l <= prev_card_luma + 1e-4,
                "frame {frame}: card flashed backward"
            );
            assert!(
                badge_l <= prev_badge_luma + 1e-4,
                "frame {frame}: native_badge flashed backward"
            );

            prev_tone = cur.tone_blend;
            prev_ink_luma = ink_l;
            prev_card_luma = card_l;
            prev_badge_luma = badge_l;
        }
        assert!(
            !motion.is_active(t),
            "must settle cleanly to 0 Hz within 640ms"
        );
        assert_eq!(motion.current_theme.max_visual_diff(&dark), 0.0);
    }

    #[test]
    fn wake_from_long_idle_never_teleports_on_first_frame() {
        let bg = BackdropSnapshot::default();
        let light = GlassTheme::resolve(ThemeMode::Porcelain, &bg, None, true);
        let dark = GlassTheme::resolve(ThemeMode::Obsidian, &bg, None, true);

        let t0 = Instant::now();
        let mut motion = MotionEngine::new(light, false);
        motion.last_tick = t0;
        motion.sync_toggle("tog-test", false);

        // Simulate 10 full seconds of idle sleep before user interacts!
        let wake = t0 + Duration::from_secs(10);
        motion.set_target_theme(dark, wake);
        motion.set_tab(2, wake);
        motion.advance(wake + Duration::from_millis(16));

        assert!(
            motion.current_theme.tone_blend > 0.55 && motion.current_theme.tone_blend < 0.95,
            "waking from idle must start smoothly, got tone_blend={}",
            motion.current_theme.tone_blend
        );
        assert!(
            motion.tab_indicator > 0.15 && motion.tab_indicator < 1.2,
            "waking from idle must slide tab smoothly, got tab_indicator={}",
            motion.tab_indicator
        );
    }

    #[test]
    fn expand_motion_for_edge_respects_all_five_anchor_directions_and_reduced_motion() {
        let mut motion = idle_motion();
        let t0 = Instant::now();
        motion.trigger_expand_reveal(t0);
        let mid = t0 + Duration::from_millis(40);

        for top_edge in [DockEdge::TopCenter, DockEdge::TopRight] {
            let (op, dx, dy) = motion.expand_motion_for_edge(top_edge, false, mid);
            assert!((0.25..1.0).contains(&op));
            assert_eq!(dx, 0.0);
            assert!(dy < 0.0, "top edge must slide down from -y, got dy={dy}");
        }

        let (_, dx_br, dy_br) = motion.expand_motion_for_edge(DockEdge::BottomRight, false, mid);
        assert_eq!(dx_br, 0.0);
        assert!(
            dy_br > 0.0,
            "bottom-right edge must slide up from +y, got dy={dy_br}"
        );

        let (_, dx_l, dy_l) = motion.expand_motion_for_edge(DockEdge::LeftRail, false, mid);
        assert!(
            dx_l < 0.0,
            "left rail must slide right from -x, got dx={dx_l}"
        );
        assert_eq!(dy_l, 0.0);

        let (_, dx_r, dy_r) = motion.expand_motion_for_edge(DockEdge::RightRail, false, mid);
        assert!(
            dx_r > 0.0,
            "right rail must slide left from +x, got dx={dx_r}"
        );
        assert_eq!(dy_r, 0.0);

        for edge in crate::telemetry_ui::ALL_DOCK_EDGES {
            let (op, dx, dy) = motion.expand_motion_for_edge(edge, true, mid);
            assert!((0.40..1.0).contains(&op));
            assert_eq!((dx, dy), (0.0, 0.0), "reduced motion must zero translation");
        }

        let done = t0 + Duration::from_millis(260);
        assert_eq!(
            motion.expand_motion_for_edge(DockEdge::BottomRight, false, done),
            (1.0, 0.0, 0.0)
        );
    }
}

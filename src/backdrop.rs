//! Real-time multi-point Windows desktop backdrop optical sampler for Apple Liquid Glass.
//! - Samples up to 16 perimeter points 4px OUTSIDE VoltDock's HWND via Win32 GDI `GetDC(NULL)` + `BitBlt`,
//!   filtering out any point clamped inside the HWND or duplicated at monitor edges (P2-03).
//! - Deselects the compatible bitmap BEFORE calling `GetDIBits` per Microsoft Win32 contract (P1-04),
//!   tracks per-pixel `BitBlt` success, and requires >= 4 valid samples before updating backdrop state.

use crate::model::BackdropSnapshot;

const HYSTERESIS_DARK_CEIL: f32 = 0.40;
const HYSTERESIS_LIGHT_FLOOR: f32 = 0.60;
const MIN_VALID_SAMPLES: usize = 4;

/// Context metadata fed into `BackdropSmoother` so intentional user desktop/window switches
/// respond in ~130–180ms while dynamic animated wallpapers/videos never cause polarity flicker!
#[derive(Debug, Clone, Copy, Default)]
pub struct BackdropMotionContext {
    /// True during the ~700ms window right after an OS foreground/minimize/virtual-desktop/display switch.
    pub context_switch: bool,
    /// True while the user is actively dragging VoltDock across the desktop.
    pub dragging: bool,
}

/// Stateful context-aware Schmitt-trigger + dynamic-volatility temporal filter.
/// - Fast tracking (`~130–180ms`) on explicit OS window/desktop switches or user drag
/// - Automatic dynamic-backdrop volatility detection (`Wallpaper Engine` / video / scrolling):
///   damps RGB tint to silky cinema ambient glow (`alpha = 0.10`), widens dwell (`1600ms`),
///   and engages anti-flap cooldown (`1800–3200ms`) so moving backgrounds NEVER flicker!
#[derive(Debug, Clone, Default)]
pub struct BackdropSmoother {
    initialized: bool,
    luminance: f32,
    complexity: f32,
    quad_tl: [f32; 3],
    quad_tr: [f32; 3],
    quad_bl: [f32; 3],
    quad_br: [f32; 3],
    last_tone: Option<String>,
    prev_raw_luma: f32,
    volatility: f32,
    pending_tone: Option<&'static str>,
    pending_since_ms: u64,
    last_switch_ms: u64,
    recent_flips: u8,
}

impl BackdropSmoother {
    pub fn is_dynamic_backdrop(&self) -> bool {
        self.volatility >= 0.032
    }

    pub fn smooth(
        &mut self,
        raw: BackdropSnapshot,
        ctx: BackdropMotionContext,
        now_ms: u64,
    ) -> BackdropSnapshot {
        let to_f3 = |c: [u8; 3]| [c[0] as f32, c[1] as f32, c[2] as f32];
        let to_u3 = |c: [f32; 3]| {
            [
                c[0].round().clamp(0.0, 255.0) as u8,
                c[1].round().clamp(0.0, 255.0) as u8,
                c[2].round().clamp(0.0, 255.0) as u8,
            ]
        };
        let blend3 = |cur: [f32; 3], nxt: [f32; 3], a: f32| {
            [
                cur[0] + (nxt[0] - cur[0]) * a,
                cur[1] + (nxt[1] - cur[1]) * a,
                cur[2] + (nxt[2] - cur[2]) * a,
            ]
        };

        if !raw.luminance.is_finite() || !raw.complexity.is_finite() {
            return BackdropSnapshot {
                luminance: self.luminance.clamp(0.0, 1.0),
                complexity: self.complexity.clamp(0.0, 1.0),
                recommended_tone: self.last_tone.clone().unwrap_or_else(|| "dark".to_string()),
                quad_tl: to_u3(self.quad_tl),
                quad_tr: to_u3(self.quad_tr),
                quad_bl: to_u3(self.quad_bl),
                quad_br: to_u3(self.quad_br),
            };
        }

        if !self.initialized {
            self.initialized = true;
            self.luminance = raw.luminance;
            self.complexity = raw.complexity;
            self.quad_tl = to_f3(raw.quad_tl);
            self.quad_tr = to_f3(raw.quad_tr);
            self.quad_bl = to_f3(raw.quad_bl);
            self.quad_br = to_f3(raw.quad_br);
            self.last_tone = Some(raw.recommended_tone.clone());
            self.prev_raw_luma = raw.luminance;
            self.volatility = 0.0;
            self.pending_tone = None;
            self.pending_since_ms = 0;
            self.last_switch_ms = 0;
            self.recent_flips = 0;
            return raw;
        }

        // 1. Track steady-state backdrop motion (animated wallpaper / video) separately from intentional switches
        let raw_delta = (raw.luminance - self.prev_raw_luma).abs();
        self.prev_raw_luma = raw.luminance;
        if ctx.context_switch || ctx.dragging {
            self.volatility *= 0.65;
            self.recent_flips = 0;
        } else if raw_delta >= 0.015 {
            self.volatility = (self.volatility * 0.72 + raw_delta * 0.28).min(0.60);
        } else {
            self.volatility *= 0.86;
        }

        let is_dynamic = !ctx.context_switch && !ctx.dragging && self.volatility >= 0.032;

        // 2. Adaptive tracking speed: instant on desktop switch, silky damped on moving wallpapers/videos
        let (luma_alpha, rgb_alpha) = if ctx.context_switch {
            (0.72, 0.68)
        } else if ctx.dragging {
            (0.58, 0.55)
        } else if is_dynamic {
            (0.14, 0.10)
        } else {
            (0.34, 0.32)
        };

        self.luminance += (raw.luminance - self.luminance) * luma_alpha;
        self.complexity += (raw.complexity - self.complexity) * luma_alpha;
        self.quad_tl = blend3(self.quad_tl, to_f3(raw.quad_tl), rgb_alpha);
        self.quad_tr = blend3(self.quad_tr, to_f3(raw.quad_tr), rgb_alpha);
        self.quad_bl = blend3(self.quad_bl, to_f3(raw.quad_bl), rgb_alpha);
        self.quad_br = blend3(self.quad_br, to_f3(raw.quad_br), rgb_alpha);

        // 3. Wide Schmitt trigger (`0.40..0.60`) + sustained dwell + anti-flap cooldown
        let current_tone: &'static str = match self.last_tone.as_deref() {
            Some("light") => "light",
            Some("dark") => "dark",
            _ => {
                if self.luminance < 0.5 {
                    "dark"
                } else {
                    "light"
                }
            }
        };
        let desired_tone: &'static str = if self.luminance <= HYSTERESIS_DARK_CEIL {
            "dark"
        } else if self.luminance >= HYSTERESIS_LIGHT_FLOOR {
            "light"
        } else {
            current_tone
        };

        let final_tone = if desired_tone == current_tone {
            self.pending_tone = None;
            current_tone
        } else {
            if self.pending_tone != Some(desired_tone) {
                self.pending_tone = Some(desired_tone);
                self.pending_since_ms = now_ms;
            }
            let (required_dwell_ms, required_cooldown_ms) = if ctx.context_switch {
                (40_u64, 0_u64)
            } else if ctx.dragging {
                (120_u64, 250_u64)
            } else if is_dynamic {
                (1600_u64, if self.recent_flips >= 2 { 3200 } else { 1800 })
            } else {
                (380_u64, if self.recent_flips >= 2 { 2200 } else { 900 })
            };

            let dwelled = now_ms.saturating_sub(self.pending_since_ms) >= required_dwell_ms;
            let cooled = required_cooldown_ms == 0
                || self.last_switch_ms == 0
                || now_ms.saturating_sub(self.last_switch_ms) >= required_cooldown_ms;

            if dwelled && cooled {
                if !ctx.context_switch
                    && self.last_switch_ms > 0
                    && now_ms.saturating_sub(self.last_switch_ms) < 6000
                {
                    self.recent_flips = self.recent_flips.saturating_add(1).min(4);
                } else if ctx.context_switch {
                    self.recent_flips = 0;
                }
                self.last_switch_ms = now_ms;
                self.pending_tone = None;
                desired_tone
            } else {
                current_tone
            }
        };

        let recommended_tone = final_tone.to_string();
        self.last_tone = Some(recommended_tone.clone());

        BackdropSnapshot {
            luminance: self.luminance.clamp(0.0, 1.0),
            complexity: self.complexity.clamp(0.0, 1.0),
            recommended_tone,
            quad_tl: to_u3(self.quad_tl),
            quad_tr: to_u3(self.quad_tr),
            quad_bl: to_u3(self.quad_bl),
            quad_br: to_u3(self.quad_br),
        }
    }
}

/// Pure optical analyzer converting sampled RGB pixels (with quadrant tag 0=TL, 1=TR, 2=BL, 3=BR)
/// into mean luminance, visual complexity, recommended glass polarity, and 4-quadrant edge RGBs.
pub fn analyze_rgb_samples(
    samples: &[(u8, u8, u8, u8)],
    prev_tone: Option<&str>,
) -> BackdropSnapshot {
    if samples.is_empty() {
        return BackdropSnapshot::default();
    }

    let n = samples.len() as f64;
    let mut sum_luma = 0.0f64;
    let mut sum_r = 0.0f64;
    let mut sum_g = 0.0f64;
    let mut sum_b = 0.0f64;

    let mut q_sum = [[0u32; 3]; 4];
    let mut q_cnt = [0u32; 4];

    for &(r, g, b, q) in samples {
        let rf = r as f64;
        let gf = g as f64;
        let bf = b as f64;
        sum_r += rf;
        sum_g += gf;
        sum_b += bf;
        sum_luma += (0.2126 * rf + 0.7152 * gf + 0.0722 * bf) / 255.0;

        let qi = (q as usize).min(3);
        q_sum[qi][0] += r as u32;
        q_sum[qi][1] += g as u32;
        q_sum[qi][2] += b as u32;
        q_cnt[qi] += 1;
    }

    let mean_r = sum_r / n;
    let mean_g = sum_g / n;
    let mean_b = sum_b / n;
    let luminance = (sum_luma / n).clamp(0.0, 1.0) as f32;

    let mut var_sum = 0.0f64;
    for &(r, g, b, _) in samples {
        let dr = r as f64 - mean_r;
        let dg = g as f64 - mean_g;
        let db = b as f64 - mean_b;
        var_sum += (dr * dr + dg * dg + db * db) / 3.0;
    }
    let stddev = (var_sum / n).sqrt();
    let complexity = (stddev / 72.0).clamp(0.0, 1.0) as f32;

    // P2-04: On first sample (`prev_tone = None`), decide strictly at 0.50 without dark bias!
    let recommended_tone = if luminance < HYSTERESIS_DARK_CEIL {
        "dark"
    } else if luminance >= HYSTERESIS_LIGHT_FLOOR {
        "light"
    } else {
        match prev_tone {
            Some("light") => "light",
            Some("dark") => "dark",
            _ => {
                if luminance < 0.5 {
                    "dark"
                } else {
                    "light"
                }
            }
        }
    }
    .to_string();

    let fallback = [
        mean_r.round().clamp(0.0, 255.0) as u8,
        mean_g.round().clamp(0.0, 255.0) as u8,
        mean_b.round().clamp(0.0, 255.0) as u8,
    ];
    let quad = |qi: usize| -> [u8; 3] {
        std::array::from_fn(|i| {
            q_sum[qi][i]
                .checked_div(q_cnt[qi])
                .map_or(fallback[i], |v| v as u8)
        })
    };

    BackdropSnapshot {
        luminance,
        complexity,
        recommended_tone,
        quad_tl: quad(0),
        quad_tr: quad(1),
        quad_bl: quad(2),
        quad_br: quad(3),
    }
}

/// Filters candidate perimeter sample points so every accepted point lies strictly inside
/// the monitor bounds AND strictly outside VoltDock's own window rect (P2-03).
pub fn build_valid_perimeter_points(
    [wr_left, wr_top, wr_right, wr_bottom]: [i32; 4],
    [mon_left, mon_top, mon_right, mon_bottom]: [i32; 4],
) -> Vec<(i32, i32, u8)> {
    let w = (wr_right - wr_left).max(1);
    let h = (wr_bottom - wr_top).max(1);
    let margin = 4;

    let mut raw: Vec<(i32, i32, u8)> = Vec::with_capacity(16);
    for i in 0..6 {
        let x = wr_left + (w * (i * 2 + 1)) / 12;
        raw.push((x, wr_top - margin, if i < 3 { 0 } else { 1 }));
    }
    for i in 0..6 {
        let x = wr_left + (w * (i * 2 + 1)) / 12;
        raw.push((x, wr_bottom + margin, if i < 3 { 2 } else { 3 }));
    }
    raw.push((wr_left - margin, wr_top + h / 4, 0));
    raw.push((wr_left - margin, wr_top + (h * 3) / 4, 2));
    raw.push((wr_right + margin, wr_top + h / 4, 1));
    raw.push((wr_right + margin, wr_top + (h * 3) / 4, 3));

    let mut valid = Vec::with_capacity(16);
    for (x, y, q) in raw {
        let in_monitor = x >= mon_left && x < mon_right && y >= mon_top && y < mon_bottom;
        let inside_hud = x >= wr_left && x < wr_right && y >= wr_top && y < wr_bottom;
        if in_monitor && !inside_hud && !valid.iter().any(|&(vx, vy, _)| vx == x && vy == y) {
            valid.push((x, y, q));
        }
    }
    valid
}

/// Returns true when two backdrop snapshots differ meaningfully enough to feed 60fps UI interpolation.
pub fn backdrop_changed_meaningfully(a: &BackdropSnapshot, b: &BackdropSnapshot) -> bool {
    if a.recommended_tone != b.recommended_tone {
        return true;
    }
    if (a.luminance - b.luminance).abs() >= 0.008 {
        return true;
    }
    if (a.complexity - b.complexity).abs() >= 0.02 {
        return true;
    }
    let max_rgb_diff = |x: [u8; 3], y: [u8; 3]| -> i32 {
        (x[0] as i32 - y[0] as i32)
            .abs()
            .max((x[1] as i32 - y[1] as i32).abs())
            .max((x[2] as i32 - y[2] as i32).abs())
    };
    max_rgb_diff(a.quad_tl, b.quad_tl) >= 3
        || max_rgb_diff(a.quad_tr, b.quad_tr) >= 3
        || max_rgb_diff(a.quad_bl, b.quad_bl) >= 3
        || max_rgb_diff(a.quad_br, b.quad_br) >= 3
}

/// Samples valid desktop perimeter pixels 4px outside VoltDock's HWND via Win32 GDI.
/// Deselects the compatible bitmap BEFORE `GetDIBits` per Win32 contract (P1-04).
#[cfg(windows)]
pub fn sample_desktop_perimeter(
    hud_hwnd: Option<isize>,
    prev_tone: Option<&str>,
) -> Option<BackdropSnapshot> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW, HDC, HGDIOBJ,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let raw_hwnd = hud_hwnd.filter(|&h| h != 0)?;
    let hwnd = HWND(raw_hwnd as *mut _);

    unsafe {
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return None;
        }
        let w = (wr.right - wr.left).max(1);
        let h = (wr.bottom - wr.top).max(1);
        if w < 16 || h < 16 {
            return None;
        }

        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let bounds = mi.rcMonitor;

        let pts = build_valid_perimeter_points(
            [wr.left, wr.top, wr.right, wr.bottom],
            [bounds.left, bounds.top, bounds.right, bounds.bottom],
        );
        if pts.len() < MIN_VALID_SAMPLES {
            return None;
        }

        struct ScreenDcGuard(HDC);
        impl Drop for ScreenDcGuard {
            fn drop(&mut self) {
                if !self.0.0.is_null() {
                    unsafe {
                        let _ = ReleaseDC(None, self.0);
                    }
                }
            }
        }
        struct MemDcGuard(HDC);
        impl Drop for MemDcGuard {
            fn drop(&mut self) {
                if !self.0.0.is_null() {
                    unsafe {
                        let _ = DeleteDC(self.0);
                    }
                }
            }
        }
        struct BitmapGuard(HGDIOBJ);
        impl Drop for BitmapGuard {
            fn drop(&mut self) {
                if !self.0.0.is_null() {
                    unsafe {
                        let _ = DeleteObject(self.0);
                    }
                }
            }
        }

        let screen_dc = ScreenDcGuard(GetDC(None));
        if screen_dc.0.0.is_null() {
            return None;
        }
        let mem_dc = MemDcGuard(CreateCompatibleDC(Some(screen_dc.0)));
        if mem_dc.0.0.is_null() {
            return None;
        }
        let n_pts = pts.len() as i32;
        let hbm = CreateCompatibleBitmap(screen_dc.0, n_pts, 1);
        if hbm.0.is_null() {
            return None;
        }
        let _bm_guard = BitmapGuard(HGDIOBJ(hbm.0));

        // P1-04: Validate SelectObject result and restore prev_obj BEFORE calling GetDIBits!
        let prev_obj = SelectObject(mem_dc.0, HGDIOBJ(hbm.0));
        if prev_obj.0.is_null() {
            return None;
        }

        let mut ok_mask = vec![false; pts.len()];
        let mut ok_count = 0usize;
        for (idx, &(sx, sy, _)) in pts.iter().enumerate() {
            if BitBlt(
                mem_dc.0,
                idx as i32,
                0,
                1,
                1,
                Some(screen_dc.0),
                sx,
                sy,
                SRCCOPY,
            )
            .is_ok()
            {
                ok_mask[idx] = true;
                ok_count += 1;
            }
        }

        // CRITICAL Win32 contract (P1-04): bitmap MUST NOT be selected into mem_dc during GetDIBits!
        let _ = SelectObject(mem_dc.0, prev_obj);

        if ok_count < MIN_VALID_SAMPLES {
            return None;
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: n_pts,
                biHeight: -1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; pts.len() * 4];
        let lines = GetDIBits(
            mem_dc.0,
            hbm,
            0,
            1,
            Some(bgra.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines <= 0 {
            return None;
        }

        let mut samples = Vec::with_capacity(ok_count);
        for (idx, &(_, _, quad)) in pts.iter().enumerate() {
            if !ok_mask[idx] {
                continue;
            }
            let base = idx * 4;
            let b = bgra[base];
            let g = bgra[base + 1];
            let r = bgra[base + 2];
            samples.push((r, g, b, quad));
        }
        if samples.len() < MIN_VALID_SAMPLES {
            return None;
        }

        Some(analyze_rgb_samples(&samples, prev_tone))
    }
}

#[cfg(not(windows))]
pub fn sample_desktop_perimeter(
    _hud_hwnd: Option<isize>,
    _prev_tone: Option<&str>,
) -> Option<BackdropSnapshot> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn dark_and_light_uniform_vs_complex_backdrops_map_correctly() {
        let dark = vec![(18, 22, 30, 0); 16];
        let s_dark = analyze_rgb_samples(&dark, None);
        assert!(s_dark.luminance < 0.15);
        assert!(s_dark.complexity < 0.01);
        assert_eq!(s_dark.recommended_tone, "dark");

        let light = vec![(242, 245, 250, 1); 16];
        let s_light = analyze_rgb_samples(&light, None);
        assert!(s_light.luminance > 0.9);
        assert!(s_light.complexity < 0.01);
        assert_eq!(s_light.recommended_tone, "light");

        // Mid-gray #808080 (~0.502 >= 0.5) on first sample (prev_tone = None) picks light cleanly (P2-04).
        let mid = vec![(128, 128, 128, 0); 16];
        assert_eq!(analyze_rgb_samples(&mid, None).recommended_tone, "light");

        let mut busy = Vec::new();
        for i in 0..16 {
            if i % 2 == 0 {
                busy.push((15, 20, 30, (i % 4) as u8));
            } else {
                busy.push((245, 240, 230, (i % 4) as u8));
            }
        }
        assert!(analyze_rgb_samples(&busy, None).complexity > 0.9);
    }

    #[test]
    fn perimeter_points_never_fall_inside_hud_even_when_docked_flush_to_monitor_top() {
        // P2-03: Top-docked window flush at y = 0 must discard top-edge points instead of clamping into HUD!
        let pts = build_valid_perimeter_points([800, 0, 1160, 58], [0, 0, 2560, 1600]);
        assert!(pts.len() >= 10); // 6 bottom + 2 left + 2 right remain valid
        for (x, y, _) in pts {
            let inside_hud = (800..1160).contains(&x) && (0..58).contains(&y);
            assert!(!inside_hud, "point ({x}, {y}) fell inside HUD rect!");
            assert!((0..2560).contains(&x) && (0..1600).contains(&y));
        }
    }

    #[test]
    fn hysteresis_prevents_flicker_near_0_5_threshold() {
        let mid = vec![(128, 128, 128, 0); 16];
        assert_eq!(
            analyze_rgb_samples(&mid, Some("light")).recommended_tone,
            "light"
        );
        assert_eq!(
            analyze_rgb_samples(&mid, Some("dark")).recommended_tone,
            "dark"
        );
    }

    #[test]
    fn fast_desktop_context_switch_settles_within_160ms() {
        let mut sm = BackdropSmoother::default();
        let dark = BackdropSnapshot {
            luminance: 0.14,
            complexity: 0.15,
            recommended_tone: "dark".into(),
            quad_tl: [18, 22, 32],
            quad_tr: [18, 22, 32],
            quad_bl: [18, 22, 32],
            quad_br: [18, 22, 32],
        };
        let bright = BackdropSnapshot {
            luminance: 0.92,
            complexity: 0.35,
            recommended_tone: "light".into(),
            quad_tl: [242, 246, 255],
            quad_tr: [242, 246, 255],
            quad_bl: [242, 246, 255],
            quad_br: [242, 246, 255],
        };
        let first = sm.smooth(dark, BackdropMotionContext::default(), 1000);
        assert_eq!(first.recommended_tone, "dark");

        // User switches from dark desktop to white browser (45ms burst cadence with context_switch=true)
        let ctx = BackdropMotionContext {
            context_switch: true,
            dragging: false,
        };
        let s1 = sm.smooth(bright.clone(), ctx, 1045);
        assert!(s1.luminance > 0.60 && s1.luminance < 0.85);
        assert_eq!(
            s1.recommended_tone, "dark",
            "1st sample starts 40ms confirmation dwell"
        );
        let s2 = sm.smooth(bright, ctx, 1090);
        assert_eq!(
            s2.recommended_tone, "light",
            "desktop switch must complete within 90ms (2 quick samples)!"
        );
        assert!(s2.luminance > 0.84);
    }

    #[test]
    fn dynamic_flashing_wallpaper_never_flickers_and_damps_rgb() {
        let mut sm = BackdropSmoother::default();
        let dark = BackdropSnapshot {
            luminance: 0.14,
            complexity: 0.4,
            recommended_tone: "dark".into(),
            quad_tl: [20, 24, 36],
            quad_tr: [20, 24, 36],
            quad_bl: [20, 24, 36],
            quad_br: [20, 24, 36],
        };
        let bright = BackdropSnapshot {
            luminance: 0.88,
            complexity: 0.5,
            recommended_tone: "light".into(),
            quad_tl: [236, 240, 250],
            quad_tr: [236, 240, 250],
            quad_bl: [236, 240, 250],
            quad_br: [236, 240, 250],
        };

        let mut t = 1000_u64;
        let mut prev_tone = sm
            .smooth(dark.clone(), BackdropMotionContext::default(), t)
            .recommended_tone;
        let mut flips = 0_u32;
        let mut max_rgb_step = 0_i32;
        let mut prev_r = dark.quad_tl[0] as i32;

        // Simulate 10 seconds of violent dynamic wallpaper/video alternating dark<->bright every 360ms (no window switch!)
        for step in 1..=55 {
            t += 180;
            let sample = if (step / 2) % 2 == 0 {
                bright.clone()
            } else {
                dark.clone()
            };
            let out = sm.smooth(sample, BackdropMotionContext::default(), t);
            if out.recommended_tone != prev_tone {
                flips += 1;
                prev_tone = out.recommended_tone;
            }
            if step >= 4 {
                let dr = (out.quad_tl[0] as i32 - prev_r).abs();
                max_rgb_step = max_rgb_step.max(dr);
            }
            prev_r = out.quad_tl[0] as i32;
        }
        assert!(
            sm.is_dynamic_backdrop(),
            "volatility detector must identify dynamic wallpaper"
        );
        assert_eq!(
            flips, 0,
            "violent dynamic wallpaper must produce ZERO polarity flips"
        );
        assert!(
            max_rgb_step <= 32,
            "dynamic RGB tint must be smoothly damped, got max step {max_rgb_step}"
        );

        // Once the dynamic wallpaper genuinely settles into a sustained bright daylight scene (>1.8s), it adapts cleanly!
        let mut settled = prev_tone;
        for _ in 0..16 {
            t += 180;
            settled = sm
                .smooth(bright.clone(), BackdropMotionContext::default(), t)
                .recommended_tone;
        }
        assert_eq!(
            settled, "light",
            "sustained new lighting scene must eventually adapt cleanly"
        );
    }

    proptest! {
        #[test]
        fn analyzer_outputs_always_stay_within_unit_bounds(
            r1 in 0u8..=255u8,
            g1 in 0u8..=255u8,
            b1 in 0u8..=255u8,
            r2 in 0u8..=255u8,
            g2 in 0u8..=255u8,
            b2 in 0u8..=255u8,
        ) {
            let samples = vec![(r1, g1, b1, 0), (r2, g2, b2, 3)];
            let out = analyze_rgb_samples(&samples, None);
            prop_assert!(out.luminance >= 0.0 && out.luminance <= 1.0);
            prop_assert!(out.complexity >= 0.0 && out.complexity <= 1.0);
            prop_assert!(out.recommended_tone == "dark" || out.recommended_tone == "light");
        }
    }
}

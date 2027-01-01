//! Bio-Sync Ultimate Pixel-ECG Oscilloscope Backdrop:
//! - Battery-level adaptive bio-rhythm waveforms (<26% vigorous fast-charge surge, 26..92% deep
//!   resonant twin-beat, >=92% serene trickle micro-pulse)
//! - 36-segment exponential CRT phosphor decay with seamless `360 -> 0` wrap-around continuity
//! - Physical wet/dry phase-shift across the live battery liquid meniscus (`0..pct%` energized
//!   with soft bloom vs `pct%..100%` crisp pixel-dashed preview)
//! - Closed-form zero-allocation QRS excitation + VFD gravity peak-hold terrain queries

use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, IntoElement, PathBuilder, Pixels, Styled,
    canvas, div, point, px, quad, size,
};

use crate::ui::theme::{GlassTheme, lerp_hsla_rgba};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcgVariant {
    Hero,
    Row,
}

pub const HERO_VB_W: f32 = 360.0;
pub const HERO_BASELINE_Y: f32 = 68.0;
pub const HERO_MAX_DEV: f32 = 46.0;
const HERO_TAIL_VB: f32 = 128.0;
const PHOSPHOR_SEGMENTS: usize = 36;

/// Classic resonant twin-beat waveform (`26% .. 91%` steady-state charge, `4.0s` cycle).
const HERO_ECG_POINTS: &[(f32, f32)] = &[
    (0.0, 68.0),
    (38.0, 68.0),
    (44.0, 64.0),
    (50.0, 64.0),
    (54.0, 68.0),
    (72.0, 68.0),
    (76.0, 75.0),
    (80.0, 75.0),
    (82.0, 26.0),
    (86.0, 26.0),
    (88.0, 88.0),
    (92.0, 88.0),
    (96.0, 68.0),
    (110.0, 68.0),
    (116.0, 59.0),
    (128.0, 59.0),
    (134.0, 68.0),
    (194.0, 68.0),
    (200.0, 64.0),
    (206.0, 64.0),
    (210.0, 68.0),
    (228.0, 68.0),
    (232.0, 75.0),
    (236.0, 75.0),
    (238.0, 24.0),
    (242.0, 24.0),
    (244.0, 88.0),
    (248.0, 88.0),
    (252.0, 68.0),
    (266.0, 68.0),
    (272.0, 59.0),
    (284.0, 59.0),
    (290.0, 68.0),
    (360.0, 68.0),
];

/// Vigorous high-amplitude 3-beat surge (`< 26%` low-battery fast charge, `3.1s` cycle).
const FAST_HERO_ECG_POINTS: &[(f32, f32)] = &[
    (0.0, 68.0),
    (24.0, 68.0),
    (28.0, 62.0),
    (33.0, 68.0),
    (44.0, 68.0),
    (47.0, 77.0),
    (50.0, 20.0),
    (54.0, 20.0),
    (57.0, 91.0),
    (60.0, 91.0),
    (64.0, 68.0),
    (76.0, 68.0),
    (82.0, 57.0),
    (90.0, 68.0),
    (124.0, 68.0),
    (128.0, 62.0),
    (133.0, 68.0),
    (144.0, 68.0),
    (147.0, 77.0),
    (150.0, 22.0),
    (154.0, 22.0),
    (157.0, 90.0),
    (160.0, 90.0),
    (164.0, 68.0),
    (176.0, 68.0),
    (182.0, 57.0),
    (190.0, 68.0),
    (236.0, 68.0),
    (240.0, 62.0),
    (245.0, 68.0),
    (256.0, 68.0),
    (259.0, 77.0),
    (262.0, 21.0),
    (266.0, 21.0),
    (269.0, 91.0),
    (272.0, 91.0),
    (276.0, 68.0),
    (288.0, 68.0),
    (294.0, 57.0),
    (304.0, 68.0),
    (360.0, 68.0),
];

/// Serene crystalline micro-pulse (`>= 92%` near-full trickle care, `5.2s` cycle).
const TRICKLE_HERO_ECG_POINTS: &[(f32, f32)] = &[
    (0.0, 68.0),
    (74.0, 68.0),
    (82.0, 64.0),
    (90.0, 68.0),
    (108.0, 68.0),
    (113.0, 71.0),
    (117.0, 49.0),
    (121.0, 49.0),
    (125.0, 74.0),
    (129.0, 68.0),
    (144.0, 68.0),
    (154.0, 63.0),
    (164.0, 68.0),
    (254.0, 68.0),
    (262.0, 71.0),
    (266.0, 51.0),
    (270.0, 51.0),
    (274.0, 74.0),
    (278.0, 68.0),
    (294.0, 68.0),
    (304.0, 63.0),
    (314.0, 68.0),
    (360.0, 68.0),
];

const ROW_ECG_POINTS: &[(f32, f32)] = &[
    (0.0, 28.0),
    (52.0, 28.0),
    (58.0, 25.0),
    (64.0, 25.0),
    (68.0, 28.0),
    (84.0, 28.0),
    (88.0, 34.0),
    (92.0, 34.0),
    (94.0, 9.0),
    (98.0, 9.0),
    (100.0, 39.0),
    (104.0, 39.0),
    (108.0, 28.0),
    (122.0, 28.0),
    (128.0, 22.0),
    (138.0, 22.0),
    (144.0, 28.0),
    (214.0, 28.0),
    (220.0, 25.0),
    (226.0, 25.0),
    (230.0, 28.0),
    (246.0, 28.0),
    (250.0, 34.0),
    (254.0, 34.0),
    (256.0, 9.0),
    (260.0, 9.0),
    (262.0, 39.0),
    (266.0, 39.0),
    (270.0, 28.0),
    (284.0, 28.0),
    (290.0, 22.0),
    (300.0, 22.0),
    (306.0, 28.0),
    (360.0, 28.0),
];

pub fn hero_ecg_cycle_secs(percent: Option<u8>) -> f32 {
    match percent {
        Some(p) if p < 26 => 3.1,
        Some(p) if p >= 92 => 5.2,
        _ => 4.2,
    }
}

pub fn hero_ecg_points_for(percent: Option<u8>) -> &'static [(f32, f32)] {
    match percent {
        Some(p) if p < 26 => FAST_HERO_ECG_POINTS,
        Some(p) if p >= 92 => TRICKLE_HERO_ECG_POINTS,
        _ => HERO_ECG_POINTS,
    }
}

fn sample_table_y(x_vb: f32, table: &[(f32, f32)], baseline: f32) -> f32 {
    let x = x_vb.rem_euclid(HERO_VB_W);
    for pair in table.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        if x <= x1 {
            let dx = (x1 - x0).max(0.0001);
            let t = ((x - x0) / dx).clamp(0.0, 1.0);
            return y0 + (y1 - y0) * t;
        }
    }
    baseline
}

pub fn sample_hero_ecg_y_for(x_vb: f32, percent: Option<u8>) -> f32 {
    sample_table_y(x_vb, hero_ecg_points_for(percent), HERO_BASELINE_Y)
}

/// Returns `(head_frac, head_excitation)` for the live-drawing Hero ECG oscilloscope beam
/// adapted to the device's current battery percentage bio-rhythm.
pub fn hero_ecg_sweep_head_for(
    percent: Option<u8>,
    anim_secs: f32,
    phase_offset_sec: f32,
) -> (f32, f32) {
    let cycle = hero_ecg_cycle_secs(percent);
    let head_frac = ((anim_secs + phase_offset_sec) / cycle).rem_euclid(1.0);
    let head_x = head_frac * HERO_VB_W;
    let exc = ((sample_hero_ecg_y_for(head_x, percent) - HERO_BASELINE_Y).abs() / HERO_MAX_DEV)
        .clamp(0.0, 1.0);
    (head_frac, exc)
}

/// Backwards-compatible default steady-state sweep query (`4.2s` cycle).
pub fn hero_ecg_sweep_head(anim_secs: f32, phase_offset_sec: f32) -> (f32, f32) {
    hero_ecg_sweep_head_for(Some(64), anim_secs, phase_offset_sec)
}

/// Closed-form zero-allocation column optical & VFD terrain state `(resonance, active_rows, peak_cap_row)`:
/// - `resonance` in `0.0..=1.0`: phosphor glow intensity under the stylus & fresh QRS spikes
/// - `active_rows` in `1.0..=7.0`: stepped pixel column height lifted by QRS heartbeat energy
/// - `peak_cap_row` in `1.0..=7.0`: Hi-Fi VFD peak-hold pixel cap floating & settling under micro-gravity
pub fn hero_ecg_column_state(
    col_frac: f32,
    fill_frac: f32,
    percent: Option<u8>,
    anim_secs: f32,
    phase_offset_sec: f32,
) -> (f32, f32, f32) {
    let col = col_frac.clamp(0.0, 1.0);
    let cycle = hero_ecg_cycle_secs(percent);
    let (head_frac, head_exc) = hero_ecg_sweep_head_for(percent, anim_secs, phase_offset_sec);

    // Seamless wrap-around age fraction behind the sweeping stylus (`0.0` at stylus -> `1.0`)
    let age_frac = (head_frac - col).rem_euclid(1.0);
    let dist_min = age_frac.min(1.0 - age_frac);

    // 1. Direct luminous halo under the sweeping drawing stylus
    let stylus = if dist_min < 0.08 {
        let k = 1.0 - dist_min / 0.08;
        k * k * (0.42 + 0.58 * head_exc)
    } else {
        0.0
    };

    // 2. Local QRS spike amplitude neighborhood (`±3.5` vb units)
    let col_x = col * HERO_VB_W;
    let dev = (sample_hero_ecg_y_for(col_x, percent) - HERO_BASELINE_Y)
        .abs()
        .max((sample_hero_ecg_y_for(col_x - 3.5, percent) - HERO_BASELINE_Y).abs() * 0.76)
        .max((sample_hero_ecg_y_for(col_x + 3.5, percent) - HERO_BASELINE_Y).abs() * 0.76);
    let spike = (dev / HERO_MAX_DEV).clamp(0.0, 1.0);

    let tail_frac = HERO_TAIL_VB / HERO_VB_W;
    let trail = if age_frac <= tail_frac {
        let freshness = (1.0 - age_frac / tail_frac).clamp(0.0, 1.0);
        spike.powf(1.12) * freshness.powf(1.30) * 0.98
    } else {
        0.0
    };
    let resonance = stylus.max(trail).clamp(0.0, 1.0);

    // 3. Closed-form VFD pixel wave lift & micro-gravity peak-hold cap
    let wet = col <= fill_frac.clamp(0.0, 1.0) + 0.035;
    let base_rows = if wet { 2.85 } else { 1.0 };
    let peak_lift = (0.55 + 3.95 * spike) * if wet { 1.0 } else { 0.36 };
    let dt_since_pass = age_frac * cycle;
    let lead_in = if age_frac > 0.95 {
        (age_frac - 0.95) / 0.05
    } else {
        0.0
    };
    let body_env = (-dt_since_pass * 3.4).exp().max(lead_in * 0.65);
    let active_rows = (base_rows + peak_lift * body_env).clamp(1.0, 7.0);

    let fall_t = (dt_since_pass - 0.11).max(0.0);
    let cap_raw = if age_frac <= 0.65 {
        base_rows + peak_lift - 0.5 * 5.6 * fall_t * fall_t
    } else {
        base_rows
    };
    let peak_cap_row = cap_raw.max(active_rows).clamp(1.0, 7.0);

    (resonance, active_rows, peak_cap_row)
}

pub fn hero_ecg_column_resonance(col_frac: f32, anim_secs: f32, phase_offset_sec: f32) -> f32 {
    hero_ecg_column_state(col_frac, 1.0, Some(64), anim_secs, phase_offset_sec).0
}

pub fn charging_ecg_backdrop(
    variant: EcgVariant,
    anim_secs: f32,
    phase_offset_sec: f32,
    theme: &GlassTheme,
) -> AnyElement {
    charging_ecg_backdrop_with_opacity(variant, anim_secs, phase_offset_sec, 1.0, true, theme)
}

pub fn charging_hero_ecg_backdrop(
    percent: Option<u8>,
    anim_secs: f32,
    opacity: f32,
    theme: &GlassTheme,
) -> AnyElement {
    charging_ecg_backdrop_internal(
        EcgVariant::Hero,
        percent,
        anim_secs,
        0.0,
        opacity,
        false,
        theme,
    )
}

pub fn charging_ecg_backdrop_with_opacity(
    variant: EcgVariant,
    anim_secs: f32,
    phase_offset_sec: f32,
    opacity: f32,
    include_grid: bool,
    theme: &GlassTheme,
) -> AnyElement {
    charging_ecg_backdrop_internal(
        variant,
        None,
        anim_secs,
        phase_offset_sec,
        opacity,
        include_grid,
        theme,
    )
}

fn charging_ecg_backdrop_internal(
    variant: EcgVariant,
    percent: Option<u8>,
    anim_secs: f32,
    phase_offset_sec: f32,
    opacity: f32,
    include_grid: bool,
    theme: &GlassTheme,
) -> AnyElement {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 0.005 {
        return div().absolute().inset_0().into_any_element();
    }

    let stroke_base = theme.ecg_stroke;
    let peak_base = theme.ecg_peak;
    let glow_base = theme.ecg_glow;
    let dot_col = theme.ecg_dot.opacity(op * 0.75);
    let ghost_col = stroke_base.opacity(0.24 * op);
    let dark_ink = theme.dark_ink;

    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let (pts, vb_h, baseline, cycle_sec, stroke_w) = match variant {
                EcgVariant::Hero => (
                    hero_ecg_points_for(percent),
                    112.0_f32,
                    HERO_BASELINE_Y,
                    hero_ecg_cycle_secs(percent),
                    1.85_f32,
                ),
                EcgVariant::Row => (ROW_ECG_POINTS, 48.0_f32, 28.0_f32, 3.8_f32, 1.35_f32),
            };
            let vb_w = HERO_VB_W;
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            if bw < 32.0 || bh < 20.0 {
                return;
            }

            let fill_frac = percent.map_or(1.0, |p| p.min(100) as f32 / 100.0);
            let pad_x = 12.0_f32;
            let track_w = (bw - pad_x * 2.0).max(16.0);
            let fill_x_px = if fill_frac >= 0.992 {
                ox + bw
            } else {
                ox + pad_x + track_w * fill_frac
            };

            let map_pt = |x: f32, y: f32| -> gpui::Point<Pixels> {
                let py = match variant {
                    // Keep Hero ECG comfortably below the upper title/readout header for razor-sharp typography!
                    EcgVariant::Hero => oy + 12.0 + (y / vb_h) * (bh - 16.0).max(12.0),
                    EcgVariant::Row => oy + (y / vb_h) * bh,
                };
                point(px(ox + (x / vb_w) * bw), px(py))
            };

            // Layer A: Subtle pixel grid on Row right half (Hero uses submerged Fusion substrate)
            if include_grid {
                let step = 12.0_f32;
                let start_gx = if variant == EcgVariant::Row {
                    (bw * 0.42).max(6.0)
                } else {
                    6.0
                };
                let mut gx = start_gx;
                while gx < bw - 4.0 {
                    let mut gy = 6.0;
                    while gy < bh - 4.0 {
                        window.paint_quad(quad(
                            Bounds {
                                origin: point(px(ox + gx), px(oy + gy)),
                                size: size(px(1.2), px(1.2)),
                            },
                            Corners::all(px(0.0)),
                            dot_col,
                            Edges::all(px(0.0)),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                        gy += step;
                    }
                    gx += step;
                }
            }

            // Layer B: Crisp pixel-dashed preview guide trace
            let mut ghost = PathBuilder::stroke(px(1.05)).dash_array(&[px(2.0), px(4.0)]);
            for (i, &(x, y)) in pts.iter().enumerate() {
                let p = map_pt(x, y);
                if i == 0 {
                    ghost.move_to(p);
                } else {
                    ghost.line_to(p);
                }
            }
            if let Ok(path) = ghost.build() {
                window.paint_path(path, ghost_col);
            }

            // Layer C: 36-segment exponential CRT phosphor decay with wrap-around & wet/dry phase shift!
            let head_frac = ((anim_secs + phase_offset_sec) / cycle_sec).rem_euclid(1.0);
            let head_x = head_frac * vb_w;

            for seg in 0..PHOSPHOR_SEGMENTS {
                let f0 = seg as f32 / PHOSPHOR_SEGMENTS as f32;
                let f1 = (seg + 1) as f32 / PHOSPHOR_SEGMENTS as f32;
                let v0 = head_x - HERO_TAIL_VB * (1.0 - f0);
                let v1 = head_x - HERO_TAIL_VB * (1.0 - f1);
                let w0 = v0.rem_euclid(vb_w);
                let w1 = v1.rem_euclid(vb_w);
                if w1 <= w0 {
                    continue;
                }

                let y0 = sample_table_y(w0, pts, baseline);
                let y1 = sample_table_y(w1, pts, baseline);
                let p0 = map_pt(w0, y0);
                let p1 = map_pt(w1, y1);
                let mid_px = (f32::from(p0.x) + f32::from(p1.x)) * 0.5;

                let inside_liquid = variant != EcgVariant::Hero || mid_px <= fill_x_px;
                let phase_gain = match variant {
                    EcgVariant::Hero => {
                        if inside_liquid {
                            1.0
                        } else {
                            0.36
                        }
                    }
                    EcgVariant::Row => ((mid_px - ox) / (bw * 0.56).max(1.0)).clamp(0.22, 1.0),
                };

                let decay = f1.powf(2.10);
                let seg_col = if f1 > 0.84 {
                    lerp_hsla_rgba(peak_base, gpui::white(), ((f1 - 0.84) * 4.6).min(0.82))
                } else {
                    lerp_hsla_rgba(stroke_base, peak_base, f1)
                };

                // Soft luminous sub-bloom beneath the hottest front third inside the liquid chamber
                if variant == EcgVariant::Hero && inside_liquid && f1 > 0.60 && !dark_ink {
                    let mut bloom = PathBuilder::stroke(px(4.8));
                    bloom.move_to(p0);
                    bloom.line_to(p1);
                    if let Ok(bp) = bloom.build() {
                        window.paint_path(bp, glow_base.opacity((f1 - 0.60) * 1.35 * op));
                    }
                }

                let seg_w = if inside_liquid {
                    stroke_w * (0.68 + 0.42 * f1)
                } else {
                    1.15
                };
                let mut pb = if inside_liquid {
                    PathBuilder::stroke(px(seg_w))
                } else {
                    PathBuilder::stroke(px(seg_w)).dash_array(&[px(2.2), px(2.6)])
                };
                pb.move_to(p0);
                pb.line_to(p1);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, seg_col.opacity((decay * phase_gain * op).min(1.0)));
                }
            }

            // Layer D: Blazing Stylus Tip + Rounded Pixel Spark Core
            let head_y = sample_table_y(head_x, pts, baseline);
            let hp = map_pt(head_x, head_y);
            let hpx = f32::from(hp.x);
            let hpy = f32::from(hp.y);
            let tip_gain = if variant != EcgVariant::Hero || hpx <= fill_x_px {
                1.0
            } else {
                0.50
            };

            window.paint_quad(quad(
                Bounds {
                    origin: point(px(hpx - 4.8), px(hpy - 4.8)),
                    size: size(px(9.6), px(9.6)),
                },
                Corners::all(px(4.8)),
                glow_base.opacity((op * tip_gain * 1.25).min(1.0)),
                Edges::all(px(0.0)),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));
            window.paint_quad(quad(
                Bounds {
                    origin: point(px(hpx - 1.7), px(hpy - 1.7)),
                    size: size(px(3.4), px(3.4)),
                },
                Corners::all(px(1.0)),
                lerp_hsla_rgba(peak_base, gpui::white(), 0.58).opacity(op * tip_gain),
                Edges::all(px(0.0)),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn hero_ecg_sweep_excites_columns_under_qrs_spike_and_floats_vfd_peak_cap() {
        let cycle = hero_ecg_cycle_secs(Some(64));
        let t_spike = (84.0 / HERO_VB_W) * cycle;
        let (head, exc) = hero_ecg_sweep_head_for(Some(64), t_spike, 0.0);
        assert!((head - 84.0 / 360.0).abs() < 0.01);
        assert!(exc > 0.85, "expected strong QRS excitation, got {exc}");

        let (under_res, under_rows, under_cap) =
            hero_ecg_column_state(84.0 / 360.0, 0.64, Some(64), t_spike, 0.0);
        assert!(
            under_res > 0.88 && under_rows > 6.0 && under_cap >= under_rows,
            "column under QRS stylus must surge upward: res={under_res}, rows={under_rows}, cap={under_cap}"
        );

        // 350ms after stylus passes the QRS spike, VFD peak-hold cap floats visibly above receding body!
        let (_, later_rows, later_cap) =
            hero_ecg_column_state(84.0 / 360.0, 0.64, Some(64), t_spike + 0.35, 0.0);
        assert!(
            later_cap > later_rows + 1.0,
            "VFD peak-hold cap ({later_cap}) must float above receding wave ({later_rows})"
        );

        // Bio-rhythm cycle adapts monotonically across Fast (<26%), Steady (26..92%), Trickle (>=92%)
        assert!(hero_ecg_cycle_secs(Some(15)) < hero_ecg_cycle_secs(Some(55)));
        assert!(hero_ecg_cycle_secs(Some(55)) < hero_ecg_cycle_secs(Some(96)));
    }

    proptest! {
        #[test]
        fn prop_bio_sync_ecg_state_always_bounded_and_wrap_continuous(
            pct in 0u8..=100,
            col in 0.0f32..=1.0,
            t in 0.0f32..120.0,
        ) {
            let (res, rows, cap) = hero_ecg_column_state(col, pct as f32 / 100.0, Some(pct), t, 0.0);
            prop_assert!((0.0..=1.0).contains(&res));
            prop_assert!((1.0..=7.0).contains(&rows));
            prop_assert!((1.0..=7.0).contains(&cap));
            prop_assert!(cap + 1e-5 >= rows);
        }
    }
}

//! Fusion Liquid-Glass Optical Battery Backdrop + Unified Sleek Row Luminous Micro-Dot Bar.
//! Painted directly in single D3D11 GPUI canvas passes with zero per-frame heap allocations:
//! - Hero Fusion Backdrop (`hero_fusion_backdrop`):
//!   1. Translucent refractive liquid chamber fill (`0 .. pct%`)
//!   2. Vertical Fresnel meniscus refraction prism edge + ECG stylus crossing shimmer
//!   3. Subtle submerged-illuminated micro-dot optical substrate
//!   4. Bottom 3-row aurora micro-dot field (48x3, fading upward into glass) with 2.2-col soft
//!      starlight frontier, low-battery redline zone, and real-time sweeping ECG peak resonance!
//!   5. Crisp 2.6px bottom optical light rail + horizontal starlight blade (zero slider thumb!)
//! - Row Unified Bar (`pixel_battery_bar`):
//!   Matching sleek 2.6px luminous capsule rail + 14 hovering aurora micro-dots.

use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, IntoElement, Styled, canvas,
    linear_color_stop, linear_gradient, point, px, quad, size,
};

use crate::ui::ecg::{
    HERO_VB_W, hero_ecg_column_state, hero_ecg_cycle_secs, hero_ecg_sweep_head_for,
    sample_hero_ecg_y_for,
};
use crate::ui::theme::{GlassTheme, lerp_hsla_rgba, rgb_u8};

#[derive(Debug, Clone, Copy)]
pub struct HeroFusionProps {
    pub percent: Option<u8>,
    pub low_threshold: u8,
    pub charge_mix: f32,
    pub sleeping: bool,
    pub anim_secs: f32,
}

const HERO_AURORA_COLS: usize = 48;
const HERO_MAX_WAVE_ROWS: usize = 7;
const ROW_VFD_COLS: usize = 18;
const ROW_VFD_ROWS: usize = 2;

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Soft feathered column intensity (`0.0..=1.0`) for the 2.2-col starlight aurora frontier.
pub fn aurora_column_fill(col: usize, cols: usize, fill_frac: f32) -> f32 {
    if cols == 0 || fill_frac <= 0.0 {
        return 0.0;
    }
    if fill_frac >= 1.0 {
        return 1.0;
    }
    let exact = fill_frac.clamp(0.0, 1.0) * cols as f32;
    let c = col as f32;
    if c + 1.0 <= exact {
        1.0
    } else if c < exact + 2.2 {
        (1.0 - (c - exact + 0.45) / 2.4).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Paints the full Hero card Fusion Liquid-Glass optical layer (`absolute().inset_0()`):
/// refractive liquid chamber + vertical Fresnel meniscus prism + submerged dot substrate +
/// bottom 3-row aurora micro-dot field with sweeping ECG resonance + floor optical light rail.
pub fn hero_fusion_backdrop(props: HeroFusionProps, theme: &GlassTheme) -> AnyElement {
    let pct_opt = props.percent.map(|p| p.min(100));
    let fill_frac = pct_opt.map_or(0.0, |p| p as f32 / 100.0);
    let cm = if props.sleeping || pct_opt.is_none() {
        0.0
    } else {
        props.charge_mix.clamp(0.0, 1.0)
    };
    let low_thresh = props.low_threshold.clamp(5, 50);
    let show_redline = pct_opt.is_some_and(|p| p <= low_thresh.saturating_add(8));
    let in_redline = pct_opt.is_some_and(|p| p <= low_thresh);

    let tier_col = match pct_opt {
        Some(p) if !props.sleeping => theme.tier_battery_color(p),
        _ => theme.ink_subtle,
    };
    let active_col = lerp_hsla_rgba(tier_col, theme.charge, cm);
    let rose_col = theme.ecg_peak;
    let accent_glow = lerp_hsla_rgba(active_col, rose_col, cm * 0.62);
    let redline_col = theme.crit;
    let t_light = theme.tone_blend.clamp(0.0, 1.0);
    let ink_blend = theme.ink_blend.clamp(0.0, 1.0);
    let dim_mul = if props.sleeping { 0.55 } else { 1.0 };

    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            if bw < 56.0 || bh < 36.0 {
                return;
            }

            let pad_x = 12.0_f32;
            let track_w = (bw - pad_x * 2.0).max(16.0);
            let rail_x = ox + pad_x;
            let full_fill = fill_frac >= 0.992;
            let rail_fill_w = (track_w * fill_frac).clamp(0.0, track_w);
            let fill_x = if full_fill {
                ox + bw
            } else {
                rail_x + rail_fill_w
            };
            let liquid_w = if fill_frac <= 0.0 {
                0.0
            } else if full_fill {
                bw
            } else {
                (fill_x - ox).clamp(0.0, bw)
            };

            // 1. Translucent refractive liquid volume strictly hugging the 11px rounded Hero inner corners!
            if liquid_w > 1.0 {
                let liq_top_a = lerp_f32(0.12, 0.11, t_light) * dim_mul;
                let liq_bot_a = lerp_f32(0.19, 0.17, t_light) * dim_mul;
                let right_r = if full_fill { px(11.0) } else { px(0.0) };
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(ox + 1.0), px(oy + 1.0)),
                        size: size(
                            px((liquid_w - if full_fill { 2.0 } else { 1.0 }).max(0.0)),
                            px((bh - 2.0).max(0.0)),
                        ),
                    },
                    Corners {
                        top_left: px(11.0),
                        bottom_left: px(11.0),
                        top_right: right_r,
                        bottom_right: right_r,
                    },
                    linear_gradient(
                        135.0,
                        linear_color_stop(active_col.opacity(liq_top_a), 0.0),
                        linear_color_stop(accent_glow.opacity(liq_bot_a), 1.0),
                    ),
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
            }

            // 2. Subtle submerged micro-dot optical substrate (confined below upper title/readout zone!)
            let sub_step = 13.0_f32;
            let aurora_zone_top = bh - 30.0;
            let mut sy = 64.0_f32.min(aurora_zone_top);
            while sy < aurora_zone_top {
                let mut sx = 12.0_f32;
                while sx < bw - 10.0 {
                    let px_x = ox + sx;
                    let inside = liquid_w > 1.0 && px_x <= fill_x;
                    let dot_color = if inside {
                        let edge_dist = (fill_x - px_x).abs();
                        let edge_boost = if !full_fill && edge_dist < 26.0 {
                            (1.0 - edge_dist / 26.0) * 0.11
                        } else {
                            0.0
                        };
                        let a = (lerp_f32(0.13, 0.12, t_light) + edge_boost) * dim_mul;
                        accent_glow.opacity(a)
                    } else {
                        lerp_hsla_rgba(
                            rgb_u8(255, 255, 255, 0.040),
                            rgb_u8(18, 26, 44, 0.045),
                            ink_blend,
                        )
                    };
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(px_x), px(oy + sy)),
                            size: size(px(1.3), px(1.3)),
                        },
                        Corners::all(px(0.0)),
                        dot_color,
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                    sx += sub_step;
                }
                sy += sub_step;
            }

            // 3. Vertical Fresnel Meniscus Refraction Prism Edge + Piercing Shockwave & 2px Pixel Sparks!
            let cycle_sec = hero_ecg_cycle_secs(pct_opt);
            let (head_frac, _) = if cm > 0.01 {
                hero_ecg_sweep_head_for(pct_opt, props.anim_secs, 0.0)
            } else {
                (0.0, 0.0)
            };
            let meniscus_frac = ((fill_x - ox) / bw.max(1.0)).clamp(0.0, 1.0);
            let dt_pierce = (head_frac - meniscus_frac).rem_euclid(1.0) * cycle_sec;
            let pierce_flash = if cm > 0.05 && fill_frac > 0.035 && !full_fill && dt_pierce < 0.48 {
                (-dt_pierce * 7.2).exp() * cm
            } else {
                0.0
            };

            if fill_frac > 0.015 && !full_fill {
                // Soft leftward refractive meniscus halo (flares wide when pierced by ECG stylus!)
                let halo_w = (18.0 + 16.0 * pierce_flash).min(liquid_w);
                if halo_w > 1.0 {
                    let halo_col = lerp_hsla_rgba(accent_glow, rose_col, 0.45 * pierce_flash);
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(fill_x - halo_w), px(oy + 1.0)),
                            size: size(px(halo_w), px((bh - 2.0).max(0.0))),
                        },
                        Corners::all(px(0.0)),
                        linear_gradient(
                            90.0,
                            linear_color_stop(gpui::transparent_black(), 0.0),
                            linear_color_stop(
                                halo_col.opacity(
                                    (lerp_f32(0.24, 0.19, t_light) + 0.34 * pierce_flash) * dim_mul,
                                ),
                                1.0,
                            ),
                        ),
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
                // Subtle rightward refractive spill
                let spill_w = (6.0 + 5.0 * pierce_flash).min((ox + bw - 1.0 - fill_x).max(0.0));
                if spill_w > 1.0 {
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(fill_x), px(oy + 1.0)),
                            size: size(px(spill_w), px((bh - 2.0).max(0.0))),
                        },
                        Corners::all(px(0.0)),
                        linear_gradient(
                            90.0,
                            linear_color_stop(
                                rgb_u8(
                                    255,
                                    255,
                                    255,
                                    (lerp_f32(0.14, 0.24, t_light) + 0.25 * pierce_flash) * dim_mul,
                                ),
                                0.0,
                            ),
                            linear_color_stop(gpui::transparent_black(), 1.0),
                        ),
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
                // Razor-crisp vertical Fresnel refraction line
                let prism_w = 1.3 + 1.5 * pierce_flash;
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(fill_x - prism_w * 0.5), px(oy + 1.0)),
                        size: size(px(prism_w), px((bh - 2.0).max(0.0))),
                    },
                    Corners::all(px(0.0)),
                    linear_gradient(
                        180.0,
                        linear_color_stop(
                            rgb_u8(
                                255,
                                255,
                                255,
                                (lerp_f32(0.56, 0.82, t_light) + 0.35 * pierce_flash).min(1.0)
                                    * dim_mul,
                            ),
                            0.0,
                        ),
                        linear_color_stop(
                            lerp_hsla_rgba(accent_glow, gpui::white(), 0.55 * pierce_flash)
                                .opacity(
                                    (lerp_f32(0.58, 0.50, t_light) + 0.38 * pierce_flash).min(1.0)
                                        * dim_mul,
                                ),
                            1.0,
                        ),
                    ),
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
                // Luminous foot highlight where meniscus meets the bottom light rail
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(fill_x - 0.75), px(oy + bh - 28.0)),
                        size: size(px(1.5), px(25.0)),
                    },
                    Corners::all(px(0.0)),
                    linear_gradient(
                        180.0,
                        linear_color_stop(gpui::transparent_black(), 0.0),
                        linear_color_stop(
                            rgb_u8(255, 255, 255, lerp_f32(0.76, 0.88, t_light) * dim_mul),
                            1.0,
                        ),
                    ),
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));

                // Closed-form parabolic 2px-grid-snapped pixel sparks bursting off meniscus on ECG pierce!
                if cm > 0.15 && fill_frac > 0.035 && dt_pierce < 0.50 {
                    let life = (1.0 - dt_pierce / 0.50).clamp(0.0, 1.0) * cm;
                    let pierce_y_vb = sample_hero_ecg_y_for(meniscus_frac * HERO_VB_W, pct_opt);
                    let pierce_y = oy + 12.0 + (pierce_y_vb / 112.0) * (bh - 16.0).max(12.0);
                    let cycle_seed = ((props.anim_secs / cycle_sec).floor() as i32).wrapping_mul(7);
                    const SPARK_SPECS: [(f32, f32, f32, bool); 7] = [
                        (38.0, -34.0, 2.2, true),
                        (56.0, -18.0, 2.6, false),
                        (29.0, 14.0, 2.0, true),
                        (68.0, -8.0, 2.2, true),
                        (44.0, 24.0, 2.4, false),
                        (22.0, -44.0, 2.0, false),
                        (52.0, 6.0, 2.2, true),
                    ];
                    for (idx, &(vx, vy, sz, is_rose)) in SPARK_SPECS.iter().enumerate() {
                        let jitter = (((cycle_seed + idx as i32 * 13) & 7) as f32 - 3.5) * 2.4;
                        let sx_raw = fill_x + vx * dt_pierce;
                        let sy_raw =
                            pierce_y + jitter + vy * dt_pierce + 0.5 * 92.0 * dt_pierce * dt_pierce;
                        // Snap to crisp 2px pixel-art coordinates!
                        let sx = (sx_raw * 0.5).round() * 2.0;
                        let sy = (sy_raw * 0.5).round() * 2.0;
                        if sx >= ox + 4.0
                            && sx <= ox + bw - 6.0
                            && sy >= oy + 8.0
                            && sy <= oy + bh - 8.0
                        {
                            let spark_col = if is_rose {
                                lerp_hsla_rgba(rose_col, gpui::white(), 0.25)
                            } else {
                                gpui::white()
                            };
                            window.paint_quad(quad(
                                Bounds {
                                    origin: point(px(sx), px(sy)),
                                    size: size(px(sz), px(sz)),
                                },
                                Corners::all(px(0.5)),
                                spark_col.opacity((life * 0.92).min(1.0)),
                                Edges::all(px(0.0)),
                                gpui::transparent_black(),
                                BorderStyle::Solid,
                            ));
                        }
                    }
                }
            }

            // 4. Bottom 48-Col Dynamic Pixel-Wave Terrain (up to 7 rows) + VFD Gravity Peak-Hold Caps!
            let cols = HERO_AURORA_COLS;
            let dot_sz = 2.4_f32.min((track_w / cols as f32) * 0.62);
            let gap_x = if cols > 1 {
                (track_w - dot_sz * cols as f32) / (cols - 1) as f32
            } else {
                0.0
            };
            let gap_y = 2.25_f32;
            let rail_h = 2.6_f32;
            let rail_y = oy + bh - rail_h - 3.0;
            let base_bottom = rail_y - 3.2;
            let static_decays = [1.0_f32, 0.54, 0.24];
            let dot_corners = Corners::all(px(0.7));
            let redline_cols = ((low_thresh as f32 / 100.0) * cols as f32).round() as usize;
            let exact_lit_col = (fill_frac * cols as f32).max(1.0);
            let max_rows = if cm > 0.01 { HERO_MAX_WAVE_ROWS } else { 3 };

            for c in 0..cols {
                let cx = rail_x + c as f32 * (dot_sz + gap_x);
                let col_frac = (c as f32 + 0.5) / cols as f32;
                let col_lit = aurora_column_fill(c, cols, fill_frac);
                let (res, active_rows, peak_cap_row) = if cm > 0.01 {
                    let (r_raw, rows_raw, cap_raw) =
                        hero_ecg_column_state(col_frac, fill_frac, pct_opt, props.anim_secs, 0.0);
                    (
                        r_raw * cm,
                        lerp_f32(3.0, rows_raw, cm),
                        lerp_f32(3.0, cap_raw, cm),
                    )
                } else {
                    (0.0, 3.0, 3.0)
                };

                for r in 0..max_rows {
                    let cy = base_bottom - (r as f32 + 1.0) * dot_sz - r as f32 * gap_y;
                    let cell = Bounds {
                        origin: point(px(cx), px(cy)),
                        size: size(px(dot_sz), px(dot_sz)),
                    };

                    let base_decay = static_decays.get(r).copied().unwrap_or(0.0);
                    let row_reach = if cm > 0.01 {
                        let dyn_reach = (active_rows - r as f32).clamp(0.0, 1.0);
                        if r < 3 {
                            lerp_f32(base_decay, dyn_reach, cm)
                        } else {
                            dyn_reach * cm
                        }
                    } else {
                        base_decay
                    };

                    if col_lit > 0.02 && row_reach > 0.03 {
                        let t_col = (c as f32 / exact_lit_col).clamp(0.0, 1.0);
                        let crest_bonus = if r >= 3 { 0.48 } else { 0.0 };
                        let rose_mix =
                            (cm * (t_col * 0.72 + res * 0.85 + crest_bonus)).clamp(0.0, 1.0);
                        let base_dot_col = lerp_hsla_rgba(active_col, rose_col, rose_mix);
                        let is_crest = r as f32 + 1.0 >= active_rows - 0.15;
                        let dot_col = if res > 0.35 && (r == 0 || is_crest) {
                            lerp_hsla_rgba(base_dot_col, gpui::white(), (res - 0.30) * 0.68)
                        } else {
                            base_dot_col
                        };
                        let op = (col_lit * row_reach * (0.60 + 0.40 * t_col)
                            + res * 0.50 * (1.0 - r as f32 * 0.11))
                            .clamp(0.0, 1.0)
                            * dim_mul;
                        if op > 0.015 {
                            window.paint_quad(quad(
                                cell,
                                dot_corners,
                                dot_col.opacity(op),
                                Edges::all(px(0.0)),
                                gpui::transparent_black(),
                                BorderStyle::Solid,
                            ));
                        }
                    } else if r < 3 {
                        let base_sock = lerp_f32(0.085, 0.115, ink_blend) * (1.0 - r as f32 * 0.22);
                        let sock_col = if res > 0.06 && r <= 1 {
                            rose_col.opacity(
                                (base_sock + res * 0.42 * (1.0 - r as f32 * 0.2)).min(0.80),
                            )
                        } else if show_redline && c < redline_cols && r == 0 {
                            redline_col.opacity(if in_redline { 0.34 } else { 0.20 })
                        } else {
                            lerp_hsla_rgba(
                                rgb_u8(255, 255, 255, base_sock),
                                rgb_u8(18, 26, 44, base_sock),
                                ink_blend,
                            )
                        };
                        window.paint_quad(quad(
                            cell,
                            dot_corners,
                            sock_col,
                            Edges::all(px(0.0)),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    }
                }

                // Floating Hi-Fi VFD Peak-Hold Pixel Cap gently drifting down under micro-gravity!
                if cm > 0.12 && col_lit > 0.05 && peak_cap_row > active_rows + 0.55 {
                    let cap_r = peak_cap_row.min(HERO_MAX_WAVE_ROWS as f32 - 0.15);
                    let cap_y =
                        base_bottom - (cap_r + 0.45) * dot_sz - (cap_r - 0.55).max(0.0) * gap_y;
                    let cap_col = lerp_hsla_rgba(rose_col, gpui::white(), 0.45);
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(cx), px(cap_y)),
                            size: size(px(dot_sz), px(dot_sz * 0.82)),
                        },
                        Corners::all(px(0.6)),
                        cap_col.opacity((0.86 * cm * dim_mul).min(1.0)),
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
            }

            // 5. Crisp 2.6px inset rounded optical light rail (zero corner poke-out!) + horizontal starlight blade!
            let rail_corners = Corners::all(px(rail_h * 0.5));
            let track_col = lerp_hsla_rgba(
                rgb_u8(255, 255, 255, 0.09),
                rgb_u8(18, 26, 44, 0.13),
                ink_blend,
            );
            window.paint_quad(quad(
                Bounds {
                    origin: point(px(rail_x), px(rail_y)),
                    size: size(px(track_w), px(rail_h)),
                },
                rail_corners,
                track_col,
                Edges::all(px(0.0)),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));

            if show_redline {
                let red_w = track_w * (low_thresh as f32 / 100.0);
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(rail_x), px(rail_y)),
                        size: size(px(red_w), px(rail_h)),
                    },
                    rail_corners,
                    redline_col.opacity(if in_redline { 0.42 } else { 0.20 }),
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
            }

            if rail_fill_w > 1.0 {
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(rail_x), px(rail_y)),
                        size: size(px(rail_fill_w), px(rail_h)),
                    },
                    rail_corners,
                    linear_gradient(
                        90.0,
                        linear_color_stop(active_col.opacity(0.60 * dim_mul), 0.0),
                        linear_color_stop(accent_glow.opacity(0.98 * dim_mul), 1.0),
                    ),
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));

                // Horizontal elongated starlight blade at rail_x + rail_fill_w (pure light, zero slider ball!)
                if !full_fill {
                    let tip_x = rail_x + rail_fill_w;
                    let blade_layers: [(f32, f32, f32, bool); 3] = [
                        (24.0, 5.4, 0.28, false),
                        (12.0, 3.6, 0.62, false),
                        (4.8, 2.6, 0.94, true),
                    ];
                    for (lw, lh, a, is_white) in blade_layers {
                        let lw = lw.min(track_w);
                        let max_lx = (rail_x + track_w - lw).max(rail_x);
                        let lx = (tip_x - lw * 0.5).clamp(rail_x, max_lx);
                        let ly = (rail_y + rail_h * 0.5 - lh * 0.5).min(oy + bh - lh - 1.0);
                        let c = if is_white {
                            rgb_u8(255, 255, 255, a * dim_mul)
                        } else {
                            accent_glow.opacity(a * dim_mul)
                        };
                        window.paint_quad(quad(
                            Bounds {
                                origin: point(px(lx), px(ly)),
                                size: size(px(lw), px(lh)),
                            },
                            Corners::all(px(lh * 0.5)),
                            c,
                            Edges::all(px(0.0)),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Renders the upgraded secondary-row `18x2` VFD micro-pixel matrix + sleek `2.6px` luminous light rail.
pub fn pixel_battery_bar(
    percent: Option<u8>,
    charging: bool,
    sleeping: bool,
    anim_secs: f32,
    phase_offset_sec: f32,
    theme: &GlassTheme,
) -> AnyElement {
    let clamped_pct = percent.unwrap_or_default().min(100);
    let fill_frac = if percent.is_some() {
        clamped_pct as f32 / 100.0
    } else {
        0.0
    };
    let live_charging = charging && !sleeping && percent.is_some();
    let bar_color = if sleeping || percent.is_none() {
        theme.ink_subtle
    } else if live_charging {
        theme.charge
    } else {
        theme.tier_battery_color(clamped_pct)
    };
    let rose_col = theme.ecg_peak;
    let ink_blend = theme.ink_blend.clamp(0.0, 1.0);
    let dim_mul = if sleeping { 0.52 } else { 1.0 };

    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            if bw < 16.0 || bh < 10.0 {
                return;
            }

            let cols = ROW_VFD_COLS;
            let dot_sz = 2.25_f32.min((bw / cols as f32) * 0.60);
            let pad = 1.0_f32;
            let inner_w = (bw - pad * 2.0).max(8.0);
            let gap = if cols > 1 {
                (inner_w - dot_sz * cols as f32) / (cols - 1) as f32
            } else {
                0.0
            };
            let rail_h = 2.6_f32;
            let rail_y = oy + bh - rail_h - 0.5;
            let base_bottom = rail_y - 1.8;
            let sweep_pos = ((anim_secs + phase_offset_sec) / 3.8).rem_euclid(1.0);

            // 1. 18x2 Dual-Row VFD Micro-Pixel Matrix
            for i in 0..cols {
                let dx = ox + pad + i as f32 * (dot_sz + gap);
                let col_frac = (i as f32 + 0.5) / cols as f32;
                let lit = aurora_column_fill(i, cols, fill_frac);
                let dist_min = {
                    let d = (col_frac - sweep_pos).rem_euclid(1.0);
                    d.min(1.0 - d)
                };
                let pulse = if live_charging && dist_min < 0.18 {
                    (1.0 - dist_min / 0.18).powi(2) * 0.62
                } else {
                    0.0
                };

                for r in 0..ROW_VFD_ROWS {
                    let dy = base_bottom - (r as f32 + 1.0) * dot_sz - r as f32 * 1.7;
                    let cell = Bounds {
                        origin: point(px(dx), px(dy)),
                        size: size(px(dot_sz), px(dot_sz)),
                    };

                    if lit > 0.04 {
                        let grad_a = 0.42 + 0.58 * (i as f32 / (cols - 1).max(1) as f32);
                        let row_fade = if r == 0 { 1.0 } else { 0.54 + 0.46 * pulse };
                        let c = if pulse > 0.10 {
                            lerp_hsla_rgba(bar_color, rose_col, (pulse * 1.25).min(0.88))
                        } else {
                            bar_color
                        };
                        window.paint_quad(quad(
                            cell,
                            Corners::all(px(0.6)),
                            c.opacity(
                                ((lit * grad_a * row_fade) + pulse * 0.52).min(1.0) * dim_mul,
                            ),
                            Edges::all(px(0.0)),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    } else {
                        let base_sock = if r == 0 { 0.095 } else { 0.072 };
                        let sock = if pulse > 0.15 && r == 0 {
                            rose_col.opacity((base_sock + pulse * 0.24).min(0.45))
                        } else {
                            lerp_hsla_rgba(
                                rgb_u8(255, 255, 255, base_sock),
                                rgb_u8(18, 26, 44, base_sock + 0.015),
                                ink_blend,
                            )
                        };
                        window.paint_quad(quad(
                            cell,
                            Corners::all(px(0.6)),
                            sock,
                            Edges::all(px(0.0)),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    }
                }
            }

            // 2. Sleek 2.6px luminous capsule rail
            let track = lerp_hsla_rgba(
                rgb_u8(255, 255, 255, 0.10),
                rgb_u8(18, 26, 44, 0.12),
                ink_blend,
            );
            window.paint_quad(quad(
                Bounds {
                    origin: point(px(ox + pad), px(rail_y)),
                    size: size(px(inner_w), px(rail_h)),
                },
                Corners::all(px(rail_h * 0.5)),
                track,
                Edges::all(px(0.0)),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));

            let fill_w = (inner_w * fill_frac).clamp(0.0, inner_w);
            if fill_w > 1.5 {
                let end_col = if live_charging {
                    lerp_hsla_rgba(bar_color, rose_col, 0.45)
                } else {
                    bar_color
                };
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(ox + pad), px(rail_y)),
                        size: size(px(fill_w), px(rail_h)),
                    },
                    Corners::all(px(rail_h * 0.5)),
                    linear_gradient(
                        90.0,
                        linear_color_stop(bar_color.opacity(0.54 * dim_mul), 0.0),
                        linear_color_stop(end_col.opacity(0.98 * dim_mul), 1.0),
                    ),
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
                if fill_frac < 0.98 {
                    let tx = (ox + pad + fill_w - 2.2).max(ox + pad);
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(tx), px(rail_y)),
                            size: size(px(3.2), px(rail_h)),
                        },
                        Corners::all(px(rail_h * 0.5)),
                        rgb_u8(255, 255, 255, 0.88 * dim_mul),
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
            }
        },
    )
    .w_full()
    .h(px(15.0))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn aurora_column_fill_feathers_frontier_monotonically() {
        assert_eq!(aurora_column_fill(0, 48, 0.0), 0.0);
        assert_eq!(aurora_column_fill(47, 48, 1.0), 1.0);
        assert_eq!(aurora_column_fill(23, 48, 0.5), 1.0);
        let f24 = aurora_column_fill(24, 48, 0.5);
        let f25 = aurora_column_fill(25, 48, 0.5);
        assert!(f24 > f25 && f25 > 0.0 && f24 < 1.0);
        assert_eq!(aurora_column_fill(27, 48, 0.5), 0.0);
    }

    proptest! {
        #[test]
        fn aurora_fill_is_bounded_and_monotone_across_columns(pct in 0u8..=100u8) {
            let f = pct as f32 / 100.0;
            let mut prev = 1.0_f32;
            for c in 0..HERO_AURORA_COLS {
                let v = aurora_column_fill(c, HERO_AURORA_COLS, f);
                prop_assert!((0.0..=1.0).contains(&v));
                prop_assert!(v <= prev + 1e-5);
                prev = v;
            }
        }
    }
}

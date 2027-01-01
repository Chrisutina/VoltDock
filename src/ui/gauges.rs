//! GPU-accelerated Radial Battery Gauges (26px / 38px / 56px), Charging Pulse Orbit Ring,
//! Plug-in Ripple, Discharge Sparkline, and WASAPI 4-Bar Audio Peak Visualizer.
//! Uses a cached unit-circle table (`P2-03`) to avoid redundant per-frame trig calculations.

use std::sync::OnceLock;

use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, Hsla, IntoElement, PathBuilder, Styled,
    canvas, point, px, quad, size,
};

use crate::model::HistoryPoint;
use crate::ui::theme::lerp_hsla_rgba;

const CIRCLE_LUT_STEPS: usize = 40;

fn unit_circle_lut() -> &'static [(f32, f32); CIRCLE_LUT_STEPS + 1] {
    static LUT: OnceLock<[(f32, f32); CIRCLE_LUT_STEPS + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut arr = [(0.0_f32, 0.0_f32); CIRCLE_LUT_STEPS + 1];
        for (i, slot) in arr.iter_mut().enumerate() {
            let a = -std::f32::consts::FRAC_PI_2
                + (i as f32 / CIRCLE_LUT_STEPS as f32) * std::f32::consts::TAU;
            *slot = (a.cos(), a.sin());
        }
        arr
    })
}

fn add_full_circle_lut(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32) {
    let lut = unit_circle_lut();
    for (i, &(c, s)) in lut.iter().enumerate() {
        let p = point(px(cx + r * c), px(cy + r * s));
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
}

fn add_top_arc_lut(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32, frac_01: f32) {
    let lut = unit_circle_lut();
    let f = frac_01.clamp(0.0, 1.0);
    let exact_idx = f * CIRCLE_LUT_STEPS as f32;
    let whole = (exact_idx.floor() as usize).min(CIRCLE_LUT_STEPS);
    for (i, &(c, s)) in lut.iter().take(whole + 1).enumerate() {
        let p = point(px(cx + r * c), px(cy + r * s));
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
    let rem = exact_idx - whole as f32;
    if whole < CIRCLE_LUT_STEPS && rem > 0.001 {
        let a = -std::f32::consts::FRAC_PI_2 + f * std::f32::consts::TAU;
        pb.line_to(point(px(cx + r * a.cos()), px(cy + r * a.sin())));
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RadialRingProps {
    pub size_px: f32,
    pub radius: f32,
    pub track_width: f32,
    pub stroke_width: f32,
    pub percent: f32,
    pub unavailable: bool,
    pub sleeping: bool,
    pub live_charging: bool,
    pub stroke_color: Hsla,
    pub track_color: Hsla,
    pub charge_bright: Hsla,
    pub ecg_accent: Hsla,
    pub good_color: Hsla,
    pub heartbeat_excitation: f32,
    pub anim_secs: f32,
    pub phase_offset: f32,
    pub burst_progress: Option<f32>,
    pub full_flash_progress: Option<f32>,
}

pub fn radial_ring(props: RadialRingProps) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;

            let mut track = PathBuilder::stroke(px(props.track_width));
            add_full_circle_lut(&mut track, cx, cy, props.radius);
            if let Ok(path) = track.build() {
                window.paint_path(path, props.track_color);
            }

            let frac = if !props.unavailable && props.percent > 0.0 {
                (props.percent.min(100.0) / 100.0).min(0.9995)
            } else {
                0.0
            };

            if frac > 0.0 {
                let mut arc = PathBuilder::stroke(px(props.stroke_width));
                add_top_arc_lut(&mut arc, cx, cy, props.radius, frac);
                if let Ok(path) = arc.build() {
                    let op = if props.sleeping { 0.5 } else { 1.0 };
                    window.paint_path(path, props.stroke_color.opacity(op));
                }
            }

            if props.live_charging {
                let exc = props.heartbeat_excitation.clamp(0.0, 1.0);
                let breath = 0.5 + 0.5 * ((props.anim_secs + props.phase_offset) * 2.1).sin();
                let sync_pulse = (exc * 0.85 + breath * 0.25).clamp(0.0, 1.0);

                // Heartbeat-synced outer luminous aura ring (replaces noisy spinning dashed ring!)
                let outer_r =
                    props.radius + (props.stroke_width * 0.78).max(1.9) + sync_pulse * 1.4;
                let aura_col =
                    lerp_hsla_rgba(props.stroke_color, props.ecg_accent, 0.32 + 0.56 * exc);
                let mut aura = PathBuilder::stroke(px((props.stroke_width * 0.34).max(1.1)));
                add_full_circle_lut(&mut aura, cx, cy, outer_r);
                if let Ok(path) = aura.build() {
                    window.paint_path(path, aura_col.opacity(0.20 + 0.52 * sync_pulse));
                }

                // Crisp pixel-jewel spark perched at the live arc endpoint
                if frac > 0.01 && frac < 0.995 {
                    let end_a = -std::f32::consts::FRAC_PI_2 + frac * std::f32::consts::TAU;
                    let tx = cx + props.radius * end_a.cos();
                    let ty = cy + props.radius * end_a.sin();
                    let spark_sz = (props.stroke_width * 0.92).clamp(2.4, 4.2);
                    let halo_sz = spark_sz * 2.2;
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(tx - halo_sz * 0.5), px(ty - halo_sz * 0.5)),
                            size: size(px(halo_sz), px(halo_sz)),
                        },
                        Corners::all(px(halo_sz * 0.5)),
                        aura_col.opacity(0.38 + 0.36 * sync_pulse),
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(tx - spark_sz * 0.5), px(ty - spark_sz * 0.5)),
                            size: size(px(spark_sz), px(spark_sz)),
                        },
                        Corners::all(px(spark_sz * 0.3)),
                        gpui::white().opacity(0.92),
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
            }

            if let Some(p) = props.burst_progress {
                let t = p.clamp(0.0, 1.0);
                let r1 = props.radius * (0.95 + 0.45 * t);
                let op1 = (1.0 - t) * 0.85;
                let mut rip = PathBuilder::stroke(px(2.0 * (1.0 - t * 0.5)));
                add_full_circle_lut(&mut rip, cx, cy, r1);
                if let Ok(path) = rip.build() {
                    window.paint_path(path, props.charge_bright.opacity(op1));
                }
            }

            if let Some(p) = props.full_flash_progress {
                let t = p.clamp(0.0, 1.0);
                let op = (1.0 - t) * 0.75;
                let mut fl = PathBuilder::stroke(px(2.2));
                add_full_circle_lut(&mut fl, cx, cy, props.radius + 1.5);
                if let Ok(path) = fl.build() {
                    window.paint_path(path, props.good_color.opacity(op));
                }
            }
        },
    )
    .w(px(props.size_px))
    .h(px(props.size_px))
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Discharge Sparkline curve + soft area fill + terminal endpoint dot.
pub fn sparkline(points: Vec<HistoryPoint>, stroke: Hsla, width: f32, height: f32) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            let pad_x = 2.5_f32;
            let pad_y = 3.0_f32;
            let plot_w = (bw - pad_x * 2.0).max(4.0);
            let plot_h = (bh - pad_y * 2.0).max(4.0);

            let coords: Vec<(f32, f32)> = if points.len() < 2 {
                let pct = points.first().map(|p| p.percent).unwrap_or(50) as f32;
                let y = oy + bh - (pct / 100.0) * (bh - 4.0) - 2.0;
                vec![(ox + pad_x, y), (ox + bw - pad_x, y)]
            } else {
                let min_p = points
                    .iter()
                    .map(|p| p.percent)
                    .min()
                    .unwrap_or(0)
                    .saturating_sub(6) as f32;
                let max_p =
                    (points.iter().map(|p| p.percent).max().unwrap_or(100) + 6).min(100) as f32;
                let span = (max_p - min_p).max(12.0);
                points
                    .iter()
                    .enumerate()
                    .map(|(i, pt)| {
                        let x = ox + pad_x + (i as f32 / (points.len() - 1) as f32) * plot_w;
                        let norm = ((pt.percent as f32 - min_p) / span).clamp(0.0, 1.0);
                        let y = oy + pad_y + (1.0 - norm) * plot_h;
                        (x, y)
                    })
                    .collect()
            };

            if coords.len() >= 2 {
                let bottom_y = oy + bh;
                let mut area = PathBuilder::fill();
                area.move_to(point(px(coords[0].0), px(bottom_y)));
                for &(x, y) in &coords {
                    area.line_to(point(px(x), px(y)));
                }
                if let Some(&(lx, _)) = coords.last() {
                    area.line_to(point(px(lx), px(bottom_y)));
                }
                area.line_to(point(px(coords[0].0), px(bottom_y)));
                if let Ok(path) = area.build() {
                    window.paint_path(path, stroke.opacity(0.18));
                }

                let mut line = PathBuilder::stroke(px(1.5));
                for (i, &(x, y)) in coords.iter().enumerate() {
                    let p = point(px(x), px(y));
                    if i == 0 {
                        line.move_to(p);
                    } else {
                        line.line_to(p);
                    }
                }
                if let Ok(path) = line.build() {
                    window.paint_path(path, stroke);
                }

                if let Some(&(ex, ey)) = coords.last() {
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(px(ex - 2.2), px(ey - 2.2)),
                            size: size(px(4.4), px(4.4)),
                        },
                        Corners::all(px(2.2)),
                        stroke,
                        Edges::all(px(0.0)),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
            }
        },
    )
    .w(px(width))
    .h(px(height))
    .flex_shrink_0()
    .into_any_element()
}

/// 4-Bar honest WASAPI audio peak visualizer used by `MediaPeakView` (P2-02).
pub fn audio_peak_bars_color(
    peak: f32,
    playing: bool,
    height_px: f32,
    bar_color: Hsla,
) -> AnyElement {
    let p = if playing { peak.clamp(0.0, 1.0) } else { 0.0 };
    let bars = [
        (p * 0.85).clamp(0.18, 1.0),
        (p * 1.15).clamp(0.24, 1.0),
        (p * 0.96).clamp(0.20, 1.0),
        (p * 0.70).clamp(0.16, 1.0),
    ];
    let col = bar_color.opacity(if playing { 0.92 } else { 0.28 });

    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let full_h = f32::from(bounds.size.height);
            let bar_w = 2.0_f32;
            let gap = 1.6_f32;
            for (i, &frac) in bars.iter().enumerate() {
                let bh = (full_h * frac).max(2.0);
                let x = ox + i as f32 * (bar_w + gap);
                let y = oy + full_h - bh;
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(x), px(y)),
                        size: size(px(bar_w), px(bh)),
                    },
                    Corners::all(px(1.0)),
                    col,
                    Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .w(px(13.0))
    .h(px(height_px))
    .flex_shrink_0()
    .into_any_element()
}

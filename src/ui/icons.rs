//! Crisp GPU vector icons drawn via GPUI `PathBuilder` (zero external icon fonts or SVG DOM).

use gpui::{
    AnyElement, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Styled, Window, canvas, point, px,
};

use crate::model::DeviceKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIcon {
    VoltLogo,
    Bolt,
    Refresh,
    Sliders,
    ChevronUp,
    ChevronDown,
    Play,
    Pause,
    Prev,
    Next,
    Edit,
    MusicNote,
    GripDots,
    Plug,
}

fn pt(bounds: Bounds<Pixels>, x: f32, y: f32, vb: f32) -> gpui::Point<Pixels> {
    let sx = f32::from(bounds.size.width) / vb;
    let sy = f32::from(bounds.size.height) / vb;
    point(
        px(f32::from(bounds.origin.x) + x * sx),
        px(f32::from(bounds.origin.y) + y * sy),
    )
}

fn add_circle_path(
    pb: &mut PathBuilder,
    cx: f32,
    cy: f32,
    r: f32,
    bounds: Bounds<Pixels>,
    vb: f32,
) {
    const SEGMENTS: usize = 20;
    for i in 0..=SEGMENTS {
        let a = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        let p = pt(bounds, cx + r * a.cos(), cy + r * a.sin(), vb);
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
}

fn add_rounded_rect_path(
    pb: &mut PathBuilder,
    [x, y, w, h]: [f32; 4],
    r: f32,
    bounds: Bounds<Pixels>,
    vb: f32,
) {
    let r = r.min(w * 0.5).min(h * 0.5);
    pb.move_to(pt(bounds, x + r, y, vb));
    pb.line_to(pt(bounds, x + w - r, y, vb));
    pb.curve_to(pt(bounds, x + w, y + r, vb), pt(bounds, x + w, y, vb));
    pb.line_to(pt(bounds, x + w, y + h - r, vb));
    pb.curve_to(
        pt(bounds, x + w - r, y + h, vb),
        pt(bounds, x + w, y + h, vb),
    );
    pb.line_to(pt(bounds, x + r, y + h, vb));
    pb.curve_to(pt(bounds, x, y + h - r, vb), pt(bounds, x, y + h, vb));
    pb.line_to(pt(bounds, x, y + r, vb));
    pb.curve_to(pt(bounds, x + r, y, vb), pt(bounds, x, y, vb));
}

pub fn paint_device_icon(
    kind: DeviceKind,
    bounds: Bounds<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let stroke_w = px((f32::from(bounds.size.width) / 16.0 * 1.45).clamp(1.1, 2.0));
    let mut pb = PathBuilder::stroke(stroke_w);
    let vb = 20.0;

    match kind {
        DeviceKind::Mouse => {
            add_rounded_rect_path(&mut pb, [5.2, 2.2, 9.6, 15.6], 4.6, bounds, vb);
            pb.move_to(pt(bounds, 10.0, 5.2, vb));
            pb.line_to(pt(bounds, 10.0, 8.6, vb));
        }
        DeviceKind::Keyboard => {
            add_rounded_rect_path(&mut pb, [2.0, 5.0, 16.0, 10.0], 2.2, bounds, vb);
            for (x1, x2, y) in [
                (4.6, 6.2, 8.2),
                (8.0, 9.6, 8.2),
                (11.4, 13.0, 8.2),
                (14.6, 15.6, 8.2),
                (5.2, 14.8, 12.0),
            ] {
                pb.move_to(pt(bounds, x1, y, vb));
                pb.line_to(pt(bounds, x2, y, vb));
            }
        }
        DeviceKind::Headphones => {
            // Arch
            const N: usize = 16;
            for i in 0..=N {
                let a = std::f32::consts::PI + (i as f32 / N as f32) * std::f32::consts::PI;
                let p = pt(bounds, 10.0 + 6.4 * a.cos(), 11.0 + 6.6 * a.sin(), vb);
                if i == 0 {
                    pb.move_to(p);
                } else {
                    pb.line_to(p);
                }
            }
            add_rounded_rect_path(&mut pb, [2.6, 10.5, 3.2, 6.0], 1.4, bounds, vb);
            add_rounded_rect_path(&mut pb, [14.2, 10.5, 3.2, 6.0], 1.4, bounds, vb);
        }
        DeviceKind::Earbuds => {
            add_circle_path(&mut pb, 6.2, 7.6, 2.8, bounds, vb);
            pb.move_to(pt(bounds, 7.5, 10.0, vb));
            pb.line_to(pt(bounds, 7.5, 16.2, vb));
            add_circle_path(&mut pb, 13.8, 7.6, 2.8, bounds, vb);
            pb.move_to(pt(bounds, 12.5, 10.0, vb));
            pb.line_to(pt(bounds, 12.5, 16.2, vb));
        }
        DeviceKind::Gamepad => {
            add_rounded_rect_path(&mut pb, [2.4, 5.8, 15.2, 8.8], 4.0, bounds, vb);
            // D-pad
            pb.move_to(pt(bounds, 5.4, 10.2, vb));
            pb.line_to(pt(bounds, 8.6, 10.2, vb));
            pb.move_to(pt(bounds, 7.0, 8.6, vb));
            pb.line_to(pt(bounds, 7.0, 11.8, vb));
            // AB dots
            add_circle_path(&mut pb, 13.0, 9.2, 0.85, bounds, vb);
            add_circle_path(&mut pb, 14.8, 11.2, 0.85, bounds, vb);
        }
        DeviceKind::Speaker => {
            add_rounded_rect_path(&mut pb, [4.8, 2.4, 10.4, 15.2], 2.4, bounds, vb);
            add_circle_path(&mut pb, 10.0, 6.4, 1.2, bounds, vb);
            add_circle_path(&mut pb, 10.0, 12.6, 2.8, bounds, vb);
        }
        DeviceKind::Stylus => {
            pb.move_to(pt(bounds, 14.8, 3.0, vb));
            pb.line_to(pt(bounds, 17.0, 5.2, vb));
            pb.line_to(pt(bounds, 7.0, 15.2, vb));
            pb.line_to(pt(bounds, 3.6, 16.4, vb));
            pb.line_to(pt(bounds, 4.8, 13.0, vb));
            pb.line_to(pt(bounds, 14.8, 3.0, vb));
        }
        DeviceKind::Phone => {
            add_rounded_rect_path(&mut pb, [5.4, 2.2, 9.2, 15.6], 2.0, bounds, vb);
            pb.move_to(pt(bounds, 8.6, 15.0, vb));
            pb.line_to(pt(bounds, 11.4, 15.0, vb));
        }
        DeviceKind::Laptop => {
            add_rounded_rect_path(&mut pb, [3.4, 4.2, 13.2, 9.2], 1.4, bounds, vb);
            pb.move_to(pt(bounds, 1.8, 15.4, vb));
            pb.line_to(pt(bounds, 18.2, 15.4, vb));
        }
        DeviceKind::Other => {
            // Wireless battery icon
            add_rounded_rect_path(&mut pb, [3.0, 5.8, 12.6, 8.4], 1.8, bounds, vb);
            pb.move_to(pt(bounds, 17.2, 8.4, vb));
            pb.line_to(pt(bounds, 17.2, 11.6, vb));
            pb.move_to(pt(bounds, 6.4, 10.0, vb));
            pb.line_to(pt(bounds, 12.2, 10.0, vb));
        }
    }

    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

pub fn device_icon(kind: DeviceKind, size_px: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            paint_device_icon(kind, bounds, color, window);
        },
    )
    .w(px(size_px))
    .h(px(size_px))
    .flex_shrink_0()
    .into_any_element()
}

pub fn ui_icon(icon: UiIcon, size_px: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let sw = px((size_px / 16.0 * 1.55).clamp(1.15, 2.0));
            match icon {
                UiIcon::VoltLogo => {
                    let mut pb = PathBuilder::stroke(px(1.8));
                    const N: usize = 20;
                    for i in 0..=N {
                        let a = 2.35 + (i as f32 / N as f32) * 4.72;
                        let p = pt(bounds, 10.0 + 7.0 * a.cos(), 10.0 + 7.0 * a.sin(), 20.0);
                        if i == 0 {
                            pb.move_to(p);
                        } else {
                            pb.line_to(p);
                        }
                    }
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                    let mut bolt = PathBuilder::fill();
                    bolt.move_to(pt(bounds, 10.7, 5.2, 20.0));
                    bolt.line_to(pt(bounds, 7.2, 10.6, 20.0));
                    bolt.line_to(pt(bounds, 9.7, 10.6, 20.0));
                    bolt.line_to(pt(bounds, 9.1, 14.8, 20.0));
                    bolt.line_to(pt(bounds, 12.8, 9.4, 20.0));
                    bolt.line_to(pt(bounds, 10.2, 9.4, 20.0));
                    bolt.line_to(pt(bounds, 10.7, 5.2, 20.0));
                    if let Ok(path) = bolt.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Bolt => {
                    let mut pb = PathBuilder::fill();
                    pb.move_to(pt(bounds, 5.8, 0.5, 12.0));
                    pb.line_to(pt(bounds, 1.2, 6.6, 12.0));
                    pb.line_to(pt(bounds, 4.4, 6.6, 12.0));
                    pb.line_to(pt(bounds, 3.8, 11.5, 12.0));
                    pb.line_to(pt(bounds, 8.8, 5.2, 12.0));
                    pb.line_to(pt(bounds, 5.5, 5.2, 12.0));
                    pb.line_to(pt(bounds, 5.8, 0.5, 12.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Refresh => {
                    let mut pb = PathBuilder::stroke(sw);
                    const N: usize = 18;
                    for i in 0..=N {
                        let a = -0.35 + (i as f32 / N as f32) * 5.25;
                        let p = pt(bounds, 8.0 + 5.2 * a.cos(), 8.0 + 5.2 * a.sin(), 16.0);
                        if i == 0 {
                            pb.move_to(p);
                        } else {
                            pb.line_to(p);
                        }
                    }
                    pb.move_to(pt(bounds, 13.2, 3.0, 16.0));
                    pb.line_to(pt(bounds, 13.2, 6.0, 16.0));
                    pb.line_to(pt(bounds, 10.2, 6.0, 16.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Sliders => {
                    let mut pb = PathBuilder::stroke(sw);
                    pb.move_to(pt(bounds, 3.5, 6.0, 20.0));
                    pb.line_to(pt(bounds, 16.5, 6.0, 20.0));
                    pb.move_to(pt(bounds, 3.5, 14.0, 20.0));
                    pb.line_to(pt(bounds, 16.5, 14.0, 20.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                    let mut knobs = PathBuilder::fill();
                    add_circle_path(&mut knobs, 8.0, 6.0, 2.2, bounds, 20.0);
                    add_circle_path(&mut knobs, 13.0, 14.0, 2.2, bounds, 20.0);
                    if let Ok(path) = knobs.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::ChevronUp => {
                    let mut pb = PathBuilder::stroke(sw);
                    pb.move_to(pt(bounds, 4.5, 9.75, 16.0));
                    pb.line_to(pt(bounds, 8.0, 6.25, 16.0));
                    pb.line_to(pt(bounds, 11.5, 9.75, 16.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::ChevronDown => {
                    let mut pb = PathBuilder::stroke(sw);
                    pb.move_to(pt(bounds, 4.5, 6.25, 16.0));
                    pb.line_to(pt(bounds, 8.0, 9.75, 16.0));
                    pb.line_to(pt(bounds, 11.5, 6.25, 16.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Play => {
                    let mut pb = PathBuilder::fill();
                    pb.move_to(pt(bounds, 3.2, 1.8, 12.0));
                    pb.line_to(pt(bounds, 10.2, 6.0, 12.0));
                    pb.line_to(pt(bounds, 3.2, 10.2, 12.0));
                    pb.line_to(pt(bounds, 3.2, 1.8, 12.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Pause => {
                    let mut pb = PathBuilder::fill();
                    add_rounded_rect_path(&mut pb, [2.2, 1.8, 2.6, 8.4], 0.8, bounds, 12.0);
                    add_rounded_rect_path(&mut pb, [7.2, 1.8, 2.6, 8.4], 0.8, bounds, 12.0);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Prev => {
                    let mut pb = PathBuilder::fill();
                    add_rounded_rect_path(&mut pb, [2.5, 3.0, 1.9, 10.0], 0.6, bounds, 16.0);
                    pb.move_to(pt(bounds, 13.0, 3.2, 16.0));
                    pb.line_to(pt(bounds, 5.5, 8.0, 16.0));
                    pb.line_to(pt(bounds, 13.0, 12.8, 16.0));
                    pb.line_to(pt(bounds, 13.0, 3.2, 16.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Next => {
                    let mut pb = PathBuilder::fill();
                    pb.move_to(pt(bounds, 3.0, 3.2, 16.0));
                    pb.line_to(pt(bounds, 10.5, 8.0, 16.0));
                    pb.line_to(pt(bounds, 3.0, 12.8, 16.0));
                    pb.line_to(pt(bounds, 3.0, 3.2, 16.0));
                    add_rounded_rect_path(&mut pb, [11.6, 3.0, 1.9, 10.0], 0.6, bounds, 16.0);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Edit => {
                    let mut pb = PathBuilder::stroke(sw);
                    pb.move_to(pt(bounds, 11.4, 2.6, 16.0));
                    pb.line_to(pt(bounds, 13.4, 4.6, 16.0));
                    pb.line_to(pt(bounds, 5.6, 12.4, 16.0));
                    pb.line_to(pt(bounds, 2.6, 13.4, 16.0));
                    pb.line_to(pt(bounds, 3.6, 10.4, 16.0));
                    pb.line_to(pt(bounds, 11.4, 2.6, 16.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::MusicNote => {
                    let mut pb = PathBuilder::stroke(sw);
                    pb.move_to(pt(bounds, 8.0, 14.5, 20.0));
                    pb.line_to(pt(bounds, 8.0, 5.5, 20.0));
                    pb.line_to(pt(bounds, 16.0, 4.0, 20.0));
                    pb.line_to(pt(bounds, 16.0, 13.0, 20.0));
                    add_circle_path(&mut pb, 6.0, 14.5, 2.0, bounds, 20.0);
                    add_circle_path(&mut pb, 14.0, 13.0, 2.0, bounds, 20.0);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::GripDots => {
                    let mut pb = PathBuilder::fill();
                    for y in [3.0, 6.0, 9.0] {
                        add_circle_path(&mut pb, 4.2, y, 0.9, bounds, 12.0);
                        add_circle_path(&mut pb, 7.8, y, 0.9, bounds, 12.0);
                    }
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
                UiIcon::Plug => {
                    let mut pb = PathBuilder::stroke(sw);
                    pb.move_to(pt(bounds, 6.0, 2.0, 16.0));
                    pb.line_to(pt(bounds, 6.0, 5.5, 16.0));
                    pb.move_to(pt(bounds, 10.0, 2.0, 16.0));
                    pb.line_to(pt(bounds, 10.0, 5.5, 16.0));
                    add_rounded_rect_path(&mut pb, [4.0, 5.5, 8.0, 5.5], 3.0, bounds, 16.0);
                    pb.move_to(pt(bounds, 8.0, 11.0, 16.0));
                    pb.line_to(pt(bounds, 8.0, 14.2, 16.0));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        },
    )
    .w(px(size_px))
    .h(px(size_px))
    .flex_shrink_0()
    .into_any_element()
}

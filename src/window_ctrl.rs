//! Native Windows floating overlay geometry, mixed-DPI physical-pixel clamping,
//! exact-center 5-edge magnetic snapping, Win32 subclass lifecycle (`WM_ENTERSIZEMOVE`,
//! `WM_EXITSIZEMOVE`, `WM_DPICHANGED`, `WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE`, `WM_NCHITTEST`),
//! and verified cross-process click-through (`WS_EX_TRANSPARENT | WS_EX_LAYERED`).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use tokio::sync::mpsc::UnboundedSender;

use crate::engine::EngineEvent;
use crate::model::{AxisAlign, CustomPosition, DockEdge, MonitorAnchor};

const DOCK_MARGIN_LOGICAL: f64 = 12.0;
const TOP_NOTCH_MARGIN_LOGICAL: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlacementSpec {
    Magnetic {
        edge: DockEdge,
        monitor: Option<MonitorAnchor>,
    },
    Custom(CustomPosition),
}

impl PlacementSpec {
    pub fn target_monitor_point(self) -> Option<(i32, i32)> {
        match self {
            Self::Magnetic { monitor, .. } => monitor.map(|m| (m.center_x, m.center_y)),
            Self::Custom(pos) => Some((pos.monitor_center_x, pos.monitor_center_y)),
        }
    }

    pub fn to_key(self) -> PlacementKey {
        match self {
            Self::Magnetic { edge, .. } => PlacementKey::Magnetic(edge),
            Self::Custom(pos) => PlacementKey::Custom {
                norm_x_micros: (pos.norm_x.clamp(0.0, 1.0) * 1_000_000.0).round() as u32,
                norm_y_micros: (pos.norm_y.clamp(0.0, 1.0) * 1_000_000.0).round() as u32,
                align_x: pos.align_x,
                align_y: pos.align_y,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementKey {
    Magnetic(DockEdge),
    Custom {
        norm_x_micros: u32,
        norm_y_micros: u32,
        align_x: AxisAlign,
        align_y: AxisAlign,
    },
}

/// P1-03: Full geometry cache key capturing monitor handle, DPI, work area, placement, and logical size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeometryKey {
    pub monitor: isize,
    pub dpi: u32,
    pub work_area: PhysicalRect,
    pub placement: PlacementKey,
    pub logical_w_tenths: u32,
    pub logical_h_tenths: u32,
}

impl GeometryKey {
    pub fn new(
        monitor: isize,
        dpi: u32,
        work_area: PhysicalRect,
        edge: DockEdge,
        logical_w: f64,
        logical_h: f64,
    ) -> Self {
        Self::for_placement(
            monitor,
            dpi,
            work_area,
            PlacementSpec::Magnetic {
                edge,
                monitor: None,
            },
            logical_w,
            logical_h,
        )
    }

    pub fn for_placement(
        monitor: isize,
        dpi: u32,
        work_area: PhysicalRect,
        placement: PlacementSpec,
        logical_w: f64,
        logical_h: f64,
    ) -> Self {
        Self {
            monitor,
            dpi,
            work_area,
            placement: placement.to_key(),
            logical_w_tenths: (logical_w.max(1.0) * 10.0).round() as u32,
            logical_h_tenths: (logical_h.max(1.0) * 10.0).round() as u32,
        }
    }
}

/// Computes the exact docked physical `(x, y, width, height)` clamped strictly inside `work`.
pub fn compute_dock_rect(
    edge: DockEdge,
    logical_w: f64,
    logical_h: f64,
    scale: f64,
    work: PhysicalRect,
) -> PhysicalRect {
    let safe_scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let max_w = work.width.max(1);
    let max_h = work.height.max(1);

    let desired_w = (logical_w.max(1.0) * safe_scale).round() as u32;
    let desired_h = (logical_h.max(1.0) * safe_scale).round() as u32;
    let w = desired_w.clamp(1, max_w);
    let h = desired_h.clamp(1, max_h);

    let margin = (DOCK_MARGIN_LOGICAL * safe_scale).round() as i32;
    let top_margin = (TOP_NOTCH_MARGIN_LOGICAL * safe_scale).round() as i32;

    let work_right = work.x.saturating_add(max_w as i32);
    let work_bottom = work.y.saturating_add(max_h as i32);
    let max_x = work_right.saturating_sub(w as i32).max(work.x);
    let max_y = work_bottom.saturating_sub(h as i32).max(work.y);

    let (raw_x, raw_y) = match edge {
        DockEdge::TopCenter => (
            work.x + ((max_w - w) / 2) as i32,
            work.y.saturating_add(top_margin),
        ),
        DockEdge::TopRight => (
            work_right.saturating_sub(w as i32).saturating_sub(margin),
            work.y.saturating_add(margin),
        ),
        DockEdge::BottomRight => (
            work_right.saturating_sub(w as i32).saturating_sub(margin),
            work_bottom.saturating_sub(h as i32).saturating_sub(margin),
        ),
        DockEdge::LeftRail => (
            work.x.saturating_add(margin),
            work.y + ((max_h - h) / 2) as i32,
        ),
        DockEdge::RightRail => (
            work_right.saturating_sub(w as i32).saturating_sub(margin),
            work.y + ((max_h - h) / 2) as i32,
        ),
    };

    PhysicalRect {
        x: raw_x.clamp(work.x, max_x),
        y: raw_y.clamp(work.y, max_y),
        width: w,
        height: h,
    }
}

pub fn work_area_anchor(work: PhysicalRect) -> MonitorAnchor {
    let ww = work.width.max(1);
    let wh = work.height.max(1);
    MonitorAnchor {
        center_x: work.x.saturating_add((ww / 2) as i32),
        center_y: work.y.saturating_add((wh / 2) as i32),
    }
}

/// Captures an arbitrary dropped window rectangle inside `work` using available-slack polarity
/// (`left_space / slack_x` and `top_space / slack_y`) so both compact pills and tall expanded decks
/// anchor to the natural edge/center with 0-pixel drop drift and exact expand/collapse round-trips.
pub fn capture_custom_position(
    win_rect: PhysicalRect,
    work: PhysicalRect,
) -> (CustomPosition, MonitorAnchor) {
    capture_custom_position_for_edge(win_rect, work, None)
}

/// Edge-aware custom position capture: guarantees `LeftRail` always anchors `AxisAlign::Start`
/// and `RightRail` always anchors `AxisAlign::End` while maintaining exact 0-pixel drop coordinates.
pub fn capture_custom_position_for_edge(
    win_rect: PhysicalRect,
    work: PhysicalRect,
    forced_edge: Option<DockEdge>,
) -> (CustomPosition, MonitorAnchor) {
    let ww = work.width.max(1);
    let wh = work.height.max(1);
    let w = win_rect.width.clamp(1, ww);
    let h = win_rect.height.clamp(1, wh);

    let work_right = work.x.saturating_add(ww as i32);
    let work_bottom = work.y.saturating_add(wh as i32);
    let max_x = work_right.saturating_sub(w as i32).max(work.x);
    let max_y = work_bottom.saturating_sub(h as i32).max(work.y);

    let cx_left = win_rect.x.clamp(work.x, max_x);
    let cy_top = win_rect.y.clamp(work.y, max_y);

    let left_space = (cx_left - work.x).max(0) as f64;
    let right_space = (work_right - (cx_left + w as i32)).max(0) as f64;
    let slack_x = left_space + right_space;
    let tx = if slack_x < 1.0 {
        0.5
    } else {
        left_space / slack_x
    };

    let (align_x, anchor_x) = match forced_edge {
        Some(DockEdge::LeftRail) => (AxisAlign::Start, (cx_left - work.x) as f64),
        Some(DockEdge::RightRail) => (AxisAlign::End, (cx_left - work.x + w as i32) as f64),
        _ if tx < 0.35 => (AxisAlign::Start, (cx_left - work.x) as f64),
        _ if tx > 0.65 => (AxisAlign::End, (cx_left - work.x + w as i32) as f64),
        _ => (
            AxisAlign::Center,
            (cx_left - work.x) as f64 + w as f64 * 0.5,
        ),
    };

    let top_space = (cy_top - work.y).max(0) as f64;
    let bottom_space = (work_bottom - (cy_top + h as i32)).max(0) as f64;
    let slack_y = top_space + bottom_space;
    let ty = if slack_y < 1.0 {
        0.0
    } else {
        top_space / slack_y
    };

    let (align_y, anchor_y) = if ty > 0.65 {
        (AxisAlign::End, (cy_top - work.y + h as i32) as f64)
    } else {
        (AxisAlign::Start, (cy_top - work.y) as f64)
    };

    let anchor = work_area_anchor(work);
    let pos = CustomPosition {
        monitor_center_x: anchor.center_x,
        monitor_center_y: anchor.center_y,
        norm_x: (anchor_x / ww as f64).clamp(0.0, 1.0),
        norm_y: (anchor_y / wh as f64).clamp(0.0, 1.0),
        align_x,
        align_y,
    };
    (pos, anchor)
}

/// Automatically classifies whether an arbitrary dropped HUD placement should take the
/// Horizontal Dynamic Island posture (`TopCenter` / `TopRight` / `BottomRight`) or
/// Vertical Side Rail posture (`LeftRail` / `RightRail`), with explicit 4-corner arbitration:
/// - Top/Bottom shelf (`<= 36px` logical from top/bottom work-area bezel) & 45-degree corner wedge
///   closer to top/bottom than side -> Horizontal Dynamic Island (aligns parallel to window titlebars
///   and taskbar/tray without blocking sidebars).
/// - Left/Right side bezel (`<= 48..72px` logical) outside top/bottom corner caps -> Vertical Rail.
/// - Desktop interior / floating center -> Horizontal Dynamic Island.
pub fn classify_drop_edge(
    win_rect: PhysicalRect,
    cursor: Option<(i32, i32)>,
    scale: f64,
    work: PhysicalRect,
    current_edge: DockEdge,
    is_expanded: bool,
) -> DockEdge {
    let safe_scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let ww = work.width.max(1);
    let wh = work.height.max(1);
    let w = win_rect.width.clamp(1, ww);
    let h = win_rect.height.clamp(1, wh);

    let work_right = work.x.saturating_add(ww as i32);
    let work_bottom = work.y.saturating_add(wh as i32);
    let cx_left = win_rect
        .x
        .clamp(work.x, work_right.saturating_sub(w as i32).max(work.x));
    let cy_top = win_rect
        .y
        .clamp(work.y, work_bottom.saturating_sub(h as i32).max(work.y));

    let was_vertical = crate::telemetry_ui::is_vertical_edge(current_edge);
    let (raw_cur_x, raw_cur_y) = cursor.unwrap_or_else(|| {
        if is_expanded {
            (
                cx_left + (w as i32 / 3),
                cy_top + (22.0 * safe_scale).round() as i32,
            )
        } else if was_vertical {
            (
                cx_left + (w as i32 / 2),
                cy_top + (16.0 * safe_scale).round() as i32,
            )
        } else {
            (
                cx_left + (18.0 * safe_scale).round() as i32,
                cy_top + (h as i32 / 2),
            )
        }
    });
    let cur_x = raw_cur_x.clamp(work.x, work_right);
    let cur_y = raw_cur_y.clamp(work.y, work_bottom);

    let gap_left = (cx_left - work.x).max(0) as f64 / safe_scale;
    let gap_right = (work_right - (cx_left + w as i32)).max(0) as f64 / safe_scale;
    let gap_top = (cy_top - work.y).max(0) as f64 / safe_scale;
    let gap_bottom = (work_bottom - (cy_top + h as i32)).max(0) as f64 / safe_scale;
    let slack_x = ww.saturating_sub(w) as f64 / safe_scale;
    let slack_y = wh.saturating_sub(h) as f64 / safe_scale;

    let cur_left = (cur_x - work.x).max(0) as f64 / safe_scale;
    let cur_right = (work_right - cur_x).max(0) as f64 / safe_scale;
    let cur_top = (cur_y - work.y).max(0) as f64 / safe_scale;
    let cur_bottom = (work_bottom - cur_y).max(0) as f64 / safe_scale;

    let side_snap_x = if was_vertical { 72.0 } else { 48.0 };
    let cursor_snap_x = if was_vertical { 84.0 } else { 64.0 };
    let near_left = slack_x >= 120.0
        && (gap_left <= side_snap_x || cur_left <= cursor_snap_x)
        && gap_left <= gap_right;
    let near_right = slack_x >= 120.0
        && (gap_right <= side_snap_x || cur_right <= cursor_snap_x)
        && gap_right < gap_left;

    if near_left || near_right {
        let side_gap = if near_left {
            gap_left.min(cur_left)
        } else {
            gap_right.min(cur_right)
        };
        let hyst = if was_vertical { 8.0 } else { -8.0 };

        let in_top_corner =
            gap_top <= 36.0 || cur_top <= 52.0 || (gap_top <= 88.0 && gap_top + hyst <= side_gap);

        let in_bottom_corner = if !is_expanded && was_vertical {
            cur_bottom <= 72.0
                || (slack_y >= 160.0 && gap_bottom <= 16.0 && cur_bottom <= 180.0)
                || (gap_bottom <= 72.0 && gap_bottom + 8.0 <= side_gap)
        } else if is_expanded {
            cur_bottom <= 72.0 || (slack_y >= 180.0 && gap_bottom <= 28.0)
        } else {
            gap_bottom <= 36.0
                || cur_bottom <= 52.0
                || (gap_bottom <= 88.0 && gap_bottom - 8.0 <= side_gap)
        };

        if !in_top_corner && !in_bottom_corner {
            return if near_left {
                DockEdge::LeftRail
            } else {
                DockEdge::RightRail
            };
        }
    }

    // Horizontal Dynamic Island family: choose directional variant for natural entrance motion
    let center_x = cx_left as f64 + w as f64 * 0.5;
    let center_y = cy_top as f64 + h as f64 * 0.5;
    let mid_y = work.y as f64 + wh as f64 * 0.5;
    let right_third_x = work.x as f64 + ww as f64 * (2.0 / 3.0);
    if center_y > mid_y {
        DockEdge::BottomRight
    } else if center_x >= right_third_x {
        DockEdge::TopRight
    } else {
        DockEdge::TopCenter
    }
}

/// Projects a dropped window rectangle onto its post-morph dimensions (`new_px_w × new_px_h`)
/// when transitioning between Horizontal Capsule and Vertical Rail so edge gaps and cursor grip
/// alignment stay seamless without jumpiness.
pub fn project_morphed_rect(
    dropped_rect: PhysicalRect,
    cursor: Option<(i32, i32)>,
    new_edge: DockEdge,
    new_px_w: u32,
    new_px_h: u32,
    scale: f64,
    work: PhysicalRect,
) -> PhysicalRect {
    let safe_scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let ww = work.width.max(1);
    let wh = work.height.max(1);
    let w = new_px_w.clamp(1, ww);
    let h = new_px_h.clamp(1, wh);

    let work_right = work.x.saturating_add(ww as i32);
    let work_bottom = work.y.saturating_add(wh as i32);
    let max_x = work_right.saturating_sub(w as i32).max(work.x);
    let max_y = work_bottom.saturating_sub(h as i32).max(work.y);

    let old_w = dropped_rect.width.clamp(1, ww);
    let old_h = dropped_rect.height.clamp(1, wh);
    let old_x = dropped_rect
        .x
        .clamp(work.x, work_right.saturating_sub(old_w as i32).max(work.x));
    let old_y = dropped_rect
        .y
        .clamp(work.y, work_bottom.saturating_sub(old_h as i32).max(work.y));

    if crate::telemetry_ui::is_vertical_edge(new_edge) {
        // Pill -> Vertical Rail
        let x = if new_edge == DockEdge::LeftRail {
            old_x.clamp(work.x, max_x)
        } else {
            let dropped_right = (dropped_rect.x.saturating_add(old_w as i32)).min(work_right);
            let right_edge = if let Some((cx, _)) = cursor {
                dropped_right.max(cx.saturating_add(w as i32 / 2).min(work_right))
            } else {
                dropped_right
            };
            right_edge.saturating_sub(w as i32).clamp(work.x, max_x)
        };
        let y = old_y.clamp(work.y, max_y);
        PhysicalRect {
            x,
            y,
            width: w,
            height: h,
        }
    } else {
        // Vertical Rail -> Horizontal Pill
        let gap_left = (old_x - work.x).max(0) as f64 / safe_scale;
        let gap_right = (work_right - (old_x + old_w as i32)).max(0) as f64 / safe_scale;
        let gap_bottom = (work_bottom - (old_y + old_h as i32)).max(0) as f64 / safe_scale;
        let cur_bottom = cursor.map(|(_, cy)| {
            (work_bottom - cy.clamp(work.y, work_bottom)).max(0) as f64 / safe_scale
        });

        let x = if gap_left <= 64.0 && gap_left <= gap_right {
            old_x.clamp(work.x, max_x)
        } else if gap_right <= 64.0 {
            let right_edge = (dropped_rect.x.saturating_add(old_w as i32)).min(work_right);
            right_edge.saturating_sub(w as i32).clamp(work.x, max_x)
        } else {
            let center_x = cursor.map(|(cx, _)| cx).unwrap_or(old_x + old_w as i32 / 2);
            (center_x - w as i32 / 2).clamp(work.x, max_x)
        };

        let on_bottom_shelf = cur_bottom.is_some_and(|cb| cb <= 76.0)
            || (gap_bottom <= 24.0 && cur_bottom.is_none_or(|cb| cb <= 180.0));
        let y = if on_bottom_shelf {
            let dropped_bottom = (dropped_rect.y.saturating_add(old_h as i32)).min(work_bottom);
            let bottom_edge = if let Some((_, cy)) = cursor {
                dropped_bottom.max(cy.saturating_add(h as i32 / 2).min(work_bottom))
            } else {
                dropped_bottom
            };
            bottom_edge.saturating_sub(h as i32).clamp(work.y, max_y)
        } else {
            old_y.clamp(work.y, max_y)
        };

        PhysicalRect {
            x,
            y,
            width: w,
            height: h,
        }
    }
}

/// Computes the exact physical rectangle for a persisted free custom position, strictly clamped
/// inside `work` so expanding near screen edges or switching resolutions never clips off-screen.
pub fn compute_custom_rect(
    pos: CustomPosition,
    logical_w: f64,
    logical_h: f64,
    scale: f64,
    work: PhysicalRect,
) -> PhysicalRect {
    let safe_scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let max_w = work.width.max(1);
    let max_h = work.height.max(1);

    let desired_w = (logical_w.max(1.0) * safe_scale).round() as u32;
    let desired_h = (logical_h.max(1.0) * safe_scale).round() as u32;
    let w = desired_w.clamp(1, max_w);
    let h = desired_h.clamp(1, max_h);

    let work_right = work.x.saturating_add(max_w as i32);
    let work_bottom = work.y.saturating_add(max_h as i32);
    let max_x = work_right.saturating_sub(w as i32).max(work.x);
    let max_y = work_bottom.saturating_sub(h as i32).max(work.y);

    let nx = if pos.norm_x.is_finite() {
        pos.norm_x.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let ny = if pos.norm_y.is_finite() {
        pos.norm_y.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let anchor_px_x = nx * max_w as f64;
    let rel_x = match pos.align_x {
        AxisAlign::Start => anchor_px_x,
        AxisAlign::Center => anchor_px_x - w as f64 * 0.5,
        AxisAlign::End => anchor_px_x - w as f64,
    };
    let anchor_px_y = ny * max_h as f64;
    let rel_y = match pos.align_y {
        AxisAlign::Start => anchor_px_y,
        AxisAlign::Center => anchor_px_y - h as f64 * 0.5,
        AxisAlign::End => anchor_px_y - h as f64,
    };

    let raw_x = work.x.saturating_add(rel_x.round() as i32);
    let raw_y = work.y.saturating_add(rel_y.round() as i32);

    PhysicalRect {
        x: raw_x.clamp(work.x, max_x),
        y: raw_y.clamp(work.y, max_y),
        width: w,
        height: h,
    }
}

pub fn compute_placement_rect(
    placement: PlacementSpec,
    logical_w: f64,
    logical_h: f64,
    scale: f64,
    work: PhysicalRect,
) -> PhysicalRect {
    match placement {
        PlacementSpec::Magnetic { edge, .. } => {
            compute_dock_rect(edge, logical_w, logical_h, scale, work)
        }
        PlacementSpec::Custom(pos) => compute_custom_rect(pos, logical_w, logical_h, scale, work),
    }
}

/// Picks the nearest of the 5 magnetic edges by comparing the window's current center
/// against each edge's TRUE computed target center for the window's actual size.
pub fn pick_nearest_edge(
    win_x: i32,
    win_y: i32,
    win_w: u32,
    win_h: u32,
    scale: f64,
    work: PhysicalRect,
) -> DockEdge {
    let cx = win_x as f64 + win_w as f64 * 0.5;
    let cy = win_y as f64 + win_h as f64 * 0.5;
    let logical_w = (win_w as f64 / scale.max(0.25)).max(1.0);
    let logical_h = (win_h as f64 / scale.max(0.25)).max(1.0);

    let edges = [
        DockEdge::TopCenter,
        DockEdge::TopRight,
        DockEdge::BottomRight,
        DockEdge::LeftRail,
        DockEdge::RightRail,
    ];

    edges
        .into_iter()
        .min_by(|&a, &b| {
            let ra = compute_dock_rect(a, logical_w, logical_h, scale, work);
            let rb = compute_dock_rect(b, logical_w, logical_h, scale, work);
            let da = (cx - (ra.x as f64 + ra.width as f64 * 0.5))
                .hypot(cy - (ra.y as f64 + ra.height as f64 * 0.5));
            let db = (cx - (rb.x as f64 + rb.width as f64 * 0.5))
                .hypot(cy - (rb.y as f64 + rb.height as f64 * 0.5));
            da.total_cmp(&db)
        })
        .unwrap_or(DockEdge::TopCenter)
}

// ============================================================================
// P1-01 / P1-02 / P1-03 / P2-08: Win32 Subclass Hook on HUD HWND
// ============================================================================

static SUBCLASS_GHOST: AtomicBool = AtomicBool::new(false);
static SUBCLASS_HWND: AtomicIsize = AtomicIsize::new(0);
/// Cached Windows client-area animation flag (`-1` = unqueried, `0` = reduced motion, `1` = animations on).
static OS_ANIM_CACHE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);

pub fn refresh_os_animations_cache() {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SystemParametersInfoW(
                ui_action: u32,
                ui_param: u32,
                pv_param: *mut core::ffi::c_void,
                f_win_ini: u32,
            ) -> i32;
        }
        const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
        let mut enabled: i32 = 1;
        let ok = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
        };
        let val = if ok != 0 && enabled == 0 { 0 } else { 1 };
        OS_ANIM_CACHE.store(val, Ordering::Release);
    }
    #[cfg(not(windows))]
    {
        OS_ANIM_CACHE.store(1, Ordering::Release);
    }
}

/// Returns `true` when Windows "Animation effects" (`SPI_GETCLIENTAREAANIMATION`) are enabled.
pub fn os_animations_enabled() -> bool {
    let cur = OS_ANIM_CACHE.load(Ordering::Acquire);
    if cur >= 0 {
        return cur != 0;
    }
    refresh_os_animations_cache();
    OS_ANIM_CACHE.load(Ordering::Acquire) != 0
}

#[cfg(windows)]
mod subclass_win {
    use super::*;
    use std::ffi::c_void;
    use std::sync::Mutex;

    const SUBCLASS_ID: usize = 0x5644_3001; // "VD01"
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const WM_ENTERSIZEMOVE: u32 = 0x0231;
    const WM_EXITSIZEMOVE: u32 = 0x0232;
    const WM_DPICHANGED: u32 = 0x02E0;
    const WM_NCDESTROY: u32 = 0x0082;
    const SPI_SETWORKAREA: usize = 0x002F;
    const HTTRANSPARENT: isize = -1;
    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
    const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
    const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
    const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
    const EVENT_OBJECT_CLOAKED: u32 = 0x8017;
    const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;
    const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
    const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
    const OBJID_WINDOW: i32 = 0;

    type SubclassProc = unsafe extern "system" fn(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
        uid_subclass: usize,
        dw_ref_data: usize,
    ) -> isize;

    type WinEventProc = unsafe extern "system" fn(
        h_win_event_hook: isize,
        event: u32,
        hwnd: isize,
        id_object: i32,
        id_child: i32,
        id_event_thread: u32,
        dwms_event_time: u32,
    );

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWinEventHook(
            event_min: u32,
            event_max: u32,
            hmod_win_event_proc: isize,
            pfn_win_event_proc: WinEventProc,
            id_process: u32,
            id_thread: u32,
            dw_flags: u32,
        ) -> isize;
        fn UnhookWinEvent(h_win_event_hook: isize) -> i32;
        fn RegisterWindowMessageW(lp_string: *const u16) -> u32;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn SetPropW(hwnd: isize, lp_string: *const u16, h_data: isize) -> i32;
        fn GetPropW(hwnd: isize, lp_string: *const u16) -> isize;
        fn RemovePropW(hwnd: isize, lp_string: *const u16) -> isize;
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        fn GetForegroundWindow() -> isize;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn BringWindowToTop(hwnd: isize) -> i32;
        fn SetActiveWindow(hwnd: isize) -> isize;
        fn GetFocus() -> isize;
        fn SetFocus(hwnd: isize) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(
            hwnd: isize,
            pfn_subclass: SubclassProc,
            uid_subclass: usize,
            dw_ref_data: usize,
        ) -> i32;
        fn RemoveWindowSubclass(
            hwnd: isize,
            pfn_subclass: SubclassProc,
            uid_subclass: usize,
        ) -> i32;
        fn DefSubclassProc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    static TX_SLOT: Mutex<Option<UnboundedSender<EngineEvent>>> = Mutex::new(None);
    static WIN_EVENT_HOOKS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    static HOOK_THREAD_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static REVEAL_MSG_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static LAST_CONTEXT_EMIT_MS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    /// Outer transparent shadow margin in logical pixels (P2-08: air margin passes clicks through!).
    static PAD_LOGICAL_TENTHS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(60);

    pub fn reveal_message_id() -> u32 {
        let cached = REVEAL_MSG_ID.load(Ordering::Acquire);
        if cached != 0 {
            return cached;
        }
        let wide: Vec<u16> = "VoltDock.RevealExistingInstance"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let id = unsafe { RegisterWindowMessageW(wide.as_ptr()) };
        if id != 0 {
            REVEAL_MSG_ID.store(id, Ordering::Release);
        }
        id
    }

    /// UTF-16 null-terminated property tag `"VoltDock.HudHwnd\0"` marking the live HUD HWND.
    const HUD_HWND_PROP: &[u16] = &[
        b'V' as u16,
        b'o' as u16,
        b'l' as u16,
        b't' as u16,
        b'D' as u16,
        b'o' as u16,
        b'c' as u16,
        b'k' as u16,
        b'.' as u16,
        b'H' as u16,
        b'u' as u16,
        b'd' as u16,
        b'H' as u16,
        b'w' as u16,
        b'n' as u16,
        b'd' as u16,
        0,
    ];

    unsafe extern "system" fn find_hud_enum_proc(hwnd: isize, lparam: isize) -> i32 {
        if hwnd != 0 && unsafe { GetPropW(hwnd, HUD_HWND_PROP.as_ptr()) } != 0 {
            unsafe {
                *(lparam as *mut isize) = hwnd;
            }
            return 0; // stop enumeration
        }
        1
    }

    pub fn find_existing_hud_hwnd() -> isize {
        let mut found: isize = 0;
        unsafe {
            let _ = EnumWindows(find_hud_enum_proc, (&raw mut found) as isize);
        }
        found
    }

    pub fn broadcast_reveal_existing() {
        const HWND_BROADCAST: isize = 0xFFFF;
        let msg = reveal_message_id();
        if msg == 0 {
            return;
        }
        unsafe {
            let target = find_existing_hud_hwnd();
            if target != 0 {
                let mut pid: u32 = 0;
                let _ = GetWindowThreadProcessId(target, &raw mut pid);
                if pid != 0 {
                    let _ = AllowSetForegroundWindow(pid);
                }
                let _ = PostMessageW(target, msg, 0, 0);
                // Keep the newly-launched process alive briefly (~10-150ms) so Windows retains
                // its foreground handoff grant until the existing HUD finishes unhiding & focusing.
                for _ in 0..15 {
                    if GetForegroundWindow() == target {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            } else {
                let _ = PostMessageW(HWND_BROADCAST, msg, 0, 0);
            }
        }
    }

    pub fn is_hwnd_focused(hwnd: isize) -> bool {
        if hwnd == 0 {
            return false;
        }
        unsafe { GetForegroundWindow() == hwnd && GetFocus() == hwnd }
    }

    pub fn has_thread_focus(hwnd: isize) -> bool {
        hwnd != 0 && unsafe { GetFocus() == hwnd }
    }

    /// Only explicit wake requests should ask Windows for foreground access.
    /// Keep focus local to the HUD thread if Windows declines; never attach to
    /// another input queue, synthesize keys, or grant unrelated apps access.
    pub fn activate_hwnd(hwnd: isize) -> bool {
        if hwnd == 0 || SUBCLASS_GHOST.load(Ordering::Acquire) {
            return false;
        }
        unsafe {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetActiveWindow(hwnd);
            let _ = SetFocus(hwnd);
            is_hwnd_focused(hwnd)
        }
    }

    unsafe extern "system" fn win_event_proc(
        _hook: isize,
        _event: u32,
        hwnd: isize,
        id_object: i32,
        id_child: i32,
        _id_event_thread: u32,
        _dwms_event_time: u32,
    ) {
        if id_object != OBJID_WINDOW || id_child != 0 {
            return;
        }
        let own = SUBCLASS_HWND.load(Ordering::Acquire);
        if own != 0 && hwnd == own {
            return;
        }
        let now = crate::model::now_ms();
        let prev = LAST_CONTEXT_EMIT_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) >= 45
            && LAST_CONTEXT_EMIT_MS
                .compare_exchange(prev, now, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            emit(EngineEvent::DesktopContextChanged);
        }
    }

    fn unhook_win_events() {
        let hooks: Vec<isize> = WIN_EVENT_HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for h in hooks {
            if h != 0 {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
            }
        }
    }

    fn install_win_events() {
        unhook_win_events();
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let specs = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        let mut guard = WIN_EVENT_HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        for (min_ev, max_ev) in specs {
            let h = unsafe { SetWinEventHook(min_ev, max_ev, 0, win_event_proc, 0, 0, flags) };
            if h != 0 {
                guard.push(h);
            }
        }
    }

    pub fn set_transparent_margin_logical(margin_px: f32) {
        PAD_LOGICAL_TENTHS.store(
            (margin_px.max(0.0) * 10.0).round() as u32,
            Ordering::Relaxed,
        );
    }

    fn emit(ev: EngineEvent) {
        if let Ok(guard) = TX_SLOT.lock()
            && let Some(ref tx) = *guard
        {
            let _ = tx.send(ev);
        }
    }

    unsafe extern "system" fn hud_subclass_proc(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
        uid_subclass: usize,
        _dw_ref_data: usize,
    ) -> isize {
        match msg {
            WM_ENTERSIZEMOVE => {
                // The UI may not drain either event until after the modal move loop.
                emit(EngineEvent::DragStarted(super::get_window_rect(hwnd)));
            }
            WM_EXITSIZEMOVE => {
                emit(EngineEvent::DragFinished {
                    rect: super::get_window_rect(hwnd),
                    cursor: super::get_cursor_pos(),
                });
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                emit(EngineEvent::DisplayChanged);
            }
            WM_SETTINGCHANGE => {
                super::refresh_os_animations_cache();
                if wparam == SPI_SETWORKAREA {
                    emit(EngineEvent::DisplayChanged);
                }
            }
            WM_NCHITTEST => {
                if SUBCLASS_GHOST.load(Ordering::Acquire) {
                    return HTTRANSPARENT;
                }
                // P2-08: Let the outer transparent shadow padding ring pass through to underlying windows
                let pad_logical = PAD_LOGICAL_TENTHS.load(Ordering::Relaxed) as f64 / 10.0;
                if pad_logical > 0.5
                    && let Some(rect) = super::get_window_rect(hwnd)
                {
                    let (_, dpi, _) = super::query_monitor_context(hwnd);
                    let pad = ((pad_logical * (dpi as f64 / 96.0)).floor() as i32).max(1);
                    let sx = (lparam as i32 & 0xFFFF) as i16 as i32;
                    let sy = ((lparam as i32 >> 16) & 0xFFFF) as i16 as i32;
                    if sx < rect.x + pad
                        || sx >= rect.x + rect.width as i32 - pad
                        || sy < rect.y + pad
                        || sy >= rect.y + rect.height as i32 - pad
                    {
                        return HTTRANSPARENT;
                    }
                }
            }
            WM_NCDESTROY => {
                unhook_win_events();
                let _ = unsafe { RemovePropW(hwnd, HUD_HWND_PROP.as_ptr()) };
                let _ = unsafe { RemoveWindowSubclass(hwnd, hud_subclass_proc, uid_subclass) };
                SUBCLASS_HWND.store(0, Ordering::Release);
                HOOK_THREAD_ID.store(0, Ordering::Release);
            }
            other => {
                let reveal_id = REVEAL_MSG_ID.load(Ordering::Relaxed);
                if reveal_id != 0 && other == reveal_id {
                    emit(EngineEvent::RevealRequested);
                    return 0;
                }
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    pub fn install(hwnd: isize, tx: UnboundedSender<EngineEvent>) {
        if hwnd == 0 {
            return;
        }
        let _ = reveal_message_id();
        HOOK_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        *TX_SLOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let prev = SUBCLASS_HWND.swap(hwnd, Ordering::AcqRel);
        if prev != 0 && prev != hwnd {
            unsafe {
                let _ = RemovePropW(prev, HUD_HWND_PROP.as_ptr());
                let _ = RemoveWindowSubclass(prev, hud_subclass_proc, SUBCLASS_ID);
            }
        }
        unsafe {
            let _ = SetPropW(hwnd, HUD_HWND_PROP.as_ptr(), 1);
            let _ = SetWindowSubclass(hwnd, hud_subclass_proc, SUBCLASS_ID, 0);
        }
        install_win_events();
        let _ = std::ptr::null::<c_void>();
    }

    pub fn remove(hwnd: isize) {
        // Win32 thread-affinity contract: UnhookWinEvent & RemoveWindowSubclass MUST run on the
        // owning UI thread that installed them (WM_NCDESTROY also guarantees UI-thread cleanup).
        let on_owner_thread = {
            let owner = HOOK_THREAD_ID.load(Ordering::Acquire);
            owner != 0 && unsafe { GetCurrentThreadId() } == owner
        };
        if on_owner_thread {
            unhook_win_events();
            if hwnd != 0 {
                unsafe {
                    let _ = RemovePropW(hwnd, HUD_HWND_PROP.as_ptr());
                    let _ = RemoveWindowSubclass(hwnd, hud_subclass_proc, SUBCLASS_ID);
                }
            }
            HOOK_THREAD_ID.store(0, Ordering::Release);
        }
        SUBCLASS_HWND.store(0, Ordering::Release);
        *TX_SLOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

pub fn install_window_subclass(hwnd: isize, tx: UnboundedSender<EngineEvent>) {
    #[cfg(windows)]
    subclass_win::install(hwnd, tx);
    #[cfg(not(windows))]
    let _ = (hwnd, tx);
}

pub fn remove_window_subclass(hwnd: isize) {
    #[cfg(windows)]
    subclass_win::remove(hwnd);
    #[cfg(not(windows))]
    let _ = hwnd;
}

/// Signals an already-running VoltDock instance to unhide, expand, and claim keyboard focus
/// when the user launches `VoltDock.exe` a second time.
pub fn notify_existing_instance_to_reveal() {
    #[cfg(windows)]
    subclass_win::broadcast_reveal_existing();
}

pub fn find_existing_hud_hwnd() -> isize {
    #[cfg(windows)]
    {
        subclass_win::find_existing_hud_hwnd()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

pub fn is_window_focused(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        subclass_win::is_hwnd_focused(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

pub fn has_thread_keyboard_focus(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        subclass_win::has_thread_focus(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

/// Activates VoltDock's HWND as the foreground keyboard-focused window on the UI thread
/// without pressing `Alt` (`VK_MENU`) or clobbering custom window placement.
pub fn activate_overlay_window(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        subclass_win::activate_hwnd(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        true
    }
}

pub fn set_transparent_margin_logical(margin_px: f32) {
    #[cfg(windows)]
    subclass_win::set_transparent_margin_logical(margin_px);
    #[cfg(not(windows))]
    let _ = margin_px;
}

/// Applies true borderless floating overlay flags (`WS_POPUP`, `WS_EX_TOOLWINDOW | WS_EX_TOPMOST`),
/// disables Windows 11 DWM non-client frame/rounding/shadow, and clears GPUI's `ACCENT_ENABLE_TRANSPARENTGRADIENT`
/// so ONLY our DirectComposition premultiplied-alpha pixels appear on the desktop.
pub fn configure_native_overlay(hwnd: isize) {
    #[cfg(windows)]
    {
        use crate::providers::win_ffi::{
            GWL_EXSTYLE, GetProcAddress, HWND, WS_EX_TOOLWINDOW, get_window_long_ptr,
            set_window_long_ptr,
        };
        use windows::Win32::Foundation::HWND as WinHwnd;
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
            SWP_NOSIZE, SetWindowPos,
        };

        if hwnd == 0 {
            return;
        }
        const GWL_STYLE: i32 = -16;
        const WS_POPUP: isize = 0x8000_0000u32 as i32 as isize;
        const WS_VISIBLE: isize = 0x1000_0000;
        const WS_EX_TOPMOST: isize = 0x0000_0008;
        const WS_EX_APPWINDOW: isize = 0x0004_0000;

        #[link(name = "dwmapi")]
        unsafe extern "system" {
            fn DwmSetWindowAttribute(
                hwnd: isize,
                dw_attribute: u32,
                pv_attribute: *const core::ffi::c_void,
                cb_attribute: u32,
            ) -> i32;
        }

        #[repr(C)]
        struct AccentPolicy {
            accent_state: u32,
            accent_flags: u32,
            gradient_color: u32,
            animation_id: u32,
        }
        #[repr(C)]
        struct WindowCompositionAttribData {
            attrib: u32,
            pv_data: *mut core::ffi::c_void,
            cb_data: usize,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleA(lp_module_name: *const u8) -> *mut core::ffi::c_void;
        }

        let raw = hwnd as HWND;
        unsafe {
            let cur_style = get_window_long_ptr(raw, GWL_STYLE);
            let next_style = WS_POPUP | (cur_style & WS_VISIBLE);
            if next_style != cur_style {
                set_window_long_ptr(raw, GWL_STYLE, next_style);
            }

            let ex_style = get_window_long_ptr(raw, GWL_EXSTYLE);
            let desired_ex = (ex_style | WS_EX_TOOLWINDOW | WS_EX_TOPMOST) & !WS_EX_APPWINDOW;
            if desired_ex != ex_style {
                set_window_long_ptr(raw, GWL_EXSTYLE, desired_ex);
            }

            let ncrp_disabled: u32 = 1; // DWMNCRP_DISABLED
            let _ = DwmSetWindowAttribute(
                hwnd,
                2, // DWMWA_NCRENDERING_POLICY
                (&raw const ncrp_disabled).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let corner_none: u32 = 1; // DWMWCP_DONOTROUND
            let _ = DwmSetWindowAttribute(
                hwnd,
                33, // DWMWA_WINDOW_CORNER_PREFERENCE
                (&raw const corner_none).cast(),
                std::mem::size_of::<u32>() as u32,
            );

            let user32 = GetModuleHandleA(c"user32.dll".as_ptr().cast());
            if !user32.is_null() {
                let proc = GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr().cast());
                if !proc.is_null() {
                    let set_wca: unsafe extern "system" fn(
                        isize,
                        *mut WindowCompositionAttribData,
                    ) -> i32 = std::mem::transmute(proc);
                    let mut accent = AccentPolicy {
                        accent_state: 0, // ACCENT_DISABLED
                        accent_flags: 0,
                        gradient_color: 0,
                        animation_id: 0,
                    };
                    let mut data = WindowCompositionAttribData {
                        attrib: 0x13, // WCA_ACCENT_POLICY
                        pv_data: (&raw mut accent).cast(),
                        cb_data: std::mem::size_of::<AccentPolicy>(),
                    };
                    let _ = set_wca(hwnd, &raw mut data);
                }
            }

            let _ = SetWindowPos(
                WinHwnd(hwnd as *mut core::ffi::c_void),
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
    }
}

#[cfg(any(windows, test))]
const GHOST_BITS: isize = 0x0000_0020 | 0x0008_0000; // WS_EX_TRANSPARENT | WS_EX_LAYERED

#[cfg(any(windows, test))]
fn ghost_style_matches(style: isize, ignore: bool) -> bool {
    (style & GHOST_BITS) == if ignore { GHOST_BITS } else { 0 }
}

/// P1-02: Verified cross-process click-through toggle on the HWND's owning UI thread.
/// Combines `WS_EX_TRANSPARENT | WS_EX_LAYERED` (without calling `SetLayeredWindowAttributes`,
/// preserving DirectComposition `WS_EX_NOREDIRECTIONBITMAP` visuals) + `WM_NCHITTEST -> HTTRANSPARENT`,
/// checks `SetLastError`/`GetLastError`, and verifies style readback.
pub fn set_ignore_cursor_events(hwnd: isize, ignore: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use crate::providers::win_ffi::{
            GWL_EXSTYLE, HWND, get_window_long_ptr, set_window_long_ptr,
        };
        use windows::Win32::Foundation::HWND as WinHwnd;
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
            SWP_NOSIZE, SetWindowPos,
        };

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetLastError(dw_err_code: u32);
            fn GetLastError() -> u32;
        }

        if hwnd == 0 {
            return Err("hwnd not ready".into());
        }
        let raw = hwnd as HWND;
        unsafe {
            let read_style = || -> Result<isize, String> {
                SetLastError(0);
                let style = get_window_long_ptr(raw, GWL_EXSTYLE);
                let err = GetLastError();
                if style == 0 && err != 0 {
                    Err(format!("GetWindowLongPtrW failed with Win32 error {err}"))
                } else {
                    Ok(style)
                }
            };
            let style = read_style()?;
            let next = if ignore {
                style | GHOST_BITS
            } else {
                style & !GHOST_BITS
            };
            if next != style {
                SetLastError(0);
                let prev = set_window_long_ptr(raw, GWL_EXSTYLE, next);
                let err = GetLastError();
                if prev == 0 && err != 0 {
                    return Err(format!("SetWindowLongPtrW failed with Win32 error {err}"));
                }
                SetWindowPos(
                    WinHwnd(hwnd as *mut core::ffi::c_void),
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                )
                .map_err(|e| format!("click-through frame update failed: {e}"))?;
            }
            let readback = read_style()?;
            if !ghost_style_matches(readback, ignore) {
                return Err(format!(
                    "click-through readback mismatch: desired={ignore}, exstyle=0x{readback:X}"
                ));
            }
        }
        SUBCLASS_GHOST.store(ignore, Ordering::Release);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, ignore);
        Ok(())
    }
}

pub fn set_window_visible(hwnd: isize, visible: bool) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};
        if hwnd == 0 {
            return;
        }
        unsafe {
            let _ = ShowWindow(
                HWND(hwnd as *mut core::ffi::c_void),
                if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, visible);
    }
}

pub fn is_window_visible(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        if hwnd == 0 {
            return false;
        }
        unsafe { IsWindowVisible(HWND(hwnd as *mut core::ffi::c_void)).as_bool() }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

pub fn get_window_rect(hwnd: isize) -> Option<PhysicalRect> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        if hwnd == 0 {
            return None;
        }
        let mut r = RECT::default();
        unsafe {
            GetWindowRect(HWND(hwnd as *mut core::ffi::c_void), &mut r).ok()?;
        }
        Some(PhysicalRect {
            x: r.left,
            y: r.top,
            width: (r.right - r.left).max(1) as u32,
            height: (r.bottom - r.top).max(1) as u32,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        None
    }
}

/// P1-03: Queries `(monitor_handle, dpi, work_area)` for the HWND's current monitor.
pub fn query_monitor_context(hwnd: isize) -> (isize, u32, PhysicalRect) {
    query_monitor_context_for_placement(hwnd, None)
}

/// Queries `(monitor_handle, dpi, work_area)` targeting `target_point` (via `MonitorFromPoint` with
/// `MONITOR_DEFAULTTONEAREST` fallback if an external display was unplugged) or `hwnd`'s current monitor.
pub fn query_monitor_context_for_placement(
    hwnd: isize,
    target_point: Option<(i32, i32)>,
) -> (isize, u32, PhysicalRect) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
            MonitorFromPoint, MonitorFromWindow,
        };
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};

        let h = HWND(hwnd as *mut core::ffi::c_void);
        let hwnd_mon = unsafe {
            if hwnd != 0 {
                let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
                (!m.is_invalid()).then_some(m)
            } else {
                None
            }
        };
        let mon = unsafe {
            let candidate = if let Some((px, py)) = target_point {
                MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST)
            } else if let Some(m) = hwnd_mon {
                m
            } else {
                MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY)
            };
            if candidate.is_invalid() {
                MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY)
            } else {
                candidate
            }
        };

        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !mon.is_invalid() && unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
            // Use GetDpiForWindow only when HWND already resides on `mon`; when restoring across
            // monitors onto a different-DPI display, use `GetDpiForMonitor(mon)` immediately!
            let same_monitor = hwnd_mon.is_some_and(|hm| hm == mon);
            let dpi = if hwnd != 0 && same_monitor {
                let d = unsafe { GetDpiForWindow(h) };
                if d >= 48 {
                    d
                } else {
                    let mut dx = 96u32;
                    let mut dy = 96u32;
                    if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok()
                        && dx >= 48
                    {
                        dx
                    } else {
                        96
                    }
                }
            } else {
                let mut dx = 96u32;
                let mut dy = 96u32;
                if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok()
                    && dx >= 48
                {
                    dx
                } else {
                    96
                }
            };
            let wa = mi.rcWork;
            return (
                mon.0 as isize,
                dpi,
                PhysicalRect {
                    x: wa.left,
                    y: wa.top,
                    width: (wa.right - wa.left).max(1) as u32,
                    height: (wa.bottom - wa.top).max(1) as u32,
                },
            );
        }
    }
    let _ = (hwnd, target_point);
    (
        0,
        96,
        PhysicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        },
    )
}

/// Atomically resizes and places the transparent overlay HWND strictly on the UI thread,
/// honoring either a magnetic edge preset or a persisted arbitrary user drag-drop position.
pub fn apply_placement_geometry(
    hwnd: isize,
    placement: PlacementSpec,
    logical_width: f64,
    logical_height: f64,
) -> Result<(GeometryKey, PhysicalRect), String> {
    let (mon, dpi, work) =
        query_monitor_context_for_placement(hwnd, placement.target_monitor_point());
    let scale = dpi as f64 / 96.0;
    let rect = compute_placement_rect(placement, logical_width, logical_height, scale, work);
    let key = GeometryKey::for_placement(mon, dpi, work, placement, logical_width, logical_height);
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SetWindowPos,
        };
        if hwnd == 0 {
            return Err("hwnd unavailable".into());
        }
        unsafe {
            SetWindowPos(
                HWND(hwnd as *mut core::ffi::c_void),
                Some(HWND_TOPMOST),
                rect.x,
                rect.y,
                rect.width as i32,
                rect.height as i32,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok((key, rect))
}

/// Atomically resizes and docks the transparent overlay HWND strictly on the UI thread.
pub fn apply_dock_geometry(
    hwnd: isize,
    edge: DockEdge,
    logical_width: f64,
    logical_height: f64,
) -> Result<(GeometryKey, PhysicalRect), String> {
    apply_placement_geometry(
        hwnd,
        PlacementSpec::Magnetic {
            edge,
            monitor: None,
        },
        logical_width,
        logical_height,
    )
}

pub fn get_cursor_pos() -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT::default();
        unsafe {
            GetCursorPos(&mut pt).ok()?;
        }
        Some((pt.x, pt.y))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Compare only coordinates captured inside the two Win32 callbacks. By the time
/// the UI runs, reading the HWND again could return the end position for both.
pub(crate) fn moved_drop_rect(
    origin: Option<PhysicalRect>,
    dropped: Option<PhysicalRect>,
) -> Option<PhysicalRect> {
    dropped.filter(|end| {
        origin.is_none_or(|start| start.x.abs_diff(end.x) > 1 || start.y.abs_diff(end.y) > 1)
    })
}

/// Queries the current HWND rect alongside the drop target monitor's `(dpi, work_area)`
/// anchored to `cursor` (so dragging a wide pill to the right edge of Monitor 1 never
/// accidentally jumps onto Monitor 2's left edge).
pub fn query_drop_context_for_hwnd(
    hwnd: isize,
    cursor: Option<(i32, i32)>,
) -> Result<(PhysicalRect, u32, PhysicalRect), String> {
    let (_, dpi, work) = query_monitor_context_for_placement(hwnd, cursor);
    let cur = get_window_rect(hwnd).ok_or_else(|| "window rect unavailable".to_string())?;
    Ok((cur, dpi, work))
}

/// Captures the HWND's current arbitrary dropped position normalized to the monitor it landed on.
pub fn capture_custom_position_for_hwnd(
    hwnd: isize,
) -> Result<(CustomPosition, MonitorAnchor), String> {
    let (cur, _, work) = query_drop_context_for_hwnd(hwnd, get_cursor_pos())?;
    Ok(capture_custom_position(cur, work))
}

pub fn current_monitor_anchor_for_hwnd(hwnd: isize) -> Option<MonitorAnchor> {
    if hwnd == 0 {
        return None;
    }
    let (_, _, work) = query_monitor_context(hwnd);
    Some(work_area_anchor(work))
}

/// Picks the nearest of the 5 magnetic edges from the current HWND rect (called strictly on UI thread).
pub fn detect_nearest_edge_for_hwnd(hwnd: isize) -> Result<DockEdge, String> {
    let (_, dpi, work) = query_monitor_context(hwnd);
    let scale = dpi as f64 / 96.0;
    let cur = get_window_rect(hwnd).ok_or_else(|| "window rect unavailable".to_string())?;
    Ok(pick_nearest_edge(
        cur.x, cur.y, cur.width, cur.height, scale, work,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn delayed_drag_events_use_the_captured_start_end_and_cursor() {
        let start = PhysicalRect {
            x: 32,
            y: 8,
            width: 260,
            height: 62,
        };
        let end = PhysicalRect {
            x: -40,
            y: 300,
            ..start
        };
        let events = [
            EngineEvent::DragStarted(Some(start)),
            EngineEvent::DragFinished {
                rect: Some(end),
                cursor: Some((-10, 310)),
            },
        ];
        let [
            EngineEvent::DragStarted(origin),
            EngineEvent::DragFinished { rect, cursor },
        ] = events
        else {
            unreachable!()
        };
        assert_eq!(moved_drop_rect(origin, rect), Some(end));
        assert_eq!(cursor, Some((-10, 310)));
        let jitter = PhysicalRect {
            x: 33,
            y: 7,
            ..start
        };
        assert_eq!(moved_drop_rect(origin, Some(jitter)), None);
        assert_eq!(moved_drop_rect(origin, None), None);
        assert_eq!(moved_drop_rect(None, rect), Some(end));
    }

    #[test]
    fn ghost_readback_requires_both_bits_set_or_both_clear() {
        for unrelated in [0, 0x0800_0000] {
            assert!(ghost_style_matches(unrelated, false));
            assert!(ghost_style_matches(unrelated | GHOST_BITS, true));
            for half in [0x20, 0x80000] {
                for wanted in [false, true] {
                    assert!(!ghost_style_matches(unrelated | half, wanted));
                }
            }
        }
    }

    #[test]
    fn expanded_window_at_top_right_never_jumps_to_right_rail() {
        let work = PhysicalRect {
            x: 0,
            y: 0,
            width: 1366,
            height: 720,
        };
        let docked = compute_dock_rect(DockEdge::TopRight, 540.0, 600.0, 1.0, work);
        let chosen = pick_nearest_edge(docked.x, docked.y, docked.width, docked.height, 1.0, work);
        assert_eq!(chosen, DockEdge::TopRight);
    }

    #[test]
    fn geometry_key_distinguishes_monitor_dpi_and_work_area() {
        let wa1 = PhysicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        let wa2 = PhysicalRect {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1400,
        };
        let k1 = GeometryKey::new(1, 144, wa1, DockEdge::TopCenter, 280.0, 58.0);
        let k2 = GeometryKey::new(2, 96, wa2, DockEdge::TopCenter, 280.0, 58.0);
        assert_ne!(k1, k2);
    }

    proptest! {
        #[test]
        fn prop_dock_rect_always_strictly_inside_work_area_across_dpi(
            edge_idx in 0usize..5,
            win_w in 40.0f64..1200.0,
            win_h in 32.0f64..1000.0,
            scale in prop::sample::select(vec![1.0f64, 1.25, 1.5, 1.75, 2.0, 2.5]),
            work_x in -3840i32..3840,
            work_y in -2160i32..2160,
            work_w in 640u32..3840,
            work_h in 480u32..2160,
        ) {
            let edges = [
                DockEdge::TopCenter,
                DockEdge::TopRight,
                DockEdge::BottomRight,
                DockEdge::LeftRail,
                DockEdge::RightRail,
            ];
            let work = PhysicalRect { x: work_x, y: work_y, width: work_w, height: work_h };
            let r = compute_dock_rect(edges[edge_idx], win_w, win_h, scale, work);
            prop_assert!(r.width >= 1 && r.width <= work.width);
            prop_assert!(r.height >= 1 && r.height <= work.height);
            prop_assert!(r.x >= work.x);
            prop_assert!(r.y >= work.y);
            prop_assert!(r.x + r.width as i32 <= work.x + work.width as i32);
            prop_assert!(r.y + r.height as i32 <= work.y + work.height as i32);
        }

        #[test]
        fn prop_custom_position_zero_pixel_drift_and_expand_collapse_roundtrip(
            work_x in -3840i32..3840,
            work_y in -2160i32..2160,
            work_w in 640u32..3840,
            work_h in 480u32..2160,
            pill_w in 180u32..420,
            pill_h in 46u32..96,
            rel_x_permille in 0u32..=1000,
            rel_y_permille in 0u32..=1000,
            deck_h in 256u32..680,
        ) {
            let work = PhysicalRect { x: work_x, y: work_y, width: work_w, height: work_h };
            let slack_w = work_w.saturating_sub(pill_w);
            let slack_h = work_h.saturating_sub(pill_h);
            let pill_rect = PhysicalRect {
                x: work_x + ((slack_w as u64 * rel_x_permille as u64) / 1000) as i32,
                y: work_y + ((slack_h as u64 * rel_y_permille as u64) / 1000) as i32,
                width: pill_w,
                height: pill_h,
            };

            let (pos, anchor) = capture_custom_position(pill_rect, work);
            prop_assert_eq!(anchor, work_area_anchor(work));

            // Invariant 1: 0-pixel drop drift when reconstructing at the same size!
            let dropped = compute_custom_rect(pos, pill_w as f64, pill_h as f64, 1.0, work);
            prop_assert_eq!(dropped, pill_rect);

            // Invariant 2: Expanding to full 460px Deck stays strictly inside `work`!
            let expanded = compute_custom_rect(pos, 460.0, deck_h as f64, 1.0, work);
            prop_assert!(expanded.x >= work.x && expanded.y >= work.y);
            prop_assert!(expanded.x + expanded.width as i32 <= work.x + work.width as i32);
            prop_assert!(expanded.y + expanded.height as i32 <= work.y + work.height as i32);

            // Invariant 3: Collapsing back restores the EXACT original pixel!
            let collapsed = compute_custom_rect(pos, pill_w as f64, pill_h as f64, 1.0, work);
            prop_assert_eq!(collapsed, pill_rect);
        }
    }

    #[test]
    fn tall_expanded_deck_dragged_to_bottom_taskbar_anchors_bottom_edge_when_collapsed() {
        let work = PhysicalRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let tall_deck = PhysicalRect {
            x: 800,
            y: 720 - 556,
            width: 460,
            height: 556,
        };
        let (pos, _) = capture_custom_position(tall_deck, work);
        assert_eq!(pos.align_y, AxisAlign::End);
        let collapsed = compute_custom_rect(pos, 240.0, 62.0, 1.0, work);
        assert_eq!(collapsed.y + collapsed.height as i32, 720);
    }

    #[test]
    fn corner_and_side_rail_auto_morphing_arbitrates_all_nine_screen_zones() {
        use crate::telemetry_ui::is_vertical_edge;

        let work = PhysicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };

        // 1. Pill dragged to Left / Right middle side bands -> morphs to LeftRail / RightRail
        let left_mid = PhysicalRect {
            x: 12,
            y: 420,
            width: 280,
            height: 62,
        };
        assert_eq!(
            classify_drop_edge(
                left_mid,
                Some((28, 450)),
                1.0,
                work,
                DockEdge::TopCenter,
                false
            ),
            DockEdge::LeftRail
        );

        let right_mid = PhysicalRect {
            x: 1920 - 280 - 12,
            y: 420,
            width: 280,
            height: 62,
        };
        assert_eq!(
            classify_drop_edge(
                right_mid,
                Some((1650, 450)),
                1.0,
                work,
                DockEdge::TopCenter,
                false
            ),
            DockEdge::RightRail
        );

        // 2. All 4 corners (Top-Left, Top-Right, Bottom-Left, Bottom-Right) resolve to Horizontal Dynamic Island!
        for (pill_x, pill_y, cur) in [
            (12, 12, (30, 36)),
            (1920 - 280 - 12, 12, (1660, 36)),
            (12, 1040 - 62 - 12, (30, 1004)),
            (1920 - 280 - 12, 1040 - 62 - 12, (1660, 1004)),
        ] {
            let corner_pill = PhysicalRect {
                x: pill_x,
                y: pill_y,
                width: 280,
                height: 62,
            };
            let edge = classify_drop_edge(
                corner_pill,
                Some(cur),
                1.0,
                work,
                DockEdge::TopCenter,
                false,
            );
            assert!(
                !is_vertical_edge(edge),
                "corner ({pill_x}, {pill_y}) must stay horizontal island, got {edge:?}"
            );
        }

        // 3. Vertical Rail dragged into Top-Left, Top-Right, Bottom-Left, or Bottom-Right corner morphs back to Horizontal Island!
        let rail_tl = PhysicalRect {
            x: 10,
            y: 10,
            width: 74,
            height: 200,
        };
        assert!(!is_vertical_edge(classify_drop_edge(
            rail_tl,
            Some((45, 24)),
            1.0,
            work,
            DockEdge::LeftRail,
            false
        )));

        let rail_tr = PhysicalRect {
            x: 1920 - 74 - 10,
            y: 10,
            width: 74,
            height: 200,
        };
        let tr_edge = classify_drop_edge(
            rail_tr,
            Some((1875, 24)),
            1.0,
            work,
            DockEdge::RightRail,
            false,
        );
        assert_eq!(tr_edge, DockEdge::TopRight);
        let morphed_tr =
            project_morphed_rect(rail_tr, Some((1875, 24)), tr_edge, 280, 62, 1.0, work);
        assert_eq!(morphed_tr.x + morphed_tr.width as i32, 1910);
        assert_eq!(morphed_tr.y, 10);

        let rail_br = PhysicalRect {
            x: 1920 - 74 - 10,
            y: 1040 - 200,
            width: 74,
            height: 200,
        };
        let br_edge = classify_drop_edge(
            rail_br,
            Some((1875, 1005)),
            1.0,
            work,
            DockEdge::RightRail,
            false,
        );
        assert_eq!(br_edge, DockEdge::BottomRight);
        let morphed_br =
            project_morphed_rect(rail_br, Some((1875, 1005)), br_edge, 280, 62, 1.0, work);
        assert_eq!(morphed_br.x + morphed_br.width as i32, 1910);
        assert_eq!(morphed_br.y + morphed_br.height as i32, 1040);

        // 4. Upper-side & lower-side bezel (outside 36px shelf, hugged 12px to side at y=68) -> Vertical Rail!
        let upper_left_rail = PhysicalRect {
            x: 12,
            y: 68,
            width: 280,
            height: 62,
        };
        assert_eq!(
            classify_drop_edge(
                upper_left_rail,
                Some((30, 99)),
                1.0,
                work,
                DockEdge::TopCenter,
                false
            ),
            DockEdge::LeftRail
        );

        // 5. Tall laptop rail parked in lower-left side band (cursor in middle, bottom 30px above taskbar) stays LeftRail!
        let laptop_work = PhysicalRect {
            x: 0,
            y: 0,
            width: 1536,
            height: 816,
        };
        let laptop_rail = PhysicalRect {
            x: 12,
            y: 816 - 280 - 30,
            width: 74,
            height: 280,
        };
        assert_eq!(
            classify_drop_edge(
                laptop_rail,
                Some((48, 522)),
                1.0,
                laptop_work,
                DockEdge::LeftRail,
                false
            ),
            DockEdge::LeftRail
        );

        // 6. Vertical Rail dragged to floating desktop interior morphs cleanly to Horizontal Island under cursor
        let center_rail = PhysicalRect {
            x: 900,
            y: 620,
            width: 74,
            height: 200,
        };
        let center_edge = classify_drop_edge(
            center_rail,
            Some((937, 635)),
            1.0,
            work,
            DockEdge::LeftRail,
            false,
        );
        assert!(!is_vertical_edge(center_edge));
        let morphed_center = project_morphed_rect(
            center_rail,
            Some((937, 635)),
            center_edge,
            280,
            62,
            1.0,
            work,
        );
        assert_eq!(morphed_center.y, 620);
        assert_eq!(morphed_center.x, 937 - 140);
    }

    proptest! {
        #[test]
        fn prop_morphed_projection_and_capture_always_stay_inside_work_area(
            work_x in -1920i32..1920,
            work_y in -1080i32..1080,
            work_w in 800u32..3840,
            work_h in 600u32..2160,
            rx in -200i32..4000,
            ry in -200i32..2400,
            was_vert in any::<bool>(),
            scale in prop::sample::select(vec![1.0f64, 1.25, 1.5, 2.0]),
        ) {
            let work = PhysicalRect { x: work_x, y: work_y, width: work_w, height: work_h };
            let cur_edge = if was_vert { DockEdge::LeftRail } else { DockEdge::TopCenter };
            let dropped = PhysicalRect {
                x: work_x.saturating_add(rx),
                y: work_y.saturating_add(ry),
                width: if was_vert { (74.0 * scale).round() as u32 } else { (260.0 * scale).round() as u32 },
                height: if was_vert { (196.0 * scale).round() as u32 } else { (62.0 * scale).round() as u32 },
            };
            let new_edge = classify_drop_edge(dropped, None, scale, work, cur_edge, false);
            let new_vert = crate::telemetry_ui::is_vertical_edge(new_edge);
            let (nw, nh) = if new_vert {
                ((74.0 * scale).round() as u32, (196.0 * scale).round() as u32)
            } else {
                ((260.0 * scale).round() as u32, (62.0 * scale).round() as u32)
            };
            let target = if was_vert != new_vert {
                project_morphed_rect(dropped, None, new_edge, nw, nh, scale, work)
            } else {
                dropped
            };
            let (pos, _) = capture_custom_position_for_edge(target, work, Some(new_edge));
            if new_edge == DockEdge::LeftRail {
                prop_assert_eq!(pos.align_x, AxisAlign::Start);
            } else if new_edge == DockEdge::RightRail {
                prop_assert_eq!(pos.align_x, AxisAlign::End);
            }
            let placed = compute_custom_rect(
                pos,
                if new_vert { 74.0 } else { 260.0 },
                if new_vert { 196.0 } else { 62.0 },
                scale,
                work,
            );
            prop_assert!(placed.x >= work.x && placed.y >= work.y);
            prop_assert!(placed.x + placed.width as i32 <= work.x + work.width as i32);
            prop_assert!(placed.y + placed.height as i32 <= work.y + work.height as i32);
        }
    }
}

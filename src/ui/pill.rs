//! Collapsed HUD views:
//! 1. 26px Game Mode Mini Strip + 30px game alert strip
//! 2. 40px Collapsed Desktop Low-Battery Dynamic Alert Island (versioned AlertToken)
//! 3. Left / Right Vertical Edge Magnetic Rail (true WindowControlArea::Drag + per-device hero pick)
//! 4. 38px Horizontal Apple Liquid Glass Capsule (true WindowControlArea::Drag + isolated MediaPeakView)

use std::time::Instant;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WindowControlArea, canvas, div, prelude::FluentBuilder, px,
};

use crate::engine::AlertToken;
use crate::model::ScanStatus;
use crate::model::{ChargingState, HudVisibility, MediaStatus};
use crate::telemetry_ui::{
    HealthTier, compact_battery_text, device_health_tier, has_current_power, is_live_charging,
    is_vertical_edge,
};
use crate::ui::VoltDockView;
use crate::ui::ecg::hero_ecg_sweep_head_for;
use crate::ui::gauges::{RadialRingProps, radial_ring};
use crate::ui::icons::{UiIcon, device_icon, ui_icon};
use crate::ui::theme::{GlassTheme, paint_liquid_glass_surface};

pub fn render_collapsed_pill(
    view: &VoltDockView,
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
    now: Instant,
) -> AnyElement {
    if view.hud.scene.visibility == HudVisibility::Hidden {
        return div().w(px(1.0)).h(px(1.0)).into_any_element();
    }

    let ghosted = view.hud.is_ghosted();
    let ghost_blend = view.motion.ghost_blend;
    let sheen = view.motion.sheen_progress(now);
    let temp_interactive = view.hud.is_temp_interactive();
    let selection = &view.hud.presentation.compact;
    let island_alert = view.hud.active_alert_island(now);
    let anim = view.anim_secs();

    // 1. Mini Game Mode Strip (26px / 30px alert)
    if view.hud.scene.visibility == HudVisibility::Mini {
        if let Some(alert) = island_alert {
            let theme_bg = *theme;
            return div()
                .id("mini-alert-strip")
                .window_control_area(WindowControlArea::Drag)
                .cursor_grab()
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .h(px(30.0))
                .px(px(12.0))
                .rounded(px(15.0))
                .shadow(theme.surface_shadow(false))
                .overflow_hidden()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            paint_liquid_glass_surface(
                                bounds,
                                px(15.0),
                                &theme_bg,
                                0.0,
                                sheen,
                                window,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(theme.crit))
                .child(
                    div()
                        .max_w(px(160.0))
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.ink)
                        .child(SharedString::from(alert.device_name)),
                )
                .child(
                    div()
                        .font_family("Cascadia Mono")
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.crit_text)
                        .child(format!("{}%", alert.percent)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.ink_muted)
                        .child("低电预警"),
                )
                .into_any_element();
        }

        if selection.visible.is_empty() {
            return div().w(px(1.0)).h(px(1.0)).into_any_element();
        }

        let theme_bg = *theme;
        return div()
            .id("mini-strip")
            .window_control_area(WindowControlArea::Drag)
            .cursor_grab()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(13.0))
            .shadow(theme.surface_shadow(false))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paint_liquid_glass_surface(
                            bounds,
                            px(13.0),
                            &theme_bg,
                            ghost_blend,
                            sheen,
                            window,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(selection.visible.iter().map(|res| {
                let d = &res.device;
                let tier = device_health_tier(d, view.hud.prefs.low_threshold);
                let accent = theme.health_color(tier);
                let text_col = if matches!(tier, HealthTier::Crit | HealthTier::Warn) {
                    theme.health_text_color(tier)
                } else {
                    theme.ink
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(device_icon(d.kind, 12.0, accent))
                    .child(
                        div()
                            .font_family("Cascadia Mono")
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(text_col)
                            .child(compact_battery_text(d, true)),
                    )
            }))
            .into_any_element();
    }

    // 2. Collapsed Desktop Dynamic Island Alert (takes priority over rail & pill!)
    if let Some(alert) = island_alert {
        let theme_bg = *theme;
        let token_snooze = AlertToken::from(&alert);
        let token_dismiss = AlertToken::from(&alert);
        let snooze_id = SharedString::from(format!(
            "island-snooze-{}-{:?}-{}",
            alert.device_id, alert.severity, alert.triggered_at_ms
        ));
        let dismiss_id = SharedString::from(format!(
            "island-dismiss-{}-{:?}-{}",
            alert.device_id, alert.severity, alert.triggered_at_ms
        ));
        return div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(40.0))
            .px(px(12.0))
            .rounded(px(20.0))
            .border_1()
            .border_color(theme.crit.opacity(0.65))
            .shadow(theme.surface_shadow(false))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paint_liquid_glass_surface(bounds, px(20.0), &theme_bg, 0.0, sheen, window);
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .id("island-drag-body")
                    .window_control_area(WindowControlArea::Drag)
                    .cursor_grab()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded_full()
                            .bg(theme.crit_soft)
                            .child(device_icon(alert.kind, 13.0, theme.crit_text)),
                    )
                    .child(
                        div()
                            .max_w(px(136.0))
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.ink)
                            .child(SharedString::from(alert.device_name.clone())),
                    )
                    .child(
                        div()
                            .font_family("Cascadia Mono")
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.crit_text)
                            .child(format!("{}%", alert.percent)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.ink_muted)
                            .child("需要充电"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .ml(px(4.0))
                    .child(
                        div()
                            .id(snooze_id)
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(theme.well)
                            .hover(|s| s.bg(theme.card_hover))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.ink_muted)
                            .child("30m")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.snooze_alert(&token_snooze, 30, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id(dismiss_id)
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(theme.crit_soft)
                            .hover(|s| s.bg(theme.crit.opacity(0.32)))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.crit_text)
                            .child("知道了")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dismiss_alert(&token_dismiss, window, cx);
                            })),
                    ),
            )
            .into_any_element();
    }

    // 3. Vertical Edge Magnetic Rail (LeftRail / RightRail)
    if is_vertical_edge(view.hud.prefs.edge) {
        let theme_bg = *theme;
        // GPUI checks all enclosing window-control hitboxes. Only the grip
        // may map to HTCAPTION; the buttons below must stay in the client area.
        return div()
            .id("vertical-rail")
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .py(px(8.0))
            .rounded(px(26.0))
            .shadow(theme.surface_shadow(false))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paint_liquid_glass_surface(
                            bounds,
                            px(26.0),
                            &theme_bg,
                            ghost_blend,
                            sheen,
                            window,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            // P1-01: True Windows HTCAPTION native drag via WindowControlArea::Drag!
            .child(
                div()
                    .id("rail-drag-grip")
                    .window_control_area(WindowControlArea::Drag)
                    .cursor_grab()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(28.0))
                    .h(px(14.0))
                    .rounded_full()
                    .hover(|s| s.bg(theme.card_hover))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(3.0))
                            .rounded_full()
                            .bg(theme.ink_subtle.opacity(0.55)),
                    ),
            )
            .children(if selection.visible.is_empty() {
                vec![
                    div()
                        .id("rail-expand-empty")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded_full()
                        .hover(|s| s.bg(theme.card_hover))
                        .child(match view.hud.scan_status {
                            ScanStatus::Scanning => {
                                ui_icon(UiIcon::Refresh, 14.0, theme.charge_text).into_any_element()
                            }
                            ScanStatus::Failed(_) => {
                                ui_icon(UiIcon::Refresh, 14.0, theme.crit_text).into_any_element()
                            }
                            ScanStatus::Ready => {
                                device_icon(crate::model::DeviceKind::Other, 14.0, theme.ink)
                                    .into_any_element()
                            }
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_expanded(true, window, cx);
                        }))
                        .into_any_element(),
                ]
            } else {
                selection
                    .visible
                    .iter()
                    .enumerate()
                    .map(|(idx, res)| {
                        let d = &res.device;
                        let live_chg = is_live_charging(d);
                        let tier = device_health_tier(d, view.hud.prefs.low_threshold);
                        let accent = theme.health_color(tier);
                        let stroke = if d.telemetry_unavailable || tier == HealthTier::Sleep {
                            accent
                        } else {
                            theme.tier_battery_color(d.percent)
                        };
                        let sleeping = !has_current_power(d);
                        let dev_id = d.id.clone();
                        div()
                            // P1-15: Stable device ID key (never index!)
                            .id(SharedString::from(format!("rail-dev-{}", d.id)))
                            .cursor_pointer()
                            .relative()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .w(px(40.0))
                            .h(px(40.0))
                            .rounded_full()
                            .hover(|s| s.bg(theme.card_hover))
                            // P1-18: Vertical rail click selects the clicked device as Hero!
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_device_and_expand(dev_id.clone(), window, cx);
                            }))
                            .child(radial_ring(RadialRingProps {
                                size_px: 40.0,
                                radius: 16.0,
                                track_width: 2.2,
                                stroke_width: 2.4,
                                percent: f32::from(d.percent),
                                unavailable: d.telemetry_unavailable,
                                sleeping,
                                live_charging: live_chg,
                                stroke_color: stroke,
                                track_color: theme.divider,
                                charge_bright: theme.charge_bright,
                                ecg_accent: theme.ecg_peak,
                                good_color: theme.good,
                                heartbeat_excitation: if live_chg {
                                    hero_ecg_sweep_head_for(
                                        (!d.telemetry_unavailable).then_some(d.percent),
                                        anim,
                                        idx as f32 * 0.7,
                                    )
                                    .1
                                } else {
                                    0.0
                                },
                                anim_secs: anim,
                                phase_offset: idx as f32 * 0.7,
                                burst_progress: view.burst_progress(&d.id),
                                full_flash_progress: view.full_flash_progress(&d.id),
                            }))
                            .child(device_icon(d.kind, 11.5, accent))
                            .child(
                                div()
                                    .font_family("Cascadia Mono")
                                    .text_size(px(9.5))
                                    .line_height(px(10.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.ink)
                                    .child(compact_battery_text(d, false)),
                            )
                            .into_any_element()
                    })
                    .collect()
            })
            .when(selection.overflow > 0, |el| {
                el.child(
                    div()
                        .id("rail-overflow")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(32.0))
                        .h(px(20.0))
                        .rounded_full()
                        .hover(|s| s.bg(theme.card_hover))
                        .font_family("Cascadia Mono")
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.ink_muted)
                        .child(format!("+{}", selection.overflow))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_expanded(true, window, cx);
                        })),
                )
            })
            .into_any_element();
    }

    // 4. Horizontal 38px Precision Liquid Glass Capsule + Optional Merged SMTC Media Wing
    let theme_bg = *theme;
    let show_media_wing = view.hud.show_pill_media_wing();

    let mut pill = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(px(38.0))
        .px(px(7.0))
        .rounded(px(19.0))
        .shadow(theme.surface_shadow(false))
        .overflow_hidden()
        .when(temp_interactive, |el| {
            el.border_1().border_color(theme.charge)
        })
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    paint_liquid_glass_surface(
                        bounds,
                        px(19.0),
                        &theme_bg,
                        ghost_blend,
                        sheen,
                        window,
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
        // P1-01: Symmetric 24x26 left drag grip matching 24x26 right expand chevron for balanced capsule optics!
        .child(
            div()
                .id("pill-drag-grip")
                .window_control_area(WindowControlArea::Drag)
                .cursor_grab()
                .flex()
                .items_center()
                .justify_center()
                .w(px(24.0))
                .h(px(26.0))
                .rounded_full()
                .hover(|s| s.bg(theme.card_hover))
                .child(ui_icon(
                    UiIcon::GripDots,
                    12.0,
                    theme.ink_subtle.opacity(0.85),
                )),
        );

    if view.hud.ghost_hint_visible && ghosted {
        pill = pill.child(
            div()
                .id("pill-ghost-hint")
                .window_control_area(WindowControlArea::Drag)
                .px(px(8.0))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.charge_text)
                .child("穿透中 · 按住 Alt 或 Ctrl+Shift+B 交互"),
        );
    } else if selection.visible.is_empty() {
        pill = pill.child(
            div()
                .id("pill-empty-scan")
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(28.0))
                .px(px(10.0))
                .rounded_full()
                .hover(|s| s.bg(theme.card_hover))
                .active(|s| s.bg(theme.well))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_expanded(true, window, cx);
                }))
                .child(device_icon(
                    crate::model::DeviceKind::Other,
                    14.0,
                    theme.ink,
                ))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(match view.hud.scan_status {
                            ScanStatus::Failed(_) => theme.crit_text,
                            ScanStatus::Ready => theme.ink_muted,
                            ScanStatus::Scanning => theme.ink,
                        })
                        .child(view.hud.scan_status.empty_pill_label()),
                ),
        );
    } else {
        let mut items_row = div().flex().flex_row().items_center().gap(px(3.0));
        for (idx, res) in selection.visible.iter().enumerate() {
            let d = &res.device;
            let live_chg = is_live_charging(d);
            let tier = device_health_tier(d, view.hud.prefs.low_threshold);
            let accent = theme.health_color(tier);
            let stroke = if d.telemetry_unavailable || tier == HealthTier::Sleep {
                accent
            } else {
                theme.tier_battery_color(d.percent)
            };
            let dimmed = !has_current_power(d);
            let icon_col = if tier == HealthTier::Good {
                theme.ink
            } else {
                accent
            };
            let pct_col = if matches!(tier, HealthTier::Crit | HealthTier::Warn) {
                theme.health_text_color(tier)
            } else {
                theme.ink
            };
            let dev_id = d.id.clone();
            let pill_item_id = format!("pill-dev-{}", d.id);

            let mut item_btn = div()
                // P1-15: Stable device ID
                .id(SharedString::from(pill_item_id))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .h(px(28.0))
                .pl(px(4.0))
                .pr(px(6.0))
                .rounded_full()
                .bg(if live_chg {
                    theme.charge_soft.opacity(0.45)
                } else {
                    gpui::transparent_black()
                })
                .hover(|s| s.bg(theme.card_hover))
                .active(|s| s.bg(theme.well))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_device_and_expand(dev_id.clone(), window, cx);
                }))
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(26.0))
                        .h(px(26.0))
                        .child(radial_ring(RadialRingProps {
                            size_px: 26.0,
                            radius: 11.2,
                            track_width: 2.0,
                            stroke_width: 2.2,
                            percent: f32::from(d.percent),
                            unavailable: d.telemetry_unavailable,
                            sleeping: dimmed,
                            live_charging: live_chg,
                            stroke_color: stroke,
                            track_color: theme.divider,
                            charge_bright: theme.charge_bright,
                            ecg_accent: theme.ecg_peak,
                            good_color: theme.good,
                            heartbeat_excitation: if live_chg {
                                hero_ecg_sweep_head_for(
                                    (!d.telemetry_unavailable).then_some(d.percent),
                                    anim,
                                    idx as f32 * 0.7,
                                )
                                .1
                            } else {
                                0.0
                            },
                            anim_secs: anim,
                            phase_offset: idx as f32 * 0.7,
                            burst_progress: view.burst_progress(&d.id),
                            full_flash_progress: view.full_flash_progress(&d.id),
                        }))
                        .child(device_icon(
                            d.kind,
                            11.5,
                            icon_col.opacity(if dimmed { 0.52 } else { 1.0 }),
                        )),
                )
                .child(
                    div()
                        .font_family("Cascadia Mono")
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if dimmed { theme.ink_subtle } else { pct_col })
                        .child(compact_battery_text(d, true)),
                );

            if live_chg {
                item_btn = item_btn.child(ui_icon(UiIcon::Bolt, 9.5, theme.charge_bright));
            } else if d.charging == ChargingState::ExternalPower && !dimmed {
                // Clear AC plug icon instead of ambiguous blue dot (P2-07)
                item_btn = item_btn.child(ui_icon(UiIcon::Plug, 9.5, theme.ext_text));
            } else if d.is_active_audio_output {
                item_btn =
                    item_btn.child(div().w(px(5.5)).h(px(5.5)).rounded_full().bg(theme.good));
            }

            items_row = items_row.child(item_btn);
        }
        pill = pill.child(items_row);
    }

    if selection.overflow > 0 {
        pill = pill.child(
            div()
                .id("pill-overflow")
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .h(px(24.0))
                .px(px(6.0))
                .rounded_full()
                .hover(|s| s.bg(theme.card_hover))
                .font_family("Cascadia Mono")
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.ink_muted)
                .child(format!("+{}", selection.overflow))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_expanded(true, window, cx);
                })),
        );
    }

    if show_media_wing {
        let is_playing = view.hud.media.status == MediaStatus::Playing;
        let can_pp = view.hud.media.can_play_pause;
        pill = pill
            .child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(theme.divider))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .max_w(px(166.0))
                    .child(
                        div()
                            .id("pill-media-toggle")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded_full()
                            .bg(theme.well)
                            // P2-09: True disabled state when can_play_pause == false
                            .when(can_pp, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(theme.card_hover))
                                    .on_click(cx.listener(|this, _, _w, _cx| {
                                        this.engine.control_media("play_pause");
                                    }))
                            })
                            .child(ui_icon(
                                if is_playing {
                                    UiIcon::Pause
                                } else {
                                    UiIcon::Play
                                },
                                10.5,
                                theme.ink.opacity(if can_pp { 1.0 } else { 0.35 }),
                            )),
                    )
                    // P2-02: Isolated MediaPeakView entity (110ms updates never repaint root!)
                    .child(view.pill_peak_view.clone())
                    .child(
                        div()
                            .id("pill-media-title")
                            .cursor_pointer()
                            .flex_1()
                            .min_w(px(40.0))
                            .max_w(px(110.0))
                            .truncate()
                            .px(px(3.0))
                            .py(px(2.0))
                            .rounded_full()
                            .hover(|s| s.bg(theme.card_hover))
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.ink)
                            .child(SharedString::from(view.hud.media.title.clone()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_expanded(true, window, cx);
                            })),
                    ),
            );
    }

    pill = pill.child(
        div()
            .id("pill-expand-btn")
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .w(px(24.0))
            .h(px(26.0))
            .rounded_full()
            .hover(|s| s.bg(theme.card_hover))
            .active(|s| s.bg(theme.well))
            .child(ui_icon(UiIcon::ChevronDown, 13.0, theme.ink_muted))
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_expanded(true, window, cx);
            })),
    );

    pill.into_any_element()
}

//! Expanded Precision Instrument Deck:
//! - True Windows `WindowControlArea::Drag` header (P1-01)
//! - Prefs read-only / save-error banner + scan-error banner (P0-02, P2-09)
//! - Scroll container with dedicated natural-height inner flex column & `flex_shrink_0()` on ALL cards (P1-22)
//! - Real GPUI Chinese IME `AliasEditor` + restored real-hardware block action (P1-14, P1-16)
//! - Dedicated Tracked Scanned Devices list supporting offline removal (P1-14)
//! - Stable semantic element IDs everywhere (P1-15)
//! - `ConnectionState::Unverified` independent gray badge (P1-18)
//! - Isolated `MediaPeakView` entity (P2-02)
//! - WCAG AA+ >= 5.0:1 text tokens (`good_text`, `charge_text`, `crit_text`, `warn_text`, `ext_text`, P2-07)
//! - Three-state Ghost button honoring `ghost_available` + true disabled media buttons (P2-09)

use std::time::Instant;

use gpui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Edges, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    WindowControlArea, canvas, div, img, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder, px, quad, size,
};

use crate::engine::AlertToken;
use crate::hud_state::DeckTab;
use crate::model::ScanStatus;
use crate::model::{
    AlertSeverity, ChargingState, ConnectionState, DeviceBattery, InputMode, MediaStatus,
};
use crate::prefs::ThemeMode;
use crate::telemetry_ui::{
    ALL_DEVICE_KINDS, ALL_DOCK_EDGES, HealthTier, device_health_tier, edge_label,
    format_drain_rate, format_forecast_eta, format_relative_age, format_voltage, has_current_power,
    has_meaningful_sparkline, has_stale_reading, is_live_charging, kind_label, kind_short_label,
    precision_label, scene_label,
};
use crate::ui::ecg::{
    EcgVariant, charging_ecg_backdrop, charging_hero_ecg_backdrop, hero_ecg_sweep_head_for,
};
use crate::ui::gauges::{RadialRingProps, radial_ring, sparkline};
use crate::ui::icons::{UiIcon, device_icon, ui_icon};
use crate::ui::motion::{
    apply_click_pulse_bg, charge_label_opacity, paint_segmented_tab_indicator,
};
use crate::ui::pixel_bar::{HeroFusionProps, hero_fusion_backdrop, pixel_battery_bar};
use crate::ui::theme::{GlassTheme, lerp_hsla_rgba, paint_liquid_glass_surface};
use crate::ui::{StartupAction, VoltDockView};

pub fn render_expanded_deck(
    view: &VoltDockView,
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
    now: Instant,
) -> AnyElement {
    let ghost_blend = view.motion.ghost_blend;
    let sheen = view.motion.sheen_progress(now);
    let data = &view.hud.presentation;
    let visible_devices = &data.visible;
    let hero = data.hero();
    let secondary: Vec<&DeviceBattery> = match &hero {
        Some(h) => visible_devices.iter().filter(|d| d.id != h.id).collect(),
        None => Vec::new(),
    };
    let active_alerts = &data.alerts;
    let scanned_devices = &data.scanned;
    let tracked_list = &data.tracked;
    let blocked_list = &data.blocked;

    let theme_bg = *theme;

    let ghost_available = view.hud.scene.ghost_available;
    let (ghost_label, ghost_active) = match view.hud.scene.input_mode {
        InputMode::Ghost => ("已穿透", true),
        InputMode::TemporaryInteractive => ("Alt 临显", true),
        InputMode::Interactive => ("开启穿透", false),
    };

    let mut deck = div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w(px(436.0))
        .max_h_full()
        .p(px(10.0))
        .rounded(px(22.0))
        .shadow(theme.surface_shadow(true))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    paint_liquid_glass_surface(
                        bounds,
                        px(22.0),
                        &theme_bg,
                        ghost_blend,
                        sheen,
                        window,
                    );
                },
            )
            .absolute()
            .inset_0(),
        );

    // ------------------------------------------------------------------------
    // Header (P1-01 true WindowControlArea::Drag on left + right controls)
    // ------------------------------------------------------------------------
    let header = div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .id("deck-drag-header")
                .window_control_area(WindowControlArea::Drag)
                .cursor_grab()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded(px(8.0))
                        .bg(theme.well)
                        .child(ui_icon(UiIcon::VoltLogo, 16.0, theme.good_text)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(15.0))
                                        .line_height(px(18.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.ink)
                                        .child("VoltDock"),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(6.0))
                                        .bg(theme.good_soft)
                                        .font_family("Cascadia Mono")
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        // P2-07: WCAG >= 5.0:1 text token (#056A36 on light glass!)
                                        .text_color(theme.good_text)
                                        .child("NATIVE"),
                                ),
                        )
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .text_size(px(11.0))
                                .text_color(theme.ink_subtle)
                                .truncate()
                                .child(format!(
                                    "{} 台设备 · {} · {}ms",
                                    visible_devices.len(),
                                    scene_label(view.hud.scene.scene),
                                    view.hud.scan_duration_ms
                                )),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .id("btn-refresh")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded(px(8.0))
                        .bg(apply_click_pulse_bg(
                            gpui::transparent_black(),
                            theme.charge,
                            view.motion.click_pulse_strength("btn-refresh", now),
                        ))
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.well))
                        .child(ui_icon(
                            UiIcon::Refresh,
                            14.0,
                            if view.hud.scan_status == ScanStatus::Scanning {
                                theme.charge_text
                            } else {
                                theme.ink_muted
                            },
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.refresh_now(window, cx);
                        })),
                )
                .child(
                    div()
                        .id("btn-ghost")
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(apply_click_pulse_bg(
                            if ghost_active {
                                theme.charge_soft
                            } else {
                                gpui::transparent_black()
                            },
                            theme.charge,
                            view.motion.click_pulse_strength("btn-ghost", now),
                        ))
                        .when(ghost_available, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.well))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_ghost(window, cx);
                                }))
                        })
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if !ghost_available {
                            theme.ink_subtle.opacity(0.45)
                        } else if ghost_active {
                            theme.charge_text
                        } else {
                            theme.ink_muted
                        })
                        .child(if ghost_available {
                            ghost_label
                        } else {
                            "穿透不可用"
                        }),
                )
                .child(
                    div()
                        .id("btn-collapse")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded(px(8.0))
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.well))
                        .child(ui_icon(UiIcon::ChevronUp, 14.0, theme.ink_muted))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_expanded(false, window, cx);
                        })),
                ),
        );

    deck = deck.child(header);

    // ------------------------------------------------------------------------
    // Apple Liquid Glass Segmented Tab Bar (设备总览 / 设备管理 / 偏好设置)
    // Smooth 60fps sliding capsule indicator + tactile click pulse!
    // ------------------------------------------------------------------------
    let diag_badge = scanned_devices.len() + tracked_list.len();
    let tab_indicator = view.motion.tab_indicator;
    let theme_tabs = *theme;
    let tab_specs: [(DeckTab, String); 3] = [
        (DeckTab::Overview, "设备总览".to_string()),
        (
            DeckTab::Devices,
            if diag_badge == 0 {
                "设备管理".to_string()
            } else {
                format!("设备管理 ({diag_badge})")
            },
        ),
        (DeckTab::Settings, "偏好设置".to_string()),
    ];

    let tab_bar = div()
        .relative()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .h(px(32.0))
        .p(px(2.5))
        .rounded(px(12.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.divider)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    paint_segmented_tab_indicator(bounds, tab_indicator, 3, &theme_tabs, window);
                },
            )
            .absolute()
            .inset_0(),
        )
        .children(tab_specs.into_iter().map(|(tab, label)| {
            let active = view.hud.deck_tab == tab;
            let tab_id = format!("deck-tab-{}", tab.index());
            let pulse = view.motion.click_pulse_strength(&tab_id, now);
            div()
                .id(SharedString::from(tab_id))
                .cursor_pointer()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.5))
                .bg(apply_click_pulse_bg(
                    gpui::transparent_black(),
                    theme.charge,
                    pulse,
                ))
                .hover(|s| {
                    if active {
                        s
                    } else {
                        s.bg(theme.card_hover.opacity(0.45))
                    }
                })
                .text_size(px(12.0))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(if active { theme.ink } else { theme.ink_muted })
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_deck_tab(tab, window, cx);
                }))
        }));

    deck = deck.child(tab_bar);

    // ------------------------------------------------------------------------
    // AlertToast (versioned AlertToken + stable ID, P1-08 / P1-15)
    // ------------------------------------------------------------------------
    if let Some(top) = active_alerts.first() {
        let is_urgent = matches!(
            top.severity,
            AlertSeverity::Critical | AlertSeverity::Urgent
        );
        let extra = active_alerts.len().saturating_sub(1);
        let alert_bg = if is_urgent {
            theme.crit_soft
        } else {
            theme.warn_soft
        };
        let alert_border = if is_urgent { theme.crit } else { theme.warn };
        let alert_text = if is_urgent {
            theme.crit_text
        } else {
            theme.warn_text
        };
        let token_snooze = AlertToken::from(top);
        let token_dismiss = AlertToken::from(top);
        let snooze_id = SharedString::from(format!(
            "toast-snooze-{}-{:?}-{}",
            top.device_id, top.severity, top.triggered_at_ms
        ));
        let dismiss_id = SharedString::from(format!(
            "toast-dismiss-{}-{:?}-{}",
            top.device_id, top.severity, top.triggered_at_ms
        ));

        let suffix = if extra > 0 {
            format!("{}% · 另有 {} 台", top.percent, extra)
        } else if top.severity == AlertSeverity::Critical {
            format!("{}% · 立即充电", top.percent)
        } else {
            format!("{}% · 建议充电", top.percent)
        };

        deck = deck.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(12.0))
                .bg(alert_bg)
                .border_1()
                .border_color(alert_border.opacity(0.65))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .min_w(px(0.0))
                        .flex_1()
                        .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(alert_border))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .child(SharedString::from(top.device_name.clone())),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family("Cascadia Mono")
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(alert_text)
                                .child(suffix),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id(snooze_id)
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(2.5))
                                .rounded(px(6.0))
                                .bg(theme.well)
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.card))
                                .text_size(px(11.0))
                                .text_color(theme.ink_muted)
                                .child("30 分钟后提醒")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.snooze_alert(&token_snooze, 30, window, cx);
                                })),
                        )
                        .child(
                            div()
                                .id(dismiss_id)
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(2.5))
                                .rounded(px(6.0))
                                .bg(theme.card)
                                .border_1()
                                .border_color(theme.hairline)
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.well))
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .child("知道了")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.dismiss_alert(&token_dismiss, window, cx);
                                })),
                        ),
                ),
        );
    }

    // ------------------------------------------------------------------------
    // Mutually-Exclusive Tab Body inside Scroll Viewport (`flex_shrink_0()` on ALL items, P1-22)
    // Paint-only fade: never reflow or truncate content when changing tabs.
    let mut inner_content = div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(8.0))
        .w_full()
        .opacity(view.motion.tab_content_opacity(now));

    // 6-Second Inline Block-Undo Banner + Visible Error Banners (P0-02 / P2-09)
    // ------------------------------------------------------------------------
    if let Some(undo) = view.hud.active_blocked_undo(now) {
        let undo_pulse = view.motion.click_pulse_strength("undo-block-btn", now);
        inner_content = inner_content.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(12.0))
                .bg(theme.well)
                .border_1()
                .border_color(theme.divider)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(theme.ink)
                        .child(format!("已屏蔽「{}」", undo.name)),
                )
                .child(
                    div()
                        .id("undo-block-btn")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(6.0))
                        .bg(apply_click_pulse_bg(
                            theme.charge_soft,
                            theme.charge,
                            undo_pulse,
                        ))
                        .hover(|s| s.bg(theme.charge.opacity(0.32)))
                        .active(|s| s.bg(theme.card))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.charge_text)
                        .child("撤销")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.undo_last_block(window, cx);
                        })),
                ),
        );
    }

    if let Some(ref err) = view.hud.prefs_error {
        inner_content = inner_content.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(12.0))
                .bg(theme.warn_soft)
                .border_1()
                .border_color(theme.warn.opacity(0.65))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(11.0))
                        .text_color(theme.warn_text)
                        .child(SharedString::from(err.clone())),
                )
                .child(
                    div()
                        .id("prefs-retry-save")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(6.0))
                        .bg(theme.card)
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.well))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.ink)
                        .child(view.hud.prefs_read_only.map_or("重试保存", |r| r.action()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.retry_persist_preferences(window, cx);
                        })),
                ),
        );
    }

    if let ScanStatus::Failed(ref scan_err) = view.hud.scan_status
        && (view.hud.deck_tab != DeckTab::Overview || hero.is_some())
    {
        inner_content = inner_content.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(12.0))
                .bg(theme.crit_soft)
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(theme.crit_text)
                        .child(format!("扫描提示：{scan_err}")),
                )
                .child(
                    div()
                        .id("scan-err-retry")
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(6.0))
                        .bg(theme.card)
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.well))
                        .text_size(px(11.0))
                        .text_color(theme.ink)
                        .child("重试")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.refresh_now(window, cx);
                        })),
                ),
        );
    }

    match view.hud.deck_tab {
        DeckTab::Overview => {
            if let Some(hero_dev) = hero {
                inner_content =
                    inner_content.child(render_hero_gauge(view, hero_dev, theme, cx, now));
                if !secondary.is_empty() {
                    let mut rows = div().flex_shrink_0().flex().flex_col().gap(px(6.0));
                    for (idx, dev) in secondary.iter().enumerate() {
                        rows = rows.child(render_device_row(view, dev, idx + 1, theme, cx));
                    }
                    inner_content = inner_content.child(rows);
                }
            } else {
                inner_content = inner_content.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .py(px(14.0))
                        .rounded(px(12.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(theme.hairline)
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .child(view.hud.scan_status.empty_deck_label()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(
                                    if matches!(view.hud.scan_status, ScanStatus::Failed(_)) {
                                        theme.crit_text
                                    } else {
                                        theme.ink_muted
                                    },
                                )
                                .max_w_full()
                                .truncate()
                                .child(SharedString::from(match &view.hud.scan_status {
                                    ScanStatus::Scanning => {
                                        "正在检查无线接收器、蓝牙和本机电池。".to_string()
                                    }
                                    ScanStatus::Failed(error) => error.clone(),
                                    ScanStatus::Ready => {
                                        "请唤醒外设并检查连接，或在设备管理中查看扫描结果。"
                                            .to_string()
                                    }
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .mt(px(4.0))
                                .child(
                                    div()
                                        .id("empty-rescan")
                                        .cursor_pointer()
                                        .px(px(12.0))
                                        .py(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(theme.card)
                                        .border_1()
                                        .border_color(theme.divider)
                                        .hover(|s| s.bg(theme.card_hover))
                                        .active(|s| s.bg(theme.well))
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.ink)
                                        .child(if view.hud.scan_status == ScanStatus::Scanning {
                                            "扫描中…"
                                        } else {
                                            "重新扫描"
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.refresh_now(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("empty-open-diag")
                                        .cursor_pointer()
                                        .px(px(12.0))
                                        .py(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(theme.charge_soft)
                                        .hover(|s| s.bg(theme.charge.opacity(0.32)))
                                        .active(|s| s.bg(theme.well))
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.charge_text)
                                        .child(if scanned_devices.is_empty() {
                                            "设备管理".to_string()
                                        } else {
                                            format!("设备管理 ({})", scanned_devices.len())
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.set_deck_tab(DeckTab::Devices, window, cx);
                                        })),
                                ),
                        ),
                );
            }

            if view.hud.show_deck_media_bar() {
                inner_content = inner_content.child(render_media_bar(view, theme, cx));
            }
        }
        DeckTab::Devices => {
            inner_content = inner_content.child(render_diagnostics_drawer(
                view,
                scanned_devices,
                tracked_list,
                blocked_list,
                theme,
                cx,
            ));
        }
        DeckTab::Settings => {
            inner_content = inner_content.child(render_settings_panel(view, theme, cx, now));
        }
    }

    let scroll_area = div()
        .id(("deck-scroll-area", view.hud.deck_tab.index()))
        .track_scroll(&view.scroll_handles[view.hud.deck_tab.index()])
        .flex()
        .flex_col()
        .flex_shrink(1.0)
        .min_h(px(0.0))
        .overflow_y_scroll()
        .child(inner_content);

    deck = deck.child(scroll_area);
    deck.into_any_element()
}

fn render_hero_gauge(
    view: &VoltDockView,
    device: &DeviceBattery,
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
    now: Instant,
) -> AnyElement {
    let d = device;
    let pinned_now = view
        .hud
        .prefs
        .overrides
        .get(&device.id)
        .is_some_and(|o| o.pinned);
    let live_chg = is_live_charging(d);
    let charge_mix = view.motion.hero_charge_mix(now);
    let display_chg = charge_mix >= 0.5;
    let tier = device_health_tier(d, view.hud.prefs.low_threshold);
    let base_stroke = if d.telemetry_unavailable || tier == HealthTier::Sleep {
        theme.health_color(tier)
    } else {
        theme.tier_battery_color(d.percent)
    };
    let stroke = if d.telemetry_unavailable || tier == HealthTier::Sleep {
        base_stroke
    } else {
        lerp_hsla_rgba(base_stroke, theme.charge, charge_mix)
    };
    let base_soft = if tier == HealthTier::Charge {
        base_stroke.opacity(0.16)
    } else {
        theme.health_soft(tier)
    };
    let accent = stroke;
    let soft = lerp_hsla_rgba(base_soft, theme.charge_soft, charge_mix);
    let dimmed = !has_current_power(d);
    let stale = has_stale_reading(d);
    let sleep_age = if d.connection == ConnectionState::Sleeping {
        Some(format_relative_age(
            d.observed_at_ms,
            view.hud.updated_at_ms,
        ))
    } else {
        None
    };
    let regime_ms = if d.regime_active_ms > 0 {
        d.regime_active_ms
    } else if let (Some(first), Some(last)) = (d.history.first(), d.history.last()) {
        last.ts_ms.saturating_sub(first.ts_ms)
    } else {
        0
    };
    let eta_text = if d.connection == ConnectionState::Sleeping {
        "休眠保持中 · 唤醒后更新".to_string()
    } else if stale {
        format!(
            "上次更新 · {}",
            format_relative_age(d.observed_at_ms, view.hud.updated_at_ms)
        )
    } else if d.telemetry_unavailable {
        if live_chg {
            "充电中 · 暂无实时电量".to_string()
        } else if d.connection == ConnectionState::Disconnected {
            "已离线 · 未检测到连接".to_string()
        } else {
            "暂无电量数据".to_string()
        }
    } else {
        format_forecast_eta(
            d.forecast_eta_minutes.or(d.eta_minutes),
            if d.forecast_eta_minutes.is_some() {
                d.forecast_source
            } else if d.eta_minutes.is_some() {
                crate::model::ForecastSource::Live
            } else {
                crate::model::ForecastSource::None
            },
            d.charging,
            d.precision,
            d.connection,
            d.percent,
            regime_ms,
        )
    };
    let drain_text = format_drain_rate(d.drain_rate_per_hour.or(d.forecast_rate_per_hour));
    let volt_text = format_voltage(d.voltage_mv);
    let anim = view.anim_secs();
    let editing = view.hud.editing_device_id.as_deref() == Some(d.id.as_str());

    let dev_id_pin = d.id.clone();
    let dev_id_edit = d.id.clone();
    let dev_name_edit = d.name.clone();
    let dev_kind_edit = d.kind;
    let dev_block = d.clone();
    let is_tracked = view.hud.is_scanned_added(&d.id);
    let dev_remove_id = d.id.clone();

    let mut card = div()
        .flex_shrink_0()
        .relative()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .px(px(13.0))
        .pt(px(12.0))
        .pb(px(22.0))
        .rounded(px(12.0))
        .bg(linear_gradient(
            155.0,
            linear_color_stop(theme.hero_top, 0.0),
            linear_color_stop(theme.hero_bottom, 1.0),
        ))
        .border_1()
        .border_color(lerp_hsla_rgba(
            theme.hairline,
            theme.charge.opacity(0.45),
            charge_mix,
        ))
        .overflow_hidden();

    // Fusion Liquid-Glass Optical Backdrop (liquid fill + meniscus prism + bottom 3-row aurora dot field + ECG resonance)
    card = card.child(hero_fusion_backdrop(
        HeroFusionProps {
            percent: (!d.telemetry_unavailable).then_some(d.percent),
            low_threshold: view.hud.prefs.low_threshold,
            charge_mix,
            sleeping: dimmed,
            anim_secs: anim,
        },
        theme,
    ));

    // Bio-Sync Ultimate sweeping Pixel-ECG (adaptive rhythm + phosphor decay + wet/dry phase shift!)
    let hero_pct_opt = (!d.telemetry_unavailable).then_some(d.percent);
    let (_, hero_qrs_exc) = if charge_mix > 0.005 {
        hero_ecg_sweep_head_for(hero_pct_opt, anim, 0.0)
    } else {
        (0.0, 0.0)
    };
    if charge_mix > 0.005 {
        card = card.child(charging_hero_ecg_backdrop(
            hero_pct_opt,
            anim,
            charge_mix,
            theme,
        ));
    }

    // Top row: 56px Radial Dial + Info + 28px Big Readout
    let top_row = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .min_w(px(0.0))
                .flex_1()
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(56.0))
                        .h(px(56.0))
                        .flex_shrink_0()
                        .child(radial_ring(RadialRingProps {
                            size_px: 56.0,
                            radius: 23.0,
                            track_width: 4.0,
                            stroke_width: 4.2,
                            percent: if d.telemetry_unavailable {
                                0.0
                            } else {
                                view.motion.hero_ring_pct.clamp(0.0, 100.0)
                            },
                            unavailable: d.telemetry_unavailable,
                            sleeping: dimmed,
                            live_charging: live_chg,
                            stroke_color: stroke,
                            track_color: theme.well,
                            charge_bright: theme.charge_bright,
                            ecg_accent: theme.ecg_peak,
                            good_color: theme.good,
                            heartbeat_excitation: hero_qrs_exc * charge_mix,
                            anim_secs: anim,
                            phase_offset: 0.0,
                            burst_progress: view.burst_progress(&d.id),
                            full_flash_progress: view.full_flash_progress(&d.id),
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(36.0))
                                .h(px(36.0))
                                .rounded_full()
                                .bg(soft)
                                .child(device_icon(d.kind, 18.0, accent)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(15.0))
                                        .line_height(px(18.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.ink)
                                        .child(SharedString::from(d.name.clone())),
                                )
                                .when(d.is_active_audio_output, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(6.0))
                                            .bg(theme.good_soft)
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.good_text)
                                            .child("音频输出"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(5.0))
                                .mt(px(4.0))
                                .text_size(px(11.0))
                                .text_color(theme.ink_muted)
                                .child(kind_label(d.kind))
                                .child(
                                    div()
                                        .px(px(5.5))
                                        .py(px(1.0))
                                        .rounded(px(6.0))
                                        .bg(theme.well)
                                        .font_family("Cascadia Mono")
                                        .text_size(px(11.0))
                                        .child(SharedString::from(d.protocol_label.clone())),
                                )
                                .child(
                                    div()
                                        .px(px(5.5))
                                        .py(px(1.0))
                                        .rounded(px(6.0))
                                        .bg(theme.well)
                                        .text_size(px(11.0))
                                        .child(if stale {
                                            "缓存"
                                        } else {
                                            precision_label(d.precision)
                                        }),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_end()
                .flex_shrink_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .text_size(px(28.0))
                                .line_height(px(28.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(if stale {
                                    theme.ink_muted
                                } else if matches!(tier, HealthTier::Crit | HealthTier::Warn) {
                                    theme.health_text_color(tier)
                                } else {
                                    theme.ink
                                })
                                .child(if d.telemetry_unavailable {
                                    "--".to_string()
                                } else {
                                    format!("{}", d.percent)
                                }),
                        )
                        .when(!d.telemetry_unavailable, |el| {
                            el.child(
                                div()
                                    .font_family("Cascadia Mono")
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.ink_muted)
                                    .child("%"),
                            )
                        }),
                )
                .child(div().opacity(charge_label_opacity(charge_mix)).child(
                    render_hero_status_badge(
                        d,
                        display_chg,
                        sleep_age.as_deref(),
                        volt_text,
                        theme,
                    ),
                )),
        );

    card = card.child(top_row);

    // TWS Multi-Cell Sub-Batteries
    if let Some(subs) = &d.sub_batteries
        && !subs.is_empty()
    {
        card = card.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .children(subs.iter().map(|cell| {
                    let chg = !dimmed && cell.charging == ChargingState::Charging;
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(theme.well)
                        .font_family("Cascadia Mono")
                        .text_size(px(11.0))
                        .child(
                            div()
                                .text_color(theme.ink_subtle)
                                .child(SharedString::from(cell.label.clone())),
                        )
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if chg { theme.charge_text } else { theme.ink })
                                .child(format!("{}%", cell.percent)),
                        )
                        .when(chg, |el| {
                            el.child(ui_icon(UiIcon::Bolt, 9.0, theme.charge_text))
                        })
                })),
        );
    }

    // Bottom Strip: Meaningful Sparkline + ETA/Drain Rate + Framed Pin & Edit Controls
    let bottom_row = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .min_w(px(0.0))
                .flex_1()
                .when(
                    !d.telemetry_unavailable && has_meaningful_sparkline(&d.history),
                    |el| el.child(sparkline(d.history.clone(), stroke, 82.0, 20.0)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.ink_muted)
                                .child(SharedString::from(eta_text))
                                .when_some(
                                    if d.telemetry_unavailable || stale {
                                        None
                                    } else {
                                        drain_text
                                    },
                                    |el, dr| {
                                        el.child(
                                            div()
                                                .font_family("Cascadia Mono")
                                                .text_size(px(11.0))
                                                .text_color(theme.ink_subtle)
                                                .child(format!("({dr})")),
                                        )
                                    },
                                ),
                        )
                        .when_some(d.source_note.clone(), |el, note| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(theme.ink_subtle)
                                    .child(SharedString::from(note)),
                            )
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .id(SharedString::from(format!("hero-pin-{}", d.id)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(26.0))
                        .px(px(9.0))
                        .rounded(px(6.0))
                        .bg(apply_click_pulse_bg(
                            if pinned_now {
                                theme.charge_soft
                            } else {
                                theme.well
                            },
                            theme.charge,
                            view.motion.click_pulse_strength("hero-pin", now),
                        ))
                        .border_1()
                        .border_color(if pinned_now {
                            theme.charge.opacity(0.45)
                        } else {
                            theme.divider
                        })
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.card))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if pinned_now {
                            theme.charge_text
                        } else {
                            theme.ink_muted
                        })
                        .child(if pinned_now { "已固定" } else { "固定" })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_pin(&dev_id_pin, window, cx);
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("hero-edit-{}", d.id)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .bg(if editing {
                            theme.charge_soft
                        } else {
                            theme.well
                        })
                        .border_1()
                        .border_color(if editing {
                            theme.charge.opacity(0.45)
                        } else {
                            theme.divider
                        })
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.card))
                        .child(ui_icon(
                            UiIcon::Edit,
                            13.0,
                            if editing {
                                theme.charge_text
                            } else {
                                theme.ink_muted
                            },
                        ))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_edit_device(
                                &dev_id_edit,
                                &dev_name_edit,
                                dev_kind_edit,
                                window,
                                cx,
                            );
                        })),
                ),
        );

    card = card.child(bottom_row);

    // P1-14 + P1-16: Real GPUI Chinese IME AliasEditor + Kind picker + Real hardware Block / Remove action!
    if editing {
        card = card.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(theme.well)
                .border_1()
                .border_color(theme.charge.opacity(0.55))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(view.alias_editor.clone())
                        .child(
                            div()
                                .id("edit-save")
                                .cursor_pointer()
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(theme.charge_soft)
                                .hover(|s| s.bg(theme.charge.opacity(0.32)))
                                .active(|s| s.bg(theme.card))
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.charge_text)
                                .child("保存")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.commit_device_edit(window, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("edit-cancel")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(theme.card)
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.well))
                                .text_size(px(11.0))
                                .text_color(theme.ink_muted)
                                .child("取消")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_device_edit(window, cx);
                                })),
                        ),
                )
                .child(div().flex().flex_row().flex_wrap().gap(px(4.0)).children(
                    ALL_DEVICE_KINDS.iter().map(|&k| {
                        let selected = view.hud.kind_draft == k;
                        div()
                            .id(SharedString::from(format!("kind-opt-{k:?}")))
                            .cursor_pointer()
                            .px(px(6.5))
                            .py(px(2.5))
                            .rounded(px(6.0))
                            .bg(if selected {
                                theme.charge_soft
                            } else {
                                theme.card
                            })
                            .hover(|s| s.bg(theme.card_hover))
                            .text_size(px(11.0))
                            .text_color(if selected {
                                theme.charge_text
                            } else {
                                theme.ink_muted
                            })
                            .child(kind_short_label(k))
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.hud.kind_draft = k;
                                cx.notify();
                            }))
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .pt(px(5.0))
                        .border_t_1()
                        .border_color(theme.divider)
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.ink_subtle)
                                .child("支持拼音输入法、Ctrl+C/V/Z"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .when(is_tracked, |el| {
                                    el.child(
                                        div()
                                            .id("hero-remove-tracked")
                                            .cursor_pointer()
                                            .px(px(7.5))
                                            .py(px(2.5))
                                            .rounded(px(6.0))
                                            .bg(theme.warn_soft)
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.warn_text)
                                            .child("移除追踪")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.remove_scanned_device(
                                                    &dev_remove_id,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("hero-block-live")
                                        .cursor_pointer()
                                        .px(px(7.5))
                                        .py(px(2.5))
                                        .rounded(px(6.0))
                                        .bg(theme.crit_soft)
                                        .hover(|s| s.bg(theme.crit.opacity(0.30)))
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.crit_text)
                                        .child("屏蔽此设备")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.block_live_device(&dev_block, window, cx);
                                        })),
                                ),
                        ),
                ),
        );
    }

    card.into_any_element()
}

fn render_hero_status_badge(
    d: &DeviceBattery,
    live_chg: bool,
    sleep_age: Option<&str>,
    volt_text: Option<String>,
    theme: &GlassTheme,
) -> AnyElement {
    if live_chg {
        div()
            .mt(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0))
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(6.0))
            .bg(theme.charge_soft)
            .child(ui_icon(UiIcon::Bolt, 9.5, theme.charge_text))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.charge_text)
                    .child("正在充电"),
            )
            .into_any_element()
    } else if d.connection == ConnectionState::Disconnected {
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .text_color(theme.ink_subtle)
            .child("已离线")
            .into_any_element()
    } else if d.connection == ConnectionState::Unverified {
        // P1-18: Explicit muted badge for Bluetooth Unverified state (never "在线使用中" or "满电待机"!)
        div()
            .mt(px(4.0))
            .px(px(6.0))
            .py(px(1.5))
            .rounded(px(6.0))
            .bg(theme.well)
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme.ink_subtle)
            .child("连接未确认")
            .into_any_element()
    } else if d.telemetry_unavailable {
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .text_color(theme.ink_subtle)
            .child("暂无电量数据")
            .into_any_element()
    } else if let Some(age) = sleep_age {
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .text_color(theme.ink_subtle)
            .child(format!("休眠 · {age}"))
            .into_any_element()
    } else if has_stale_reading(d) {
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .text_color(theme.ink_subtle)
            .child("上次读数")
            .into_any_element()
    } else if d.charging == ChargingState::ExternalPower {
        div()
            .mt(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0))
            .child(ui_icon(UiIcon::Plug, 11.0, theme.ext_text))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.ext_text)
                    .child("外接供电"),
            )
            .into_any_element()
    } else if d.charging == ChargingState::Full || d.percent >= 100 {
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            // P2-07: WCAG >= 5.9:1 deep emerald on light glass!
            .text_color(theme.good_text)
            .child("满电待机")
            .into_any_element()
    } else if let Some(v) = volt_text {
        div()
            .mt(px(4.0))
            .font_family("Cascadia Mono")
            .text_size(px(11.0))
            .text_color(theme.ink_subtle)
            .child(v)
            .into_any_element()
    } else {
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .text_color(theme.ink_subtle)
            .child("在线使用中")
            .into_any_element()
    }
}

fn render_device_row(
    view: &VoltDockView,
    device: &DeviceBattery,
    shimmer_idx: usize,
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
) -> AnyElement {
    let d = device;
    let pinned_now = view
        .hud
        .prefs
        .overrides
        .get(&device.id)
        .is_some_and(|o| o.pinned);
    let live_chg = is_live_charging(d);
    let tier = device_health_tier(d, view.hud.prefs.low_threshold);
    let accent = theme.health_color(tier);
    let soft = theme.health_soft(tier);
    let dimmed = !has_current_power(d);
    let sleep_age = if d.connection == ConnectionState::Sleeping {
        Some(format_relative_age(
            d.observed_at_ms,
            view.hud.updated_at_ms,
        ))
    } else {
        None
    };
    let phase_off = (shimmer_idx as f32 * 0.45) % 1.95;
    let anim = view.anim_secs();
    let dev_id = d.id.clone();

    let subtitle = if d.connection == ConnectionState::Disconnected {
        "已离线".to_string()
    } else if d.connection == ConnectionState::Unverified {
        "连接未确认".to_string()
    } else if d.telemetry_unavailable && live_chg {
        "充电中".to_string()
    } else if d.telemetry_unavailable {
        "暂无电量数据".to_string()
    } else if let Some(age) = sleep_age {
        format!("休眠 {age}")
    } else if has_stale_reading(d) {
        format!(
            "上次读数 · {}",
            format_relative_age(d.observed_at_ms, view.hud.updated_at_ms)
        )
    } else if live_chg {
        "充电中".to_string()
    } else if d.charging == ChargingState::ExternalPower {
        "外接供电".to_string()
    } else if let Some(subs) = &d.sub_batteries
        && !subs.is_empty()
    {
        subs.iter()
            .map(|c| format!("{} {}%", c.label, c.percent))
            .collect::<Vec<_>>()
            .join(" · ")
    } else {
        precision_label(d.precision).to_string()
    };

    let row_id = format!("dev-row-{}", d.id);
    let mut row = div()
        .flex_shrink_0()
        // P1-15: Stable device ID
        .id(SharedString::from(row_id))
        .cursor_pointer()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(9.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(12.0))
        .bg(theme.card)
        .border_1()
        .border_color(if live_chg {
            theme.charge.opacity(0.35)
        } else {
            theme.divider
        })
        .hover(|s| s.bg(theme.card_hover))
        .active(|s| s.bg(theme.well))
        .overflow_hidden()
        .on_click(cx.listener(move |this, _, window, cx| {
            // P1-17: Always route through focus transition so hidden editors close cleanly!
            this.set_focused_device(Some(dev_id.clone()), window, cx);
        }));

    if live_chg {
        row = row.child(charging_ecg_backdrop(
            EcgVariant::Row,
            anim,
            phase_off,
            theme,
        ));
    }

    row = row
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(32.0))
                .h(px(32.0))
                .rounded(px(8.0))
                .bg(soft)
                .flex_shrink_0()
                .child(device_icon(
                    d.kind,
                    16.0,
                    accent.opacity(if dimmed { 0.65 } else { 1.0 }),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .child(SharedString::from(d.name.clone())),
                        )
                        .when(d.is_active_audio_output, |el| {
                            el.child(div().w(px(5.5)).h(px(5.5)).rounded_full().bg(theme.good))
                        })
                        .when(pinned_now, |el| {
                            el.child(div().w(px(5.5)).h(px(5.5)).rounded_full().bg(theme.charge))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .mt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(theme.ink_subtle)
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .flex_shrink_0()
                                .child(SharedString::from(d.protocol_label.clone())),
                        )
                        .child("·")
                        .when(live_chg, |el| {
                            el.child(ui_icon(UiIcon::Bolt, 9.0, theme.charge_text))
                        })
                        .child(
                            div()
                                .truncate()
                                .text_color(if live_chg {
                                    theme.charge_text
                                } else if d.charging == ChargingState::ExternalPower && !dimmed {
                                    theme.ext_text
                                } else {
                                    theme.ink_subtle
                                })
                                .child(subtitle),
                        ),
                ),
        )
        .child(div().w(px(72.0)).flex_shrink_0().child(pixel_battery_bar(
            (!d.telemetry_unavailable).then_some(d.percent),
            live_chg,
            dimmed,
            anim,
            phase_off,
            theme,
        )))
        .child(
            div()
                .w(px(40.0))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .font_family("Cascadia Mono")
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(
                    if matches!(tier, HealthTier::Crit | HealthTier::Warn) {
                        theme.health_text_color(tier)
                    } else {
                        theme.ink
                    }
                    .opacity(if dimmed { 0.78 } else { 1.0 }),
                )
                .child(if d.telemetry_unavailable {
                    "--".to_string()
                } else {
                    format!("{}%", d.percent)
                }),
        );

    row.into_any_element()
}

fn render_media_bar(
    view: &VoltDockView,
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
) -> AnyElement {
    let playing = view.hud.media.status == MediaStatus::Playing;
    let can_prev = view.hud.media.can_prev;
    let can_pp = view.hud.media.can_play_pause;
    let can_next = view.hud.media.can_next;

    let subtitle = {
        let base = if !view.hud.media.artist.is_empty() {
            view.hud.media.artist.clone()
        } else {
            view.hud.media.app_id.clone()
        };
        if let Some(out) = &view.hud.media.active_output_name {
            format!("{base} · {out}")
        } else {
            base
        }
    };

    let thumb: AnyElement = if let Some(art) = &view.media_art {
        img(art.clone())
            .w(px(36.0))
            .h(px(36.0))
            .rounded(px(8.0))
            .object_fit(ObjectFit::Cover)
            .flex_shrink_0()
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .justify_center()
            .w(px(36.0))
            .h(px(36.0))
            .rounded(px(8.0))
            .bg(theme.well)
            .flex_shrink_0()
            .child(ui_icon(UiIcon::MusicNote, 16.0, theme.charge_text))
            .into_any_element()
    };

    div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(9.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(12.0))
        .bg(theme.card)
        .border_1()
        .border_color(theme.divider)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .min_w(px(0.0))
                .flex_1()
                .child(thumb)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.ink)
                                        .child(SharedString::from(view.hud.media.title.clone())),
                                )
                                // P2-02: Isolated MediaPeakView entity
                                .child(view.deck_peak_view.clone()),
                        )
                        .child(
                            div()
                                .mt(px(2.0))
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme.ink_subtle)
                                .child(SharedString::from(subtitle)),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(3.0))
                .flex_shrink_0()
                .child(
                    div()
                        .id("media-prev")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .when(can_prev, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.card_hover))
                                .on_click(cx.listener(|this, _, _w, _cx| {
                                    this.engine.control_media("prev");
                                }))
                        })
                        .child(ui_icon(
                            UiIcon::Prev,
                            12.0,
                            theme.ink.opacity(if can_prev { 0.9 } else { 0.30 }),
                        )),
                )
                .child(
                    div()
                        .id("media-play-pause")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded_full()
                        .bg(theme.well)
                        .when(can_pp, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.card_hover))
                                .on_click(cx.listener(|this, _, _w, _cx| {
                                    this.engine.control_media("play_pause");
                                }))
                        })
                        .child(ui_icon(
                            if playing { UiIcon::Pause } else { UiIcon::Play },
                            11.5,
                            theme.ink.opacity(if can_pp { 1.0 } else { 0.30 }),
                        )),
                )
                .child(
                    div()
                        .id("media-next")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .when(can_next, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.card_hover))
                                .on_click(cx.listener(|this, _, _w, _cx| {
                                    this.engine.control_media("next");
                                }))
                        })
                        .child(ui_icon(
                            UiIcon::Next,
                            12.0,
                            theme.ink.opacity(if can_next { 0.9 } else { 0.30 }),
                        )),
                ),
        )
        .into_any_element()
}

fn render_diagnostics_drawer(
    view: &VoltDockView,
    scanned: &[crate::model::UnrecognizedDevice],
    tracked: &[crate::prefs::TrackedScannedDevice],
    blocked: &[crate::prefs::BlockedDeviceRecord],
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
) -> AnyElement {
    let mut panel = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(11.0))
        .rounded(px(12.0))
        .bg(theme.card)
        .border_1()
        .border_color(theme.hairline)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .child("设备管理与扫描"),
                        )
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .text_size(px(11.0))
                                .text_color(theme.ink_subtle)
                                .child(format!(
                                    "{} · {}ms",
                                    scene_label(view.hud.scene.scene),
                                    view.hud.scan_duration_ms
                                )),
                        ),
                )
                .child(
                    div()
                        .id("diag-rescan")
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(theme.divider)
                        .hover(|s| s.bg(theme.card_hover))
                        .active(|s| s.bg(theme.card))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.ink)
                        .child(if view.hud.scan_status == ScanStatus::Scanning {
                            "扫描中…"
                        } else {
                            "重新扫描"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.refresh_now(window, cx);
                        })),
                ),
        );

    if scanned.is_empty() {
        panel = panel.child(
            div()
                .text_size(px(12.0))
                .text_color(theme.ink_subtle)
                .child(match view.hud.scan_status {
                    ScanStatus::Scanning => "正在查找已连接的外设…",
                    ScanStatus::Failed(_) => "扫描未完成，请检查设备连接后重试。",
                    ScanStatus::Ready => "暂无待处理的新外设。已连接且支持 HFP / BLE GATT 的设备会自动接入，手机已过滤。",
                }),
        );
    } else {
        for dev in scanned {
            let added = view.hud.is_scanned_added(&dev.id);
            let dev_add = dev.clone();
            let dev_blk = dev.clone();
            let rem_id = dev.id.clone();

            panel = panel.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.0))
                    .px(px(9.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(theme.well)
                    .child(
                        div()
                            .mt(px(2.0))
                            .child(device_icon(dev.kind, 14.0, theme.ink_muted)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.ink)
                                            .child(SharedString::from(dev.name.clone())),
                                    )
                                    .when_some(dev.vid_pid.clone(), |el, vp| {
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .rounded(px(6.0))
                                                .bg(theme.card)
                                                .font_family("Cascadia Mono")
                                                .text_size(px(11.0))
                                                .text_color(theme.ink_subtle)
                                                .child(SharedString::from(vp)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .mt(px(2.0))
                                    .text_size(px(11.0))
                                    .text_color(theme.ink_subtle)
                                    .child(SharedString::from(dev.reason.clone())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .mt(px(5.0))
                                    .when(added, |el| {
                                        el.child(
                                            div()
                                                // P1-15: Stable device ID
                                                .id(SharedString::from(format!(
                                                    "diag-rem-{}",
                                                    dev.id
                                                )))
                                                .cursor_pointer()
                                                .px(px(7.5))
                                                .py(px(2.0))
                                                .rounded(px(6.0))
                                                .bg(theme.good_soft)
                                                .text_size(px(11.0))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.good_text)
                                                .child("已追踪 · 移除")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.remove_scanned_device(
                                                            &rem_id, window, cx,
                                                        );
                                                    },
                                                )),
                                        )
                                    })
                                    .when(!added && dev.transport_label != "USB Receiver", |el| {
                                        el.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "diag-add-{}",
                                                    dev.id
                                                )))
                                                .cursor_pointer()
                                                .px(px(7.5))
                                                .py(px(2.0))
                                                .rounded(px(6.0))
                                                .bg(theme.charge_soft)
                                                .text_size(px(11.0))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.charge_text)
                                                .child("添加追踪")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.add_scanned_device(
                                                            &dev_add, window, cx,
                                                        );
                                                    },
                                                )),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("diag-blk-{}", dev.id)))
                                            .cursor_pointer()
                                            .px(px(7.5))
                                            .py(px(2.0))
                                            .rounded(px(6.0))
                                            .bg(theme.crit_soft)
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.crit_text)
                                            .child("屏蔽")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.block_device(&dev_blk, window, cx);
                                            })),
                                    ),
                            ),
                    ),
            );
        }
    }

    // P1-14: Dedicated Tracked Devices list so offline/unplugged tracked devices can ALWAYS be removed!
    if !tracked.is_empty() {
        let mut trk_sec = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .pt(px(8.0))
            .border_t_1()
            .border_color(theme.divider)
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.ink_subtle)
                    .child(format!("已手动追踪外设 ({})", tracked.len())),
            );
        for t in tracked {
            let rem_id = t.id.clone();
            trk_sec = trk_sec.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(8.0))
                    .bg(theme.well)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .min_w(px(0.0))
                            .child(device_icon(t.kind, 12.0, theme.ink_muted))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.ink)
                                    .child(SharedString::from(t.name.clone())),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(if t.connected {
                                        theme.good_text
                                    } else {
                                        theme.ink_subtle
                                    })
                                    .child(if t.connected { "在线" } else { "离线" }),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("trk-rem-{}", t.id)))
                            .cursor_pointer()
                            .px(px(7.5))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(theme.card)
                            .hover(|s| s.bg(theme.card_hover))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.ink)
                            .child("移除")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_scanned_device(&rem_id, window, cx);
                            })),
                    ),
            );
        }
        panel = panel.child(trk_sec);
    }

    if !blocked.is_empty() {
        let mut blk_sec = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .pt(px(8.0))
            .border_t_1()
            .border_color(theme.divider)
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.ink_subtle)
                    .child(format!("已屏蔽设备 ({})", blocked.len())),
            );
        for b in blocked {
            let unblk_id = b.id.clone();
            blk_sec = blk_sec.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(8.0))
                    .bg(theme.well)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .min_w(px(0.0))
                            .child(device_icon(b.kind, 12.0, theme.ink_subtle))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.ink_muted)
                                    .child(SharedString::from(b.name.clone())),
                            ),
                    )
                    .child(
                        div()
                            // P1-15: Stable blocked ID
                            .id(SharedString::from(format!("diag-unblk-{}", b.id)))
                            .cursor_pointer()
                            .px(px(7.5))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(theme.card)
                            .hover(|s| s.bg(theme.card_hover))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.ink)
                            .child("解除屏蔽")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.unblock_device(&unblk_id, window, cx);
                            })),
                    ),
            );
        }
        panel = panel.child(blk_sec);
    }

    panel.into_any_element()
}

fn render_settings_panel(
    view: &VoltDockView,
    theme: &GlassTheme,
    cx: &mut Context<VoltDockView>,
    now: Instant,
) -> AnyElement {
    let themes = [
        (ThemeMode::Auto, "自适应"),
        (ThemeMode::Obsidian, "深色玻璃"),
        (ThemeMode::Porcelain, "浅色玻璃"),
    ];

    type ToggleAction =
        Box<dyn Fn(&mut VoltDockView, &mut gpui::Window, &mut Context<VoltDockView>)>;
    let toggle_row = |id: &'static str,
                      label: &'static str,
                      pos: f32,
                      theme: &GlassTheme,
                      on_toggle: ToggleAction|
     -> AnyElement {
        let on_bg = theme.charge;
        let off_bg = lerp_hsla_rgba(
            crate::ui::theme::rgb_u8(255, 255, 255, 0.16),
            crate::ui::theme::rgb_u8(18, 26, 44, 0.22),
            theme.ink_blend,
        );
        let border_off = theme.hairline;
        let thumb_col = crate::ui::theme::rgb_u8(255, 255, 255, 0.98);
        let thumb_rim = crate::ui::theme::rgb_u8(12, 18, 30, 0.16);
        let pulse = view.motion.click_pulse_strength(id, now);
        div()
            .id(id)
            .cursor_pointer()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(8.0))
            .bg(apply_click_pulse_bg(
                gpui::transparent_black(),
                theme.charge,
                pulse,
            ))
            .hover(|s| s.bg(theme.card_hover.opacity(0.6)))
            .active(|s| s.bg(theme.card.opacity(0.85)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.trigger_click_pulse(id, window, cx);
                on_toggle(this, window, cx);
            }))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.ink_muted)
                    .child(label),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let t = pos.clamp(0.0, 1.0);
                        let track_bg = lerp_hsla_rgba(off_bg, on_bg, t);
                        let border_col = lerp_hsla_rgba(border_off, on_bg, t);
                        window.paint_quad(quad(
                            bounds,
                            Corners::all(px(9.5)),
                            track_bg,
                            Edges::all(px(1.0)),
                            border_col,
                            BorderStyle::Solid,
                        ));
                        let bh = f32::from(bounds.size.height);
                        let bw = f32::from(bounds.size.width);
                        let thumb_d = (bh - 5.0).max(10.0);
                        let travel = (bw - thumb_d - 5.0).max(0.0);
                        let tx = f32::from(bounds.origin.x) + 2.5 + travel * t;
                        let ty = f32::from(bounds.origin.y) + (bh - thumb_d) * 0.5;
                        window.paint_quad(quad(
                            Bounds {
                                origin: point(px(tx), px(ty)),
                                size: size(px(thumb_d), px(thumb_d)),
                            },
                            Corners::all(px(thumb_d * 0.5)),
                            thumb_col,
                            Edges::all(px(1.0)),
                            thumb_rim,
                            BorderStyle::Solid,
                        ));
                    },
                )
                .w(px(34.0))
                .h(px(19.0))
                .flex_shrink_0(),
            )
            .into_any_element()
    };

    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(11.0))
        .rounded(px(12.0))
        .bg(theme.card)
        .border_1()
        .border_color(theme.hairline)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.ink_muted)
                        .child({
                            let (_, urgent, critical) =
                                crate::model::alert_thresholds(view.hud.prefs.low_threshold);
                            format!("低电提醒 · 紧急 {urgent}% / 极低 {critical}%")
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("th-dec")
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .bg(apply_click_pulse_bg(
                                    theme.well,
                                    theme.charge,
                                    view.motion.click_pulse_strength("th-dec", now),
                                ))
                                .border_1()
                                .border_color(theme.divider)
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.card))
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.ink)
                                .child("−")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next =
                                        this.hud.prefs.low_threshold.saturating_sub(5).max(15);
                                    this.hud.prefs.low_threshold = next;
                                    this.trigger_click_pulse("th-dec", window, cx);
                                    this.commit_preferences(window, cx);
                                })),
                        )
                        .child(
                            div()
                                .w(px(34.0))
                                .flex()
                                .justify_center()
                                .font_family("Cascadia Mono")
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme.warn_text)
                                .child(format!("{}%", view.hud.prefs.low_threshold)),
                        )
                        .child(
                            div()
                                .id("th-inc")
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .bg(apply_click_pulse_bg(
                                    theme.well,
                                    theme.charge,
                                    view.motion.click_pulse_strength("th-inc", now),
                                ))
                                .border_1()
                                .border_color(theme.divider)
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.card))
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.ink)
                                .child("+")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = (this.hud.prefs.low_threshold + 5).min(45);
                                    this.hud.prefs.low_threshold = next;
                                    this.trigger_click_pulse("th-inc", window, cx);
                                    this.commit_preferences(window, cx);
                                })),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.ink_muted)
                                .child("液态玻璃材质"),
                        )
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .text_size(px(11.0))
                                .text_color(theme.ink_subtle)
                                .child(format!(
                                    "环境亮度 {}% · 雾面 {}%",
                                    (view.hud.backdrop.luminance.clamp(0.0, 1.0) * 100.0).round()
                                        as u32,
                                    (theme.effective_veil() * 100.0).round() as u32
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .children(themes.iter().map(|&(mode, label)| {
                            let active = view.hud.prefs.theme == mode;
                            let tid = format!("set-theme-{mode:?}");
                            let pulse = view.motion.click_pulse_strength(&tid, now);
                            div()
                                .id(SharedString::from(tid.clone()))
                                .cursor_pointer()
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .py(px(5.0))
                                .rounded(px(8.0))
                                .bg(apply_click_pulse_bg(
                                    if active {
                                        theme.well
                                    } else {
                                        gpui::transparent_black()
                                    },
                                    theme.charge,
                                    pulse,
                                ))
                                .border_1()
                                .border_color(if active {
                                    theme.hairline
                                } else {
                                    theme.divider.opacity(0.6)
                                })
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.well))
                                .text_size(px(12.0))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(if active { theme.ink } else { theme.ink_subtle })
                                .child(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.hud.prefs.theme = mode;
                                    this.trigger_click_pulse(tid.clone(), window, cx);
                                    this.commit_preferences(window, cx);
                                }))
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.ink_muted)
                                .child("屏幕停靠位置"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(if view.hud.prefs.custom_position.is_some() {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(if view.hud.prefs.custom_position.is_some() {
                                    theme.charge_text
                                } else {
                                    theme.ink_subtle
                                })
                                .child(if view.hud.prefs.custom_position.is_some() {
                                    if crate::telemetry_ui::is_vertical_edge(view.hud.prefs.edge) {
                                        "自由位置 · 竖轨（已记忆）"
                                    } else {
                                        "自由位置 · 灵动岛（已记忆）"
                                    }
                                } else {
                                    "拖拽自动变形 · 点击磁吸归位"
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .children(ALL_DOCK_EDGES.iter().map(|&edge| {
                            let active = view.hud.prefs.custom_position.is_none()
                                && view.hud.prefs.edge == edge;
                            let eid = format!("set-edge-{edge:?}");
                            let pulse = view.motion.click_pulse_strength(&eid, now);
                            div()
                                .id(SharedString::from(eid))
                                .cursor_pointer()
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .py(px(4.5))
                                .rounded(px(8.0))
                                .bg(apply_click_pulse_bg(
                                    if active {
                                        theme.well
                                    } else {
                                        gpui::transparent_black()
                                    },
                                    theme.charge,
                                    pulse,
                                ))
                                .border_1()
                                .border_color(if active {
                                    theme.hairline
                                } else {
                                    theme.divider.opacity(0.6)
                                })
                                .hover(|s| s.bg(theme.card_hover))
                                .active(|s| s.bg(theme.well))
                                .text_size(px(11.0))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(if active { theme.ink } else { theme.ink_subtle })
                                .child(edge_label(edge))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_edge(edge, window, cx);
                                }))
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .pt(px(6.0))
                .border_t_1()
                .border_color(theme.divider)
                .child(toggle_row(
                    "tog-autostart",
                    "Windows 开机自动启动",
                    view.motion
                        .toggle_pos("tog-autostart", view.startup.enabled),
                    theme,
                    Box::new(|this, window, cx| {
                        this.update_startup(StartupAction::Set(!this.startup.enabled), window, cx);
                    }),
                ))
                .when_some(view.startup.failure.as_ref(), |rows, (action, message)| {
                    let retry = *action;
                    let label = match retry {
                        StartupAction::Read => "重新读取",
                        StartupAction::Reconcile => "重新检查",
                        StartupAction::Set(true) => "重试开启",
                        StartupAction::Set(false) => "重试关闭",
                    };
                    rows.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(8.0))
                            .bg(theme.warn_soft)
                            .text_size(px(11.0))
                            .text_color(theme.warn_text)
                            .child(div().flex_1().min_w(px(0.0)).child(message.clone()))
                            .child(
                                div()
                                    .id("autostart-retry")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .px(px(7.5))
                                    .py(px(3.0))
                                    .rounded(px(6.0))
                                    .bg(theme.card)
                                    .hover(|s| s.bg(theme.card_hover))
                                    .text_color(theme.ink)
                                    .child(label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.update_startup(retry, window, cx);
                                    })),
                            ),
                    )
                })
                .child(toggle_row(
                    "tog-game",
                    "全屏游戏自动缩为迷你条",
                    view.motion
                        .toggle_pos("tog-game", view.hud.prefs.auto_game_mode),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.auto_game_mode = !this.hud.prefs.auto_game_mode;
                        this.commit_preferences(window, cx);
                    }),
                ))
                .child(toggle_row(
                    "tog-cinema",
                    "全屏视频与演示自动隐藏",
                    view.motion
                        .toggle_pos("tog-cinema", view.hud.prefs.auto_cinema_hide),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.auto_cinema_hide = !this.hud.prefs.auto_cinema_hide;
                        this.commit_preferences(window, cx);
                    }),
                ))
                .child(toggle_row(
                    "tog-alt",
                    "穿透态按住 Alt 悬停临时操作",
                    view.motion
                        .toggle_pos("tog-alt", view.hud.prefs.alt_peek_enabled),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.alt_peek_enabled = !this.hud.prefs.alt_peek_enabled;
                        this.commit_preferences(window, cx);
                    }),
                ))
                .child(toggle_row(
                    "tog-media",
                    "桌面胶囊显示当前播放媒体",
                    view.motion
                        .toggle_pos("tog-media", view.hud.prefs.media_pill_enabled),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.media_pill_enabled = !this.hud.prefs.media_pill_enabled;
                        this.commit_preferences(window, cx);
                        this.sync_window_geometry(window, cx, false);
                    }),
                ))
                .child(toggle_row(
                    "tog-sound",
                    "充电与极低电量提示音",
                    view.motion
                        .toggle_pos("tog-sound", view.hud.prefs.alert_sound_enabled),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.alert_sound_enabled = !this.hud.prefs.alert_sound_enabled;
                        this.commit_preferences(window, cx);
                    }),
                ))
                .child(toggle_row(
                    "tog-sysbat",
                    "显示本机电池电量",
                    view.motion
                        .toggle_pos("tog-sysbat", view.hud.prefs.include_system_battery),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.include_system_battery =
                            !this.hud.prefs.include_system_battery;
                        this.commit_preferences(window, cx);
                        this.engine.refresh_now();
                    }),
                ))
                .child(toggle_row(
                    "tog-airpods",
                    "AirPods / Beats 近距广播探测（实验）",
                    view.motion
                        .toggle_pos("tog-airpods", view.hud.prefs.experimental_airpods_ble),
                    theme,
                    Box::new(|this, window, cx| {
                        this.hud.prefs.experimental_airpods_ble =
                            !this.hud.prefs.experimental_airpods_ble;
                        this.commit_preferences(window, cx);
                        this.engine.refresh_now();
                    }),
                )),
        )
        .into_any_element()
}

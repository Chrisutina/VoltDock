//! Native Windows system tray icon + right-click menu (`tray-icon`) and
//! global shortcut `Ctrl+Shift+B` (`global-hotkey`) running on the GPUI main Win32 thread.

use std::sync::Arc;

use crate::engine::{EngineEvent, EngineHandle};
use crate::model::DockEdge;

#[cfg(windows)]
pub struct NativeShellGuards {
    _tray: Option<tray_icon::TrayIcon>,
    _hotkey_mgr: Option<global_hotkey::GlobalHotKeyManager>,
}

#[cfg(not(windows))]
pub struct NativeShellGuards;

const ICON_32_PNG: &[u8] = include_bytes!("../icons/32x32.png");

#[cfg(windows)]
fn load_embedded_tray_icon() -> Option<tray_icon::Icon> {
    let img = image::load_from_memory(ICON_32_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    tray_icon::Icon::from_rgba(img.into_raw(), w, h).ok()
}

/// Initializes native Windows tray icon and `Ctrl+Shift+B` global shortcut on the Win32 UI thread.
/// Keep the returned `NativeShellGuards` alive for the lifetime of the application.
#[cfg(windows)]
pub fn setup_tray_and_hotkeys(engine: Arc<EngineHandle>) -> NativeShellGuards {
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    // 1. System tray + context menu
    let tray = {
        let menu = Menu::new();
        let toggle_show = MenuItem::with_id("toggle_show", "显示 / 隐藏悬浮台", true, None);
        let toggle_ghost =
            MenuItem::with_id("toggle_ghost", "切换穿透交互 (Ctrl+Shift+B)", true, None);
        let refresh_now = MenuItem::with_id("refresh", "立即扫描外设电量", true, None);
        let sep1 = PredefinedMenuItem::separator();
        let dock_top = MenuItem::with_id("edge_top_center", "磁吸：顶中灵动胶囊", true, None);
        let dock_tr = MenuItem::with_id("edge_top_right", "磁吸：右上角悬浮", true, None);
        let dock_br = MenuItem::with_id("edge_bottom_right", "磁吸：右下角托盘旁", true, None);
        let dock_left = MenuItem::with_id("edge_left_rail", "磁吸：左侧竖轨", true, None);
        let dock_right = MenuItem::with_id("edge_right_rail", "磁吸：右侧竖轨", true, None);
        let sep2 = PredefinedMenuItem::separator();
        let quit = MenuItem::with_id("quit", "退出 VoltDock", true, None);

        let _ = menu.append_items(&[
            &toggle_show,
            &toggle_ghost,
            &refresh_now,
            &sep1,
            &dock_top,
            &dock_tr,
            &dock_br,
            &dock_left,
            &dock_right,
            &sep2,
            &quit,
        ]);

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(concat!(
                "VoltDock v",
                env!("CARGO_PKG_VERSION"),
                " — 无线外设电量与媒体状态岛"
            ))
            .with_menu_on_left_click(false);
        if let Some(icon) = load_embedded_tray_icon() {
            builder = builder.with_icon(icon);
        }
        builder.build().ok()
    };

    engine.state.set_tray_available(tray.is_some());

    {
        let eng_menu = Arc::clone(&engine);
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            match event.id.0.as_str() {
                "toggle_show" => eng_menu.state.emit(EngineEvent::ToggleShow),
                "toggle_ghost" => {
                    let _ = eng_menu.toggle_ghost_mode(None);
                }
                "refresh" => eng_menu.refresh_now(),
                "edge_top_center" => eng_menu
                    .state
                    .emit(EngineEvent::SetEdge(DockEdge::TopCenter)),
                "edge_top_right" => eng_menu
                    .state
                    .emit(EngineEvent::SetEdge(DockEdge::TopRight)),
                "edge_bottom_right" => eng_menu
                    .state
                    .emit(EngineEvent::SetEdge(DockEdge::BottomRight)),
                "edge_left_rail" => eng_menu
                    .state
                    .emit(EngineEvent::SetEdge(DockEdge::LeftRail)),
                "edge_right_rail" => eng_menu
                    .state
                    .emit(EngineEvent::SetEdge(DockEdge::RightRail)),
                "quit" => eng_menu.state.emit(EngineEvent::QuitRequested),
                _ => {}
            }
        })));
    }

    {
        let eng_click = Arc::clone(&engine);
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                eng_click.state.lift_auto_scene_override();
                eng_click.state.emit(EngineEvent::ToggleExpand);
            }
        }));
    }

    // 2. Global shortcut: Ctrl+Shift+B toggles ghost / click-through mode
    let mut shortcut_ok = false;
    let hotkey_mgr = GlobalHotKeyManager::new().ok().and_then(|mgr| {
        let hk = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyB);
        let hk_id = hk.id();
        if mgr.register(hk).is_ok() {
            shortcut_ok = true;
            let eng_hk = Arc::clone(&engine);
            GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
                if ev.id == hk_id && ev.state == HotKeyState::Pressed {
                    let _ = eng_hk.toggle_ghost_mode(None);
                }
            }));
            Some(mgr)
        } else {
            None
        }
    });
    engine.state.set_shortcut_available(shortcut_ok);

    NativeShellGuards {
        _tray: tray,
        _hotkey_mgr: hotkey_mgr,
    }
}

#[cfg(not(windows))]
pub fn setup_tray_and_hotkeys(_engine: Arc<EngineHandle>) -> NativeShellGuards {
    NativeShellGuards
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Application, Bounds, QuitMode, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, prelude::*, px, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use volt_dock_lib::engine::{EngineHandle, lock_scanner};
use volt_dock_lib::prefs::{app_data_dir, load_preferences, save_preferences};
use volt_dock_lib::tray::{NativeShellGuards, setup_tray_and_hotkeys};
use volt_dock_lib::ui::VoltDockView;
use volt_dock_lib::window_ctrl;

fn extract_hwnd(window: &gpui::Window) -> isize {
    match HasWindowHandle::window_handle(window) {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(win32) => win32.hwnd.get(),
            _ => 0,
        },
        Err(_) => 0,
    }
}

fn acquire_or_reveal(dir: Option<&std::path::Path>) -> Result<Option<std::fs::File>, String> {
    let dir = dir.ok_or("无法定位应用数据目录，请检查 LOCALAPPDATA 或 APPDATA。")?;
    match lock_scanner(dir) {
        Ok(lock) => Ok(Some(lock)),
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(err) => Err(format!(
            "无法获取设备扫描锁。请检查应用数据目录及其写入权限。\n{err}"
        )),
    }
}

fn startup_failure(message: &str) -> ! {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::{HSTRING, w};
    eprintln!("{message}");
    // No GPUI application or tray exists yet in the GUI subsystem.
    unsafe {
        let _ = MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("VoltDock · 启动失败"),
            MB_ICONERROR | MB_OK,
        );
    }
    std::process::exit(1);
}

fn main() {
    let _scanner_lock = match acquire_or_reveal(app_data_dir().as_deref()) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            window_ctrl::notify_existing_instance_to_reveal();
            return;
        }
        Err(message) => startup_failure(&message),
    };

    // P0-02 & P1-12: Explicit preference load outcome + one-time v2.8 migration without silent overwrite!
    let (prefs, prefs_read_only, mut prefs_error, should_persist_migrated) =
        load_preferences().into_parts();
    if should_persist_migrated {
        prefs_error = save_preferences(&prefs).err();
    }

    let (engine_raw, rx) = EngineHandle::start(prefs.to_backend_prefs());
    let engine = Arc::new(engine_raw);
    let rx_cell = RefCell::new(Some(rx));
    let shell_guards: Rc<RefCell<Option<NativeShellGuards>>> = Rc::new(RefCell::new(None));

    #[cfg(windows)]
    let app = Application::with_platform(Rc::new(
        gpui_platform_windows::WindowsPlatform::new(false)
            .expect("failed to initialize GPUI Windows platform"),
    ));

    let engine_run = Arc::clone(&engine);
    let engine_quit = Arc::clone(&engine);
    let guards_run = Rc::clone(&shell_guards);
    let guards_quit = Rc::clone(&shell_guards);

    // P0-01: `QuitMode::LastWindowClosed` + `on_window_should_close` + App-level quit guard guarantee
    // closing the window NEVER leaves a zombie process holding `scanner.lock`!
    app.with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            *guards_run.borrow_mut() = Some(setup_tray_and_hotkeys(Arc::clone(&engine_run)));

            cx.on_app_quit({
                let eng = Arc::clone(&engine_quit);
                let guards = Rc::clone(&guards_quit);
                move |_cx| {
                    eng.shutdown_cleanly();
                    *guards.borrow_mut() = None;
                    async {}
                }
            })
            .detach();

            let initial_bounds = Bounds::centered(None, size(px(360.0), px(62.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(initial_bounds)),
                titlebar: None,
                focus: false,
                show: true,
                kind: WindowKind::PopUp,
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some("io.voltdock.hud".into()),
                ..Default::default()
            };

            let rx_take = rx_cell.borrow_mut().take().expect("single window init");
            let eng_win = Arc::clone(&engine_run);
            let prefs_win = prefs.clone();
            let err_win = prefs_error.clone();

            let opening = cx.open_window(options, move |window, cx| {
                let hwnd = extract_hwnd(window);
                eng_win.state.set_hwnd(hwnd);

                // P0-01: Intercept WM_CLOSE cleanly so Alt+F4 / OS close runs full shutdown & exits!
                let eng_close = Arc::clone(&eng_win);
                window.on_window_should_close(cx, move |_window, cx| {
                    eng_close.shutdown_cleanly();
                    cx.quit();
                    true
                });

                // Install Win32 subclass (WM_ENTERSIZEMOVE/EXITSIZEMOVE/DPICHANGED/NCHITTEST)
                // and borderless DComp overlay AFTER GPUI completes Transparent setup!
                let eng_sub = Arc::clone(&eng_win);
                cx.foreground_executor()
                    .spawn(async move {
                        window_ctrl::configure_native_overlay(hwnd);
                        window_ctrl::install_window_subclass(hwnd, eng_sub.state.sender());
                        window_ctrl::set_transparent_margin_logical(10.0);
                        eng_sub
                            .state
                            .apply_input_mode_on_ui_thread(eng_sub.state.last_scene().input_mode);
                    })
                    .detach();

                cx.new(|cx| {
                    VoltDockView::new(
                        eng_win,
                        hwnd,
                        prefs_win,
                        prefs_read_only,
                        err_win,
                        rx_take,
                        window,
                        cx,
                    )
                })
            });

            cx.spawn(async move |cx| {
                if opening.await.is_err() {
                    engine_run.shutdown_cleanly();
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lock_contention_requests_existing_instance_reveal() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(acquire_or_reveal(None).is_err());
        let file = tmp.path().join("not-a-directory");
        std::fs::write(&file, b"test").unwrap();
        assert!(acquire_or_reveal(Some(&file)).is_err());
        let lock = acquire_or_reveal(Some(tmp.path())).unwrap().unwrap();
        assert!(acquire_or_reveal(Some(tmp.path())).unwrap().is_none());
        drop(lock);
        assert!(acquire_or_reveal(Some(tmp.path())).unwrap().is_some());
    }
}

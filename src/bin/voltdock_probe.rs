//! VoltDock v3 Live Hardware & SMTC Probe (shares `scanner.lock` with main HUD, P2-05).

use volt_dock_lib::model::MediaSnapshot;

const USAGE: &str = "voltdock_probe [--show-private]\n默认隐藏设备和媒体标识。--show-private 显示设备名、厂商、VID/PID、媒体与输出设备信息，仅供本地排查。";

fn device_details(name: &str, vendor: &str, vid_pid: Option<&str>, show_private: bool) -> String {
    if !show_private {
        return String::new();
    }
    let mut details = format!(" {name:?} ({vendor:?})");
    if let Some(id) = vid_pid {
        details.push_str(&format!(" VID/PID={id:?}"));
    }
    details
}

fn media_line(m: &MediaSnapshot, show_private: bool) -> String {
    let mut line = format!("SMTC Media: {:?} | peak={:.2}", m.status, m.audio_peak);
    if show_private {
        line.push_str(&format!(
            " | title={:?} | artist={:?} | app={:?} | output={:?}",
            m.title, m.artist, m.app_id, m.active_output_name
        ));
    }
    line
}

fn main() {
    let mut show_private = false;
    for arg in std::env::args_os().skip(1) {
        if arg == "--show-private" {
            show_private = true;
        } else if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return;
        } else {
            eprintln!("{USAGE}");
            std::process::exit(1);
        }
    }
    if show_private {
        eprintln!("已启用私密明细，分享诊断结果前请先脱敏。");
    }
    let dir = volt_dock_lib::prefs::app_data_dir().unwrap_or_else(|| {
        eprintln!("无法定位 VoltDock 数据目录，拒绝无锁执行硬件探针。");
        std::process::exit(3);
    });
    let _lock = match volt_dock_lib::engine::lock_scanner(&dir) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            eprintln!(
                "VoltDock 主程序正在运行并持有 HID 硬件扫描锁 (scanner.lock)。\n\
                 为避免并发冲突干扰罗技/GameSir 报文队列，请先退出 VoltDock 后再运行探针。"
            );
            std::process::exit(2);
        }
        Err(err) => {
            eprintln!("获取 scanner.lock 失败，为防止并发干扰已中止探针：{err}");
            std::process::exit(3);
        }
    };

    let mut cached_bt_unrec = Vec::new();
    let mut covered_bt = std::collections::HashSet::new();
    for run in 1..=3 {
        let include_bt = run != 3;
        let label = match run {
            1 => "Full Cold",
            2 => "Full Warm",
            _ => "Fast HID Tick",
        };
        let out = volt_dock_lib::providers::scan_all_devices_ex(
            true,
            false,
            include_bt,
            run == 1,
            &cached_bt_unrec,
            &covered_bt,
            None,
        );
        if include_bt {
            cached_bt_unrec.clone_from(&out.bt_unrecognized);
            covered_bt.clear();
            for r in &out.readings {
                if matches!(
                    r.transport,
                    volt_dock_lib::model::TransportKind::BluetoothClassic
                        | volt_dock_lib::model::TransportKind::BluetoothLe
                ) {
                    covered_bt.insert(volt_dock_lib::prefs::canonical_physical_key(&r.id));
                    if let Some(ref mk) = r.merge_key {
                        covered_bt.insert(volt_dock_lib::prefs::canonical_physical_key(mk));
                    }
                }
            }
        }
        println!(
            "VoltDock v3 Live Hardware Scan #{run} [{label}] ({} ms) -> {} battery device(s), {} diagnostic(s):",
            out.scan_duration_ms,
            out.readings.len(),
            out.unrecognized.len()
        );
        for d in &out.readings {
            println!(
                "  [{:?}]{} | {} | {} ({:?}) | {:?} | {:?}",
                d.kind,
                device_details(&d.name, &d.vendor, None, show_private),
                d.protocol_label,
                if d.telemetry_unavailable {
                    "--".to_string()
                } else {
                    format!("{}%", d.percent)
                },
                d.precision,
                d.charging,
                d.connection
            );
        }
        for u in &out.unrecognized {
            println!(
                "  [DIAG {:?}]{} | {} | {}",
                u.kind,
                device_details(&u.name, &u.vendor, u.vid_pid.as_deref(), show_private),
                u.transport_label,
                u.reason
            );
        }
    }
    let m = volt_dock_lib::media::query_media(true);
    println!("{}", media_line(&m, show_private));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_output_omits_device_and_media_identifiers() {
        assert!(device_details("private", "private", Some("1234:5678"), false).is_empty());
        let details = device_details("private\nname", "vendor", Some("1234:5678"), true);
        assert!(details.contains("private\\nname"));
        assert!(details.contains("1234:5678"));

        let m = MediaSnapshot {
            title: "private-title".into(),
            artist: "private-artist".into(),
            app_id: "private-app".into(),
            active_output_name: Some("private-headset".into()),
            ..Default::default()
        };
        let public = media_line(&m, false);
        assert!(!public.contains("private"));
        assert!(public.contains("peak="));
        let private = media_line(&m, true);
        assert!(private.contains("private-title"));
        assert!(private.contains("private-headset"));
    }
}

<p align="center"><img src="icons/128x128.png" width="80" alt="VoltDock" /></p>

# VoltDock

**简体中文** · [English](README.en.md)

Windows 11 桌面上的无线外设电量悬浮台。收起时看鼠标、键盘和耳机的剩余电量，点开查看充电状态、最近读数和预计续航。支持系统媒体控制。

| 深色 | 浅色 |
| :---: | :---: |
| ![深色胶囊：三台设备的电量](docs/screenshots/pill-dark.png) | ![浅色胶囊：三台设备的电量](docs/screenshots/pill-light.png) |
| ![深色设备总览：键盘充电中](docs/screenshots/overview-dark.png) | ![浅色设备总览：键盘充电中](docs/screenshots/overview-light.png) |

截图由 Windows 原生界面渲染，使用演示数据和固定背景，不代表特定设备的兼容性或实测扫描耗时。

## 开始使用

[下载 VoltDock 3.0.2（Windows x64）](https://github.com/Chrisutina/VoltDock/releases/download/v3.0.2/VoltDock-v3.0.2-windows-x64.zip) · [SHA-256 校验值](https://github.com/Chrisutina/VoltDock/releases/download/v3.0.2/SHA256SUMS.txt)

1. 确认电脑运行 Windows 11 x64，显卡与驱动支持 Direct3D 11 和 DirectComposition。可在 [Releases](https://github.com/Chrisutina/VoltDock/releases) 查看所有版本。
2. 解压到固定的本机目录，双击 `VoltDock.exe`。无需管理员权限，也不需要 WebView2。
3. 点击胶囊展开总览。在「设备管理」中管理设备，在「偏好设置」中调整低电提醒、主题、停靠和开机自启。

**更新**：右键托盘图标，选择「退出 VoltDock」，再替换程序。隐藏窗口不会退出进程。已有实例运行时，再次启动会请求它显示，随后新进程退出。如果找不到窗口，可从托盘选择「显示 / 隐藏悬浮台」。

[3.0.2 更新记录](docs/CHANGELOG.md) · [第三方许可与归属](THIRD-PARTY-NOTICES.txt)

## 窗口与快捷键

拖动胶囊手柄或面板标题栏可以自由停放。靠近屏幕两侧时可变为竖轨；要回到固定位置，在偏好设置或托盘菜单选择五种磁吸位置之一。应用会记住显示器与相对位置。

| 操作 | 快捷键 |
| --- | --- |
| 全局切换鼠标穿透 | `Ctrl+Shift+B` |
| 穿透时临时操作（需启用，非游戏场景） | 按住 `Alt` 悬停 |
| 展开后切换总览、管理、设置 | `1` / `2` / `3`，或 `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| 总览切换焦点设备 | `↑` / `↓` |
| 立即重扫 | `F5` / `Ctrl+R` |
| 撤销最近一次屏蔽（6 秒内） | `Ctrl+Z` |
| 取消编辑或收起面板 | `Esc` |

除全局穿透开关和 Alt 悬停外，以上快捷键在展开面板获得焦点后生效。若 Windows 未自动切换焦点，点击一次面板即可。

全屏游戏可以自动缩为迷你条；全屏播放与演示时可以自动隐藏。两项可分别关闭。浏览器播放状态依赖 Windows 系统媒体会话，无法可靠区分同一浏览器的不同标签页。

<details>
<summary>查看偏好设置截图</summary>

<img src="docs/screenshots/settings-dark.png" width="440" alt="偏好设置：阈值、玻璃主题、屏幕停靠位置及功能开关" />

</details>

## 设备与读数

| 来源 | 支持范围与限制 |
| --- | --- |
| USB 接收器、HID | Logitech HID++ 2.0、部分容源 / VGN 2.4 GHz、GameSir SAPJoy、标准 HID 电池接口 |
| 蓝牙 | Windows PnP 属性、BLE GATT 电池服务。设备必须实际公开电量；仅配对或发现接收器不代表能读取 |
| 游戏手柄 | XInput、部分 Sony DualSense / DualShock 4 HID 报文。分档上报的电量不是精确百分比 |
| 本机 | 可选择显示 Windows 提供的系统电池读数 |
| AirPods / Beats | **实验功能，默认关闭**。启用后被动接收附近广播。地址或型号无法可靠对应时标为未确认；即使型号相同也不能保证一定属于本机 |

- 默认在 20%、10%、5% 分级提示。可修改低电阈值，紧急及极低阈值随之调整。
- 已连接设备超过 60 秒没有新百分比时，胶囊显示 `--`。展开可查看旧读数和时间。只上报充电状态的设备仍可显示充电标志。
- 续航估算优先使用系统提供的剩余时间或连续有效采样，结合历史学习和设备类别参考。参考值不是实测续航。
- 原生玻璃界面按背景调节明暗，充电时主卡显示心电波形和 48 列像素矩阵，次级行使用 18×2 点阵。动画跟随 Windows 动画效果设置。

## 隐私与诊断

偏好与学习记录默认写入 `%LOCALAPPDATA%\VoltDock\`，可能包含设备标识、别名和电量历史。首次迁移时可读取旧版 VoltDock 的本地偏好。开机启动使用当前用户的 Windows 启动项。自适应主题会对窗口周边桌面像素采样；媒体功能读取系统媒体会话、封面和音频输出信息。不要将完整配置目录作为故障附件上传。

排查兼容性时先从托盘退出主程序，两者共用扫描锁。在源码目录运行：

```powershell
cargo run --locked --bin voltdock_probe
```

默认输出隐藏设备名、厂商、VID/PID、媒体标题、艺人、应用和输出设备名。仅在本地需要完整信息时追加 `-- --show-private`。分享日志前请自行检查内容。

## 从源码构建

Windows x64，Rust 2024 Edition，项目声明最低 Rust 版本 1.92。本版验证环境为 Rust 1.100.1、`x86_64-pc-windows-gnullvm` 与 LLVM-MinGW。需要对应的 Windows 链接器和资源编译工具。在仓库根目录运行以下命令，让 Cargo 读取 `.cargo/config.toml`：

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked --bin VoltDock
```

默认产物是 `target\release\VoltDock.exe`。若指定了 `CARGO_TARGET_DIR`，则以该目录为准。仓库包含 GPUI 0.3.0 的预编译 D3D11 着色器与 SHA-256 清单，常规构建不需要 `fxc.exe`。

## 许可

VoltDock 自有代码按 [MIT](LICENSE) 发布。第三方组件和预编译着色器遵循各自许可，详见 [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)。

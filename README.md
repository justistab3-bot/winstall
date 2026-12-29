# Winstall (Rust Edition)

一个极速、轻量的纯 Rust 跨平台 Android 应用安装器（原生桌面 GUI + 命令行 CLI）。插上设备自动识别，拖入安装包即可安装，并在安装前把「装不上」的原因讲清楚。

基于 **100% 纯 Rust（`winstall-core` + `eframe`/`egui` GPU 加速原生界面 + `winstall-cli`）**，彻底移除 Electron / Node.js / Chromium 依赖，零联网、瞬时启动、单文件运行。

![深色主界面与分包兼容性预检](screenshots/01-dark-main.png)

<p align="center">
  <img src="screenshots/02-light-compat.png" width="49%" alt="浅色主题与 32/64 位架构拦截" />
  <img src="screenshots/03-installing-logs.png" width="49%" alt="实时字节进度与 ADB 诊断日志" />
</p>

<p align="center">
  <img src="screenshots/04-app-manager.png" width="75%" alt="虚拟滚动应用管理" />
</p>

---

## 核心特性

| 能力 | 说明 |
|---|---|
| **纯 Rust 极速架构** | 原生二进制 + GPU 加速即时模式 UI + 多核并行 APK 解析 + 零 Electron/WebView 开销 |
| **自动识别设备** | `adb track-devices` 实时监听，识别 Android 版本、API、位宽（32/64 位）、ABI、DPI、语言、剩余存储 |
| **全格式分包支持** | 支持 `.apk` / `.apks` / `.xapk` / `.apkm`，流式解压无 256MB 上限，按设备智能挑选 ABI / 密度 / 语言分包，自动推送 OBB |
| **Root 强制安装** | 通过 `su` 执行 `pm`，绕过厂商 USB 限制；签名冲突或降级失败时可选强制卸载旧版并重建会话重装 |
| **批量队列安装** | 支持拖入或命令行传入多个安装包，顺序连续安装，遇错即停并说明中文原因 |
| **真实字节进度与速率** | 单 APK 与分包容器推送阶段均实时轮询远端字节数，显示精确百分比与实时传输速率（MB/s） |
| **安装前兼容性预检** | `minSdk`、`targetSdk`、32/64 位 ABI 冲突、存储不足（含 OBB 体积）、分包缺失逐条解释 |
| **应用管理** | 虚拟滚动列表秒开数百应用（全部/用户/系统筛选、即时搜索），支持多线程按需解析应用名与图标、打开、强停、停用/启用、清除数据、卸载 |
| **ADB 冲突自愈** | 跨平台端口占用检测（Windows / Linux / macOS）、版本不一致自动重启、无序列号设备自动切换 `-t <transport_id>` |
| **零依赖 APK 解析** | 纯 Rust 实现 ZIP/ZIP64、二进制 AXML、resources.arsc（含现代 AGP 8+ `FLAG_COMPACT` 条目）、VectorDrawable/AdaptiveIcon 矢量光栅化 |

---

## 项目结构

```
crates/
├─ winstall-core/          核心库（零 GUI 依赖，可独立集成）
│  └─ src/
│     ├─ zip.rs            随机访问 + 流式解压 ZIP / ZIP64 读取器（CRC32 校验）
│     ├─ axml.rs           二进制 AndroidManifest.xml / Drawable XML 解析器
│     ├─ arsc.rs           resources.arsc 解析器（支持 FLAG_COMPACT / SPARSE / OFFSET16）
│     ├─ vector.rs         VectorDrawable / Shape / AdaptiveIcon 软光栅化（直接输出 RGBA）
│     ├─ bundle.rs         .apks / .xapk / .apkm 分包扫描与按设备智能选择
│     ├─ apk.rs            统一解析入口 + 线程安全多核并行缓存
│     ├─ compat.rs         安装前兼容性预检引擎
│     ├─ adb.rs            跨平台 ADB 发现、端口自愈、实时 track-devices 与设备富化
│     ├─ installer.rs      单 APK + 分包 Session API + Root 强制安装流水线
│     ├─ apps.rs           设备应用管理（列表 / 并行解析 / 启停清数据卸载）
│     └─ settings.rs       原子写入配置持久化
├─ winstall-gui/           纯 Rust 原生桌面 GUI（eframe / egui）
│  └─ src/
│     ├─ theme.rs          极速高对比度深浅双色主题 + 系统 CJK 字体自动加载
│     └─ main.rs           主界面、拖放、批量队列、应用管理、设置与 ADB 诊断抽屉
└─ winstall-cli/           轻量命令行工具（适合脚本与 CI）
   └─ src/main.rs
```

---

## 快速构建与运行

需要 Rust 工具链（Rust 1.80+）：

```bash
# 运行全部单元测试与回归测试
cargo test --workspace

# 编译发布版（极速优化 + 体积精简）
cargo build --release --workspace

# 启动原生桌面端（可直接传入安装包路径）
cargo run --release --bin winstall
cargo run --release --bin winstall -- /path/to/app.apk

# 使用命令行工具
cargo run --release --bin winstall-cli -- devices
cargo run --release --bin winstall-cli -- inspect /path/to/app.apks
cargo run --release --bin winstall-cli -- compat /path/to/app.apk
cargo run --release --bin winstall-cli -- install /path/to/app.apks --root
cargo run --release --bin winstall-cli -- apps --user
```

发布版二进制位于：
- `target/release/winstall`（Windows 为 `target/release/winstall.exe`）
- `target/release/winstall-cli`（Windows 为 `target/release/winstall-cli.exe`）

若需随程序自带 `adb`，可将 Android `platform-tools` 放至可执行文件同级的 `platform-tools/` 或 `resources/platform-tools/` 目录；否则程序会自动探测 `ANDROID_HOME` / `ANDROID_SDK_ROOT` / 常见 SDK 路径 / 系统 `PATH`。

<div align="center">

<img src="build/icon.png" alt="Winstall Logo" width="108" height="108" />

# Winstall

**插上手机，拖入安装包，一键直装**  
轻巧、顺滑的桌面端 Android 应用安装与设备管理助手

[![Latest Release](https://img.shields.io/github/v/release/justistab3-bot/winstall?label=%E6%9C%80%E6%96%B0%E7%89%88%E6%9C%AC&color=2B6CF6&style=flat-square)](https://github.com/justistab3-bot/winstall/releases/latest)
[![Platform](https://img.shields.io/badge/平台-Windows%20%7C%20Linux-4C8DFF?style=flat-square)](https://github.com/justistab3-bot/winstall/releases/latest)
[![License](https://img.shields.io/badge/协议-MIT-64748B?style=flat-square)](LICENSE)

[**立即下载最新版**](https://github.com/justistab3-bot/winstall/releases/latest) · [三步上手](#-三步快速上手) · [界面预览](#-界面预览) · [常见问题](#-常见问题)

</div>

---

## 📥 下载指南

前往 [**GitHub Releases 页面**](https://github.com/justistab3-bot/winstall/releases/latest)，根据你的系统点击对应文件即可下载：

| 适用系统 | 推荐下载文件 | 使用方式 |
| :--- | :--- | :--- |
| **Windows 10 / 11（推荐）** | `Winstall-2.1.2-windows-x64-portable.exe` | **免安装绿色版**，下载后双击直接打开 |
| **Windows（含命令行工具）** | `Winstall-2.1.2-windows-x64.zip` | 解压后运行 `winstall.exe`（附带 `winstall-cli.exe`） |
| **Linux x64** | `Winstall-2.1.2-linux-x64.tar.gz` | 解压后运行 `./winstall` |

> 💡 **运行环境说明**：Windows 10/11 系统已内置 WebView2 运行时，开箱即用。所有安装包均附带 `SHA256SUMS.txt` 可供校验文件完整性。

---

## 🚀 三步快速上手

1. **连接手机并打开 USB 调试**  
   在手机「设置 → 关于手机」中连续点击版本号开启「开发者选项」，进入「开发者选项」打开 **USB 调试**，用数据线连接电脑并在手机弹窗中点击「允许」。
2. **双击打开 Winstall**  
   软件会自动识别已连接的手机型号、安卓版本、CPU 架构与剩余空间；顶部状态显示 **「ADB 就绪」** 与 **「已连接」** 即可开始使用。
3. **拖入安装包，一键安装**  
   直接把电脑里的 `.apk` / `.apks` / `.xapk` / `.apkm` 文件拖进窗口（也支持一次拖入多个批量安装），确认兼容性无误后点击 **「安装」** 即可高速完成部署。

---

## 🎨 界面预览

采用 **9:16 精致竖屏布局** 与 **Miuix 设计语言**，搭配物理弹簧动效，支持 **浅色（陶瓷白 · 钴蓝）** 与 **深色（黑曜钛灰 · 宝石蓝）** 一键切换：

<table>
  <tr>
    <td align="center" width="25%">
      <img src="screenshots/01-light-install.png" alt="浅色主界面" /><br />
      <sub><b>浅色主界面</b><br />多设备切换 · 智能分包</sub>
    </td>
    <td align="center" width="25%">
      <img src="screenshots/02-dark-install.png" alt="深色主界面" /><br />
      <sub><b>深色主界面</b><br />黑曜钛灰 · 护眼通透</sub>
    </td>
    <td align="center" width="25%">
      <img src="screenshots/04-installing.png" alt="实时安装进度" /><br />
      <sub><b>实时安装进度</b><br />四阶段流水线 · 字节级进度</sub>
    </td>
    <td align="center" width="25%">
      <img src="screenshots/05-apps.png" alt="手机应用管理" /><br />
      <sub><b>手机应用管理</b><br />搜索筛选 · 启停清数据卸载</sub>
    </td>
  </tr>
</table>

<details>
<summary>查看更多页面截图（不兼容拦截 · 偏好设置 · ADB 引擎诊断）</summary>
<br />
<table>
  <tr>
    <td align="center" width="33%">
      <img src="screenshots/03-compat-blocked.png" alt="不兼容拦截提示" /><br />
      <sub><b>架构不兼容拦截</b><br />32 位设备提前避坑</sub>
    </td>
    <td align="center" width="33%">
      <img src="screenshots/06-settings.png" alt="偏好设置" /><br />
      <sub><b>偏好设置</b><br />安装策略 · Root 高级模式</sub>
    </td>
    <td align="center" width="33%">
      <img src="screenshots/07-adb-sheet.png" alt="ADB 引擎诊断" /><br />
      <sub><b>ADB 引擎诊断</b><br />冲突自愈 · 实时日志</sub>
    </td>
  </tr>
</table>
</details>

---

## ✨ 为什么选择 Winstall

- **全格式通吃，分包自动匹配**：原生支持 `.apk`、`.apks`、`.xapk`、`.apkm`，遇到多包分片自动按手机 CPU 架构、屏幕密度与系统语言精准挑选，告别手工解压。
- **安装前先「体检」，告别反复报错**：自动检查安卓版本（minSdk / targetSdk）、32/64 位架构兼容性和存储空间；遇到 64 位包误装到纯 32 位旧设备等情况直接提醒。
- **实时字节进度，过程清晰可控**：推送大体积游戏或应用时实时显示传输字节与百分比，支持随时取消并自动清理手机临时缓存。
- **手机应用一站式打理**：在电脑上快速检索已安装应用，支持一键启动、强制停止、停用/启用、清除数据与卸载。
- **ADB 异常自动修复**：自动识别系统环境变量或 Android SDK 中的 ADB；遇到端口占用或版本冲突时可一键自检重启恢复。
- **纯本地 · 零广告 · 极致轻快**：Rust 高性能底层驱动，完全离线运行，不联网、不弹窗、不上传任何数据。

---

## ❓ 常见问题

**1. 顶部提示「未找到 ADB」怎么办？**  
如果你的电脑此前未安装过 Android SDK，只需从 [Google 官方页面](https://developer.android.com/tools/releases/platform-tools) 下载 `platform-tools` 压缩包，解压后将整个 `platform-tools` 文件夹放到 `winstall.exe` 同一目录下（或在「设置 → ADB 引擎」中指定 `adb.exe` 路径）即可。

**2. Windows 双击运行时提示「Windows 已保护你的电脑」？**  
由于本项目为个人开源免费软件，未购买商业代码签名证书，首次运行可能触发系统 SmartScreen 提醒。点击弹窗中的 **「更多信息」→「仍要运行」** 即可正常启动。你也可以核对 Release 中的 `SHA256SUMS.txt` 或自行审查源码编译。

**3. 小米 / 华为 / OPPO / vivo 等手机安装时弹窗拦截？**  
请确认在手机开发者选项中同时打开了 **「USB 安装」**（不同品牌名称略有差异）；已获取 Root 权限的设备也可在 Winstall「偏好设置」中开启 **Root 静默安装**。

---

<details>
<summary>🛠️ 开发者指南（从源码构建与 CLI 命令行用法）</summary>

### 技术架构
- **核心引擎（`crates/winstall-core`）**：100% 纯 Rust 实现 ZIP / AXML / ARSC / VectorDrawable / XAPK / APKS / APKM 解析、兼容性判定、ADB 进程托管与安装流水线。
- **桌面界面（`crates/winstall-gui` + `ui/`）**：Tauri v2 原生壳 + Vue 3 + `miuix-vue` + `motion-v`（Folme 弹簧动效）。
- **命令行工具（`crates/winstall-cli`）**：独立零依赖纯 Rust CLI（`winstall-cli`）。

### 本地开发与构建

```bash
# 1. 构建前端资源
npm --prefix ui ci
npm --prefix ui run build

# 2. 运行核心测试
cargo test --workspace

# 3. 编译桌面端与命令行 Release 版本
cargo build --release --workspace
```

> Linux 下构建需安装系统依赖：`libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev patchelf libssl-dev`。

### 命令行工具示例

```bash
winstall-cli devices                         # 列出已连接设备与硬件信息
winstall-cli inspect ./app.apks              # 解析安装包信息
winstall-cli compat ./app.apks               # 检测与当前设备的兼容性
winstall-cli install ./app.apks --grant-all  # 高速安装并自动授权
winstall-cli apps --user-only                # 列出设备用户应用
```

</details>

---

<div align="center">
  <sub>MIT License · 纯本地运行 · 开源免费</sub>
</div>

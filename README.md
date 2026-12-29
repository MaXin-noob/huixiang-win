<div align="center">

# 回响 · Windows 客户端

**把回响网页版装进 Windows 桌面：双击打开，直接连上服务器。**

回响 Windows 客户端基于 Tauri 2，通过 WebView2 在线加载 <https://ts.xinmouren.cn>。网页功能更新无需重装客户端。首次加载页面和连接语音服务器需要联网。

[![Windows](https://img.shields.io/badge/Windows-10%20%2F%2011-0078d6?style=flat-square&logo=windows&logoColor=white)](https://www.microsoft.com/windows)
[![Tauri](https://img.shields.io/badge/Tauri-2-24c8db?style=flat-square&logo=tauri&logoColor=white)](https://tauri.app/)

[回响网页版](https://ts.xinmouren.cn) · [huixiang-web](https://github.com/MaXin-noob/huixiang-web) · [回响网关](https://github.com/MaXin-noob/huixiang-gateway) · [Android 客户端](https://github.com/youareanimal/huixiang) · [Releases](https://github.com/MaXin-noob/huixiang-win/releases)

</div>

---

## ✨ 为什么用回响 Windows 客户端

- **网页即最新**：客户端直接打开回响网页版，页面更新后无需重装客户端。
- **更像桌面应用**：独立的 Windows 窗口、系统托盘、全局快捷键、开机自启，随手就能呼出。
- **为语音而生**：麦克风与桌面通知权限开箱即用，还能显示「说话头像浮窗」。

## 🧩 功能一览

### 🪟 窗口与托盘

- 独立窗口打开回响网页版（默认 1280×800，最小 960×600），窗口标题「回响」。
- 系统托盘：关闭窗口时可选择最小化到托盘；托盘菜单有「显示窗口 / 静音 / 退出回响」，单击托盘图标显示窗口。
- 启动行为可选「正常 / 最大化 / 最小化」；可记住上次的窗口位置和大小。

### ⚙️ 客户端设置（设置 → 客户端）

- 默认关闭开机自启动，正常启动并记住窗口位置和大小。关闭窗口默认隐藏到托盘，可改为直接退出。
- 界面缩放：100% / 110% / 125%。
- 默认全局快捷键为 `Ctrl+Shift+M` 切换静音、`Ctrl+Shift+Space` 按住说话、`Ctrl+Shift+H` 显示或隐藏窗口。若与其他程序冲突，可点击录制新组合，按 Esc 取消。
- 说话头像浮窗默认开启，在屏幕左侧显示最多 5 人的中号头像。可选择 1–10 人、左 / 右、小 / 中 / 大，也可关闭。
- 客户端更新：可关闭「启动时自动检查更新」，也可随时点「检查更新」。

### 💡 其他

- 桌面通知与麦克风权限自动放行（仅主窗口）。
- 后台内存优化：最小化 / 隐藏到托盘时降低 WebView2 内存占用，恢复显示后还原。
- 站外链接用系统默认浏览器打开；右键菜单已禁用，Ctrl+V 粘贴等快捷键不受影响。
- 在线更新：启动约 5 秒后自动检查新版本，弹窗确认后下载安装并自动重启；下载源 CloudBase 云存储优先、GitHub Releases 兜底。

## 🚀 快速开始

### 下载与安装

1. 到 [Releases](https://github.com/MaXin-noob/huixiang-win/releases) 下载最新的 `huixiang_<版本>_x64-setup.exe`。
2. 双击安装包，按提示完成安装；安装完成后自动启动「回响」。
3. 进入回响网页版后，按页面提示连接服务器（支持游客身份进入）。

**系统要求**：Windows 10 / 11（x64），系统自带 WebView2 Runtime；建议使用最新版 Windows。

### 更新

客户端启动约 5 秒后会自动检查新版本并弹窗提示；也可以在「设置 → 客户端」里手动「检查更新」。卸载可在 Windows 「设置 → 应用」中完成。

## 🧱 技术栈

客户端使用 [Tauri 2](https://tauri.app/) 构建，安装包为 NSIS；界面与业务逻辑全部来自回响网页版。

## 本地开发与构建

在 Windows 上准备 WebView2、Visual Studio C++ 构建工具和 Windows SDK。与[发布工作流](.github/workflows/release.yml)一致，使用 Node.js 22、npm 和稳定版 Rust（MSVC 工具链）。在客户端仓库根目录执行以下命令。

```powershell
npm ci
npm run dev
```

开发模式默认加载线上网页。若已单独启动本地 Web 前端，可在启动客户端前将当前 PowerShell 会话的 `$env:HUIXIANG_URL` 设为 `'http://localhost:5173'`。只使用可信入口。更换入口不会扩展原生权限，[客户端设置](src-tauri/capabilities/client-settings.json)和[说话浮窗](src-tauri/capabilities/speaking.json)仅允许主窗口的本地上下文和指定线上来源调用，本地开发站点可能无法调用这些功能。

客户端将设置和窗口状态分别写入应用配置目录的 `client-settings.json` 和 `window-state.json`。本地联调时可用 `HUIXIANG_CONFIG_DIR` 指定独立配置目录，用 `HUIXIANG_WEBVIEW_DATA_DIR` 单独隔离网页数据。

### 验证与打包

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
npm run build -- --no-bundle
```

第二条命令只编译程序。运行 `npm run build` 可生成 NSIS 安装包，默认输出到 `src-tauri/target/release/bundle/nsis/`。项目启用了更新签名，完整打包需配置签名私钥。正式发布由工作流注入签名配置，版本标签应与 `package.json`、`src-tauri/Cargo.toml` 和 `src-tauri/tauri.conf.json` 一致。

## 📦 相关仓库

| 仓库 | 说明 |
| :--- | :--- |
| [huixiang-win](https://github.com/MaXin-noob/huixiang-win) | 本仓库：回响 Windows 客户端 |
| [huixiang-web](https://github.com/MaXin-noob/huixiang-web) | 回响网页版（React 前端） |
| [huixiang-gateway](https://github.com/MaXin-noob/huixiang-gateway) | 回响网关与 TeamSpeak 协议实现 |
| [huixiang（Android）](https://github.com/youareanimal/huixiang) | 「回响」Android 客户端 |

## 📄 许可证

许可证信息参见 [huixiang-web](https://github.com/MaXin-noob/huixiang-web) 仓库。

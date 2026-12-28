<div align="center">

# 回响 · Windows 客户端

**把回响网页版装进 Windows 桌面：双击打开，直接连上服务器。**

回响 Windows 客户端是回响网页版的桌面壳：基于 Tauri 2，直接打开 <https://ts.xinmouren.cn>。网页怎么更新，客户端打开就是最新版——不用下载前端资源，也不用为每次网页改动重新安装。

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

- 开机自启动；关闭窗口时「最小化到托盘」或「直接退出」。
- 界面缩放：100% / 110% / 125%。
- 全局快捷键：静音、按住说话、显示 / 隐藏窗口；点击录制、Esc 取消，默认可直接使用。
- 说话头像浮窗：有人说话时在屏幕边缘显示说话成员头像（1–10 人、左 / 右、小 / 中 / 大可选，可关闭）。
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

开发、构建与验证说明见源码注释（`src-tauri/`、`scripts/`）。

## 📦 相关仓库

| 仓库 | 说明 |
| :--- | :--- |
| [huixiang-win](https://github.com/MaXin-noob/huixiang-win) | 本仓库：回响 Windows 客户端 |
| [huixiang-web](https://github.com/MaXin-noob/huixiang-web) | 回响网页版（React 前端） |
| [huixiang-gateway](https://github.com/MaXin-noob/huixiang-gateway) | 回响网关与 TeamSpeak 协议实现 |
| [huixiang（Android）](https://github.com/youareanimal/huixiang) | 「回响」Android 客户端 |

## 📄 许可证

许可证信息参见 [huixiang-web](https://github.com/MaXin-noob/huixiang-web) 仓库。

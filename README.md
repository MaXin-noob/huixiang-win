# 回响 Windows 客户端（huixiang-win）

Tauri 2 薄壳桌面客户端：**不打包任何前端资源**，直接远程加载回响 Web（<https://ts.xinmouren.cn>）。网页怎么更新，客户端打开就是最新版本；壳只负责窗口、麦克风权限与站外链接的系统浏览器打开。

- 应用标识：`cn.xinmouren.huixiang`
- 版本：`0.1.2`
- 程序/安装包名：`huixiang`（主程序 `huixiang.exe`，NSIS 安装包 `huixiang_<版本>_x64-setup.exe`）；窗口标题仍为「回响」，应用标识与在线更新配置不变
- 主窗口：标题「回响」、默认 1280×800、最小 960×600
- 安装包：NSIS（`src-tauri/target/release/bundle/nsis/`），同时生成 updater 签名（`.sig`）
- 在线更新：GitHub Releases（`MaXin-noob/huixiang-win`）

## 目录结构

```text
huixiang-win/
├─ package.json                  # 仅包含 @tauri-apps/cli，不含前端依赖
├─ scripts/verify-cdp.mjs        # 打包产物实测脚本（WebView2 远程调试 + CDP）
├─ docs/verification/            # 实测截图
└─ src-tauri/
   ├─ Cargo.toml                 # tauri 2 + tauri-plugin-opener/dialog/updater
   ├─ build.rs
   ├─ tauri.conf.json            # frontendDist 直接是远程 URL；NSIS 打包配置
   ├─ capabilities/default.json  # 主窗口能力集：permissions 为空
   ├─ icons/                     # 由 huixiang-web/public/icons/icon-512.png 生成
   └─ src/
      ├─ main.rs
      └─ lib.rs                  # 窗口创建、导航/新窗口拦截、麦克风/通知权限放行、客户端标记与禁用右键、启动检查更新
```

## 相对 KUKO 的复用与差异

复用（仅框架/配置层面）：

- Tauri 2 工程布局与 `Cargo.toml` 的 `_lib` 命名、`profile.release`（LTO / strip / panic=abort）优化配置；
- `on_permission_request` 仅在 `main` 窗口放行指定权限的写法（本客户端放行 `Microphone` 与 `Notifications`）；
- `tauri-plugin-opener` 作为系统浏览器打开方式；
- `tauri-plugin-updater` 的 GitHub Releases 更新思路（签名密钥与端点独立，不复用 KUKO 的密钥/渠道）；
- NSIS 打包配置（installer/uninstaller 图标、`targets: ["nsis"]`）。

未复用：KUKO 的前端 UI 与业务代码、speaking-overlay 浮窗、CloudBase/RTC 依赖、`kio` 相关能力。

与 KUKO 的不同：

- 不打包 dist，`tauri.conf.json` 的 `build.frontendDist` 直接是 `https://ts.xinmouren.cn`，窗口由 Rust 在 setup 里创建；
- updater 走本仓库自己的签名公钥与 GitHub Releases（`releases/latest/download/latest.json`），并随 `createUpdaterArtifacts: true` 生成签名产物；
- capability 不授予任何 Tauri API 权限（`permissions: []`），远程网页无法调用壳的任何 IPC 能力；客户端标记、禁用右键、通知放行都在 Rust 侧完成；

## 壳的行为

| 关注点 | 实现 |
| --- | --- |
| 启动地址 | 固定 `https://ts.xinmouren.cn/`；开发期可用环境变量 `HUIXIANG_URL` 覆盖（仅 http/https） |
| 窗口 | 标题「回响」、1280×800、最小 960×600 |
| 麦克风 | `on_permission_request`：仅 `main` 窗口的 `PermissionKind::Microphone` 自动 Allow，其余权限走 WebView2 默认流程 |
| 桌面通知 | 同上，仅 `main` 窗口的 `PermissionKind::Notifications` 自动 Allow；远程页面可直接使用 `Notification` |
| 客户端标记 | `initialization_script` 注入 `window.__HUIXIANG_CLIENT__ = { version, platform: 'windows' }`（版本取 Cargo 包版本），网页版不受影响 |
| 右键菜单 | `initialization_script` 捕获并 `preventDefault()` `contextmenu`，仅客户端窗口生效；不拦截键盘事件，Ctrl+V 粘贴正常 |
| 导航 | 与入口同源（协议+主机+端口）放行；站外 http/https/mailto 用系统默认浏览器打开并取消应用内导航 |
| `window.open` / `target="_blank"` | 一律用系统浏览器打开并拒绝在壳内新开窗口（`NewWindowResponse::Deny`） |
| 数据持久化 | WebView2 默认用户数据目录，登录态与浏览器类似保存在本地 |
| 自动更新 | 启动约 5 秒后异步请求 `https://github.com/MaXin-noob/huixiang-win/releases/latest/download/latest.json`；发现新版本时弹原生对话框（「立即更新」/「稍后」），确认后下载并运行 NSIS 安装包（`installMode: passive`），安装完成后自动重启。检查失败只在日志记录，不影响使用 |

## 开发与构建

前置：Windows 10/11（WebView2 Runtime）、Node 22+、Rust stable（MSVC 工具链）。

```bash
npm install
npm run build        # 等价于 tauri build：编译 Rust + 生成 NSIS 安装包
npm run dev          # 开发模式运行（远程加载 ts.xinmouren.cn）
```

产物：

- 可执行文件：`src-tauri/target/release/huixiang.exe`
- NSIS 安装包：`src-tauri/target/release/bundle/nsis/huixiang_0.1.2_x64-setup.exe`
- updater 签名：`huixiang_0.1.2_x64-setup.exe.sig`

环境变量（仅本地开发/排查）：

- `HUIXIANG_URL`：覆盖入口地址（例如 `http://localhost:5173` 对接本地前端）。
- `HUIXIANG_DEBUG_PORT`：为 WebView2 打开远程调试端口（如 `9222`），仅在本地排查/自动化验证时使用，不要在正式使用中设置。

## 实测方法

```bash
node scripts/verify-cdp.mjs            # 启动 exe → 检查页面 URL/标题 → 测麦克风 → 测屏幕共享 → 截图 → 结束进程
node scripts/verify-cdp.mjs --skip-display --test-notification   # 跳过屏幕共享，额外测试一条桌面通知
```

脚本通过 `HUIXIANG_DEBUG_PORT` 让 Rust 侧为 WebView2 追加 `--remote-debugging-port=<port>`，再用 CDP 读取页面信息并调用 `getUserMedia` / `getDisplayMedia`、检查客户端标记/右键/通知权限；不会移动鼠标或键盘。实测结果见下文与 `docs/verification/`。

## 实测结果（2026-12-26，本机）

构建（`npm run build`，Tauri CLI 2.13.1 / tauri 2.13.1 / rustc 1.100.1）：

- 成功；`cargo test` 4 个 URL 策略单元测试全部通过；`cargo check` 通过（本机未安装 clippy 组件，未运行 clippy）。
- 可执行文件：`src-tauri/target/release/huixiang-win.exe`，4,386,304 字节（sha256 `172abcbcf3791007cbb294facf2e71a17c1151c2ccb7d0c51f6491278c8e8ee4`）。
- NSIS 安装包：`src-tauri/target/release/bundle/nsis/回响_0.1.0_x64-setup.exe`，1,468,393 字节 / 1.40 MiB（sha256 `d26e9cb259e3a4868b81f7644c3a1bbaa4c786b0f5c9e2f3fda29483349e40af`）。

运行时（`node scripts/verify-cdp.mjs`，本机 WebView2 Runtime 159）：

- 启动后实际加载 `https://ts.xinmouren.cn/`，页面标题 `回响 · 网页版`，`readyState=complete`，渲染出 MyTeamSpeak 登录 / 游客登录页面；截图见 `docs/verification/app-home.png`。
- 主窗口操作系统标题为「回响」（经进程窗口标题确认）。
- UA 为 `Chrome/159.0.0.0 Safari/537.36 Edg/159.0.0.0`（WebView2）。
- 设备枚举到 `audioinput` / `videoinput` / `audiooutput`。
- **麦克风**：`navigator.mediaDevices.getUserMedia({audio:true})` 成功返回 1 条音轨（默认麦克风 `VGN ZHOU`），48 kHz、单声道；权限由 `on_permission_request` 对 `main` 窗口自动放行，未出现权限弹窗。
  - 抓取到的音轨后已立即停止，仅验证采集权限。
- **屏幕共享**：`navigator.mediaDevices.getDisplayMedia({video:true})` 在 9 秒内保持 pending（既不 resolve 也不 reject），期间系统窗口列表里没有出现屏幕选择器窗口，页面 JS 仍可响应（`readyState=complete`）；关闭应用后状态恢复。结论：当前 Tauri/WebView2 壳内屏幕共享**不可用（挂起）**，与已知的 WebView2 `getDisplayMedia` 问题一致（[WebView2Feedback #5763](https://github.com/MicrosoftEdge/WebView2Feedback/issues/5763)、[Dorion #497](https://github.com/SpikeHD/Dorion/issues/497)），第一版不承诺屏幕共享。
- 站外链接 / `window.open` 拦截：URL 策略由 `cargo test` 覆盖（同源放行、异源/异协议/异端口拦截、仅 http/https/mailto 交给系统浏览器）；为避免在用户机器上拉起真实浏览器，未做点了就打开系统浏览器的实机点击验证。
- 远程页面中 `window.__TAURI_INTERNALS__` 存在，但 capability `permissions: []`，未授予任何 Tauri IPC 能力。

测试脚本启动应用窗口约 10–25 秒后自动 `taskkill` 结束，不移动鼠标键盘；如手动运行，窗口会短暂出现在桌面上。

## 在线更新与发布（0.1.1 起）

- 更新渠道：GitHub Releases（公开仓库 `MaXin-noob/huixiang-win`）。`src-tauri/tauri.conf.json` 中：
  - `bundle.createUpdaterArtifacts: true`（构建时生成 NSIS 安装包的 `.sig` 签名）；
  - `plugins.updater.endpoints: ["https://github.com/MaXin-noob/huixiang-win/releases/latest/download/latest.json"]`；
  - `plugins.updater.pubkey`：minisign 签名公钥（已写进仓库配置，**私钥不入库**）；
  - `plugins.updater.windows.installMode: "passive"`（静默安装并显示进度；NSIS 安装完成后会自动重新拉起新版本）。
- 签名密钥：本机生成于 `%USERPROFILE%\.tauri\huixiang-win.key`（私钥，带密码）与同名 `.pub`（公钥）。发布前需在 GitHub 仓库 **Settings → Secrets and variables → Actions** 配置：
  - `TAURI_SIGNING_PRIVATE_KEY`：私钥文件的完整内容（或文件路径）；
  - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`：私钥密码。
  私钥与密码只保存在本机/Secrets，不要提交到仓库或写进日志。
- 发布流程（需发版许可后执行）：
  1. 同步升级 `package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` 的版本号；
  2. 提交并推送 `main`，创建并推送 tag（如 `v0.1.2`）；
  3. `.github/workflows/release.yml` 在 `v*` tag 上运行：Windows runner 上跑 `cargo test`、用 `tauri-action` 构建 NSIS 安装包 + `.sig` 并发布 GitHub Release（含 `latest.json`）；
  4. 已安装的旧版客户端启动后约 5 秒检查更新 → 弹窗确认 → 下载安装 → 自动重启。
- 说明：更新端点是 `releases/latest`（不会指向 draft / prerelease），所以 workflow 中 `releaseDraft: false`、`prerelease: false`；仅网页版内容变更时不需要发客户端新版（壳远程加载网页）。

## 实测结果（2026-12-27，0.1.1，本机）

- 构建（Tauri CLI 2.13.1 / tauri 2.13.1）：`cargo test` 6 个测试通过（含客户端标记/右键脚本、权限白名单）；release 构建成功，产出 `回响_0.1.1_x64-setup.exe`（1.83 MiB）与同名 `.sig`。
- 运行时（`node scripts/verify-cdp.mjs --skip-display --test-notification`）：
  - 实际加载 `https://ts.xinmouren.cn/`，标题 `回响 · 网页版`；
  - `window.__HUIXIANG_CLIENT__` 为 `{ version: "0.1.1", platform: "windows" }`；
  - 合成 `contextmenu` 事件 `defaultPrevented=true`；Ctrl+V 键盘事件未被拦截（`defaultPrevented=false`）；
  - `Notification` 受支持，权限 `default → granted`，测试通知弹出成功（`shown: true`）；
  - 麦克风采集仍成功（1 条音轨，48kHz 单声道）。
- 在线更新：当前尚无 GitHub Release，启动日志为 `检查更新失败: Could not fetch a valid release JSON from the remote`，属预期（静默失败，不影响使用）；真实「发现新版本 → 确认 → 下载安装 → 重启」链路要在首次发版后才能端到端验证。
- 排查备注（2026-12-27）：验证时发现本机 WebView2 用户数据目录（`%LOCALAPPDATA%\cn.xinmouren.huixiang\EBWebView`）曾因调试中强杀进程而损坏，启动报 `WebView2 error: ... HRESULT(0x800700AA) "请求的资源在使用中。"`；已把损坏目录改名备份（`EBWebView.broken-20261227`）并重置为全新目录后恢复正常。测试脚本结束时用 `taskkill /PID <pid> /T /F` 树杀，避免遗留 `msedgewebview2.exe` 占用该目录。

## 实测结果（2026-12-27，0.1.2，本机）

- **改名原因**：GitHub Release 上传资产时会剥掉文件名里的非 ASCII 字符，0.1.1 的 `回响_0.1.1_x64-setup.exe` 被存成 `_0.1.1_x64-setup.exe`。0.1.2 起 `tauri.conf.json` 的 `productName` 与 `mainBinaryName` 都改为 `huixiang`，安装包与主程序统一以 `huixiang` 命名；`identifier`（`cn.xinmouren.huixiang`）、窗口标题「回响」、远程 URL、图标与 updater 配置保持不变。
- 构建（Tauri CLI 2.13.1 / tauri 2.13.1）：`cargo test` 6 个测试通过；`cargo check` 通过；release 构建成功，产出 `huixiang_0.1.2_x64-setup.exe` 与同名 `.sig`，主程序为 `huixiang.exe`。
- 运行时（`node scripts/verify-cdp.mjs --skip-display`）：窗口标题「回响」、实际加载 `https://ts.xinmouren.cn/`、`window.__HUIXIANG_CLIENT__` 为 `{ version: "0.1.2", platform: "windows" }`、麦克风采集成功。
- 升级链备注：Tauri NSIS 的安装目录与卸载注册表项按 `productName` 生成（`%LOCALAPPDATA%\<productName>`、`Software\Microsoft\Windows\CurrentVersion\Uninstall\<productName>`）。从 0.1.1 自动更新到 0.1.2 时，新安装会落到 `%LOCALAPPDATA%\huixiang`，旧版的 `回响` 目录与卸载项不会自动删除（不影响运行与后续更新，可在「应用和功能」里手动卸载旧的「回响」项）。应用标识与签名公钥未变，updater 仍能完成发现新版本、下载校验与安装重启。

## 已知限制 / TODO

- 屏幕共享：WebView2 的 `getDisplayMedia` 当前挂起不可用（见「实测结果」）。后续可评估 WebView2 的 `ScreenCaptureStarting` 事件 / 原生采集，或等上游修复。
- 自动更新：已接入 GitHub Releases 渠道（签名密钥本机生成、需先配置 Secrets 并发版）；尚未经过一次真实版本升级实测。
- 托盘、全局快捷键、单实例锁、开机自启：未做。
- 自定义标题栏/图标以外的高级桌面集成：未做。
- 代码签名：未做，安装包为未签名 NSIS。

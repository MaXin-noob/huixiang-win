# 回响 Windows 客户端（huixiang-win）

Tauri 2 薄壳桌面客户端：**不打包任何前端资源**，直接远程加载回响 Web（<https://ts.xinmouren.cn>）。网页怎么更新，客户端打开就是最新版本；壳只负责窗口、麦克风权限与站外链接的系统浏览器打开。

- 应用标识：`cn.xinmouren.huixiang`
- 版本：`0.1.6`
- 程序/安装包名：`huixiang`（主程序 `huixiang.exe`，NSIS 安装包 `huixiang_<版本>_x64-setup.exe`）；窗口标题仍为「回响」，应用标识与在线更新配置不变
- 主窗口：标题「回响」、默认 1280×800、最小 960×600
- 安装包：NSIS（`src-tauri/target/release/bundle/nsis/`），同时生成 updater 签名（`.sig`）
- 在线更新：GitHub Releases（`MaXin-noob/huixiang-win`）

## 目录结构

```text
huixiang-win/
├─ package.json                  # 仅包含 @tauri-apps/cli，不含前端依赖
├─ scripts/verify-cdp.mjs        # 打包产物实测脚本（WebView2 远程调试 + CDP）
├─ scripts/verify-speaking-overlay.mjs  # 说话头像浮窗实测脚本（CDP 注入 talking 成员 + Win32 校验浮窗）
├─ scripts/win-overlay-probe.ps1 # Win32 浮窗探针（窗口样式/位置/置顶/命中测试/截图）
├─ docs/verification/            # 实测截图
└─ src-tauri/
   ├─ Cargo.toml                 # tauri 2 + tauri-plugin-opener/dialog/updater
   ├─ build.rs
   ├─ tauri.conf.json            # frontendDist 直接是远程 URL；NSIS 打包配置
   ├─ capabilities/default.json  # 主窗口能力集：permissions 为空
   ├─ capabilities/speaking.json # 说话浮窗桥接：仅 main 窗口（local + remote https://ts.xinmouren.cn）可调用 set_speaking_users
   ├─ capabilities/client-settings.json # 设置页能力集：仅 main 窗口可调用 client_* 命令
   ├─ permissions/client-settings.toml  # allow-client-*-settings 命令白名单（设置读写/检查更新/快捷键录制）
   ├─ permissions/speaking.toml  # allow-set-speaking-users 命令白名单（仅 set_speaking_users）
   ├─ icons/                     # 由 huixiang-web/public/icons/icon-512.png 生成
   └─ src/
      ├─ main.rs
      ├─ lib.rs                  # 窗口创建、导航/新窗口拦截、麦克风/通知权限放行、客户端标记与禁用右键、启动检查更新
      ├─ memory.rs               # 后台空闲（最小化/失焦/托盘）时把主窗口 WebView2 设为 Low 内存档位，恢复时回 Normal
      ├─ settings.rs             # 「设置 → 客户端」读写/校验、窗口状态持久化、全局快捷键与开机自启
      ├─ speaking_slots.rs       # 说话头像浮窗的槽位分配（防闪烁）与空闲计时
      └─ speaking_overlay.rs     # 说话头像浮窗：DOM 影子观察桥接 + 无边框置顶透明穿透窗口（按需创建/空闲销毁）+ 脚本注入
```

## 相对 KUKO 的复用与差异

复用（仅框架/配置层面）：

- Tauri 2 工程布局与 `Cargo.toml` 的 `_lib` 命名、`profile.release`（LTO / strip / panic=abort）优化配置；
- `on_permission_request` 仅在 `main` 窗口放行指定权限的写法（本客户端放行 `Microphone` 与 `Notifications`）；
- `tauri-plugin-opener` 作为系统浏览器打开方式；
- `tauri-plugin-updater` 的 GitHub Releases 更新思路（签名密钥与端点独立，不复用 KUKO 的密钥/渠道）；
- NSIS 打包配置（installer/uninstaller 图标、`targets: ["nsis"]`）。
- 说话头像浮窗的交互与视觉：左侧边缘垂直居中、最多 5 人、无边框透明置顶不抢焦点鼠标穿透、说话光晕动画、圆形头像回退首字母色块、昵称单行省略（参考 KUKO 的 `speaking-overlay.html` / `speaking-overlay.css` / `SpeakingOverlay.tsx`）。

未复用：KUKO 的前端 UI 与业务代码、KUKO 版 speaking-overlay 的工程接线（本地 HTML 入口、Vite 多页构建、前端 `invoke/permission` 权限声明，回响是远程 URL 薄壳，改为 Rust 侧 `about:blank` 浮窗 + 初始化脚本渲染）、CloudBase/RTC 依赖、`kio` 相关能力。

与 KUKO 的不同：

- 不打包 dist，`tauri.conf.json` 的 `build.frontendDist` 直接是 `https://ts.xinmouren.cn`，窗口由 Rust 在 setup 里创建；
- updater 走本仓库自己的签名公钥与两个更新源：CloudBase 云存储的 `updates/latest.json`（第一优先）与 GitHub Releases 的 `releases/latest/download/latest.json`（兜底），并随 `createUpdaterArtifacts: true` 生成签名产物；
- 默认 capability 不授予任何 Tauri API 权限（`permissions: []`）；另新增 `speaking-overlay` capability（窗口 `main`、仅 `allow-set-speaking-users` → 仅 `set_speaking_users` 一个命令、`remote.urls` 精确为 `["https://ts.xinmouren.cn"]`），用于网页把当前说话成员上报给浮窗。生产构建下 Tauri 把 `frontendDist` 指向的 `https://ts.xinmouren.cn` 判定为本地上下文（`is_local_url`），所以同时声明 `local: true`（开发构建下该页面是 remote 来源，靠 remote 规则放行）；其他窗口/其他来源均不可调用该命令。客户端标记、禁用右键、通知放行都在 Rust 侧完成；

## 壳的行为

| 关注点 | 实现 |
| --- | --- |
| 启动地址 | 固定 `https://ts.xinmouren.cn/`；开发期可用环境变量 `HUIXIANG_URL` 覆盖（仅 http/https） |
| 窗口 | 标题「回响」、1280×800、最小 960×600 |
| 麦克风 | `on_permission_request`：仅 `main` 窗口的 `PermissionKind::Microphone` 自动 Allow，其余权限走 WebView2 默认流程 |
| 桌面通知 | 同上，仅 `main` 窗口的 `PermissionKind::Notifications` 自动 Allow；远程页面可直接使用 `Notification` |
| 客户端标记 | `initialization_script` 注入 `window.__HUIXIANG_CLIENT__ = { version, platform: 'windows' }`（版本取 Cargo 包版本），网页版不受影响 |
| 右键菜单 | `initialization_script` 捕获并 `preventDefault()` `contextmenu`，仅客户端窗口生效；不拦截键盘事件，Ctrl+V 粘贴正常 |
| 说话头像浮窗 | 注入到网页的桥接脚本观察 `.sh-member.talking`，取 `.sh-member-name` 昵称与头像 `img`（相对地址按页面地址解析）；变化时防抖调用 IPC `set_speaking_users`（最多上报 10 人、空列表隐藏）。壳显示 `speaking-overlay` 浮窗：透明无边框、置顶、不抢焦点、鼠标穿透、跳过任务栏/Alt+Tab、贴靠左/右边缘垂直居中（默认左，距边 10 逻辑像素）、小/中/大档位（默认中 208×380 逻辑像素），头像是圆形成说话光晕，无头像/加载失败回退首字母色块，昵称按 `textContent` 写入并单行省略；浮窗页面为 `about:blank`，每次更新先重放幂等的初始化脚本再渲染。**浮窗不再启动常驻**：首次有人说话时才在后台线程按需创建（避免阻塞同步 IPC 命令），隐藏后空闲 30 秒销毁窗口与它的 WebView2，再次说话时重建；人数由客户端设置决定（1–10，默认 5） |
| 内存优化 | 主窗口最小化/隐藏到托盘等后台状态时，把主窗口的 WebView2 设为 `Low` 内存档位（`SetMemoryUsageTargetLevel`，只切 Low/Normal，**不启用** `TrySuspend`/Suspend，避免语音采集/直播共享断流）；窗口恢复显示后回到 `Normal`。浮窗按需创建 + 空闲销毁（见上一行） |
| 导航 | 与入口同源（协议+主机+端口）放行；站外 http/https/mailto 用系统默认浏览器打开并取消应用内导航 |
| `window.open` / `target="_blank"` | 一律用系统浏览器打开并拒绝在壳内新开窗口（`NewWindowResponse::Deny`） |
| 数据持久化 | WebView2 默认用户数据目录，登录态与浏览器类似保存在本地 |
| 自动更新 | 启动约 5 秒后异步请求更新端点（`plugins.updater.endpoints` 按顺序：① CloudBase 云存储 `huixiang-updates/updates/latest.json`，② GitHub Releases `latest.json` 兜底；第一个返回有效 release 的生效）；发现新版本时弹原生对话框（「立即更新」/「稍后」），确认后下载并运行 NSIS 安装包（`installMode: passive`），安装完成后自动重启。检查失败只在日志记录，不影响使用 |

## 开发与构建

前置：Windows 10/11（WebView2 Runtime）、Node 22+、Rust stable（MSVC 工具链）。

```bash
npm install
npm run build        # 等价于 tauri build：编译 Rust + 生成 NSIS 安装包
npm run dev          # 开发模式运行（远程加载 ts.xinmouren.cn）
```

产物：

- 可执行文件：`src-tauri/target/release/huixiang.exe`
- NSIS 安装包：`src-tauri/target/release/bundle/nsis/huixiang_0.1.6_x64-setup.exe`
- updater 签名：`huixiang_0.1.6_x64-setup.exe.sig`

环境变量（仅本地开发/排查）：

- `HUIXIANG_URL`：覆盖入口地址（例如 `http://localhost:5173` 对接本地前端）。
- `HUIXIANG_DEBUG_PORT`：为 WebView2 打开远程调试端口（如 `9222`），仅在本地排查/自动化验证时使用，不要在正式使用中设置。
- `HUIXIANG_WEBVIEW_DATA_DIR`：为 WebView2 指定独立用户数据目录（自动化验证/排查用，避免污染正式登录态）。
- `HUIXIANG_OVERLAY_IDLE_RELEASE_MS`：仅排查/自动化验证用，覆盖浮窗隐藏后的空闲销毁延迟（毫秒；默认 30000，0 或非法值忽略）。

## 实测方法

```bash
node scripts/verify-cdp.mjs            # 启动 exe → 检查页面 URL/标题 → 测麦克风 → 测屏幕共享 → 截图 → 结束进程
node scripts/verify-cdp.mjs --skip-display --test-notification   # 跳过屏幕共享，额外测试一条桌面通知
node scripts/verify-speaking-overlay.mjs   # 说话头像浮窗实测：启动 exe → 注入 talking 成员 → 校验按需创建/显示/位置/样式/穿透/最多 5 人/隐藏与截图
```

脚本通过 `HUIXIANG_DEBUG_PORT` 让 Rust 侧为 WebView2 追加 `--remote-debugging-port=<port>`，再用 CDP 读取页面信息并调用 `getUserMedia` / `getDisplayMedia`、检查客户端标记/右键/通知权限；不会移动鼠标或键盘。实测结果见下文与 `docs/verification/`。

浮窗实测脚本用 `HUIXIANG_WEBVIEW_DATA_DIR` 隔离 WebView2 数据目录，注入 `.sh-member.talking` 假成员（CDP 先调用 `set_speaking_users` 验证 IPC 权限，再验证网页桥接的 DOM 观察），并用 `scripts/win-overlay-probe.ps1` 在 Win32 侧校验浮窗窗口样式/置顶/不抢焦点/鼠标穿透/位置尺寸，同时保存浮窗截图到 `docs/verification/speaking-overlay.png`（2 人）与 `speaking-overlay-5.png`（7 个 talking 成员时只显示 5 人）；全程不移动鼠标、不抢前台。初始无说话人时不再预先创建浮窗窗口（按需创建）。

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

- 更新渠道：CloudBase 云存储优先 + GitHub Releases 兜底（公开仓库 `MaXin-noob/huixiang-win`）。`src-tauri/tauri.conf.json` 中：
  - `bundle.createUpdaterArtifacts: true`（构建时生成 NSIS 安装包的 `.sig` 签名）；
  - `plugins.updater.endpoints`（数组，按顺序检查，第一个返回有效 release 的生效）：
    1. `https://mcp-d8g7q8ars1c8af365.api.tcloudbasegateway.com/v1/storages/object/huixiang-updates/updates/latest.json`（CloudBase 云存储，优先）
    2. `https://github.com/MaXin-noob/huixiang-win/releases/latest/download/latest.json`（GitHub Releases，兜底）
  - `plugins.updater.pubkey`：minisign 签名公钥（已写进仓库配置，**私钥不入库**）；
  - `plugins.updater.windows.installMode: "passive"`（静默安装并显示进度；NSIS 安装完成后会自动重新拉起新版本）。
- CloudBase 更新源：bucket `huixiang-updates`（公开读），对象 `updates/latest.json`（其中 `platforms.*.url` 指向 CloudBase 上的 exe）与 `updates/v<版本>/huixiang_<版本>_x64-setup.exe`，签名与 GitHub 那份完全相同。`scripts/publish-cloudbase-update.mjs` 负责把 latest.json 的 url 改写成 CloudBase 公开 URL 并上传（PUT，`Authorization: Bearer <API Key>`）。
- 签名密钥：本机生成于 `%USERPROFILE%\.tauri\huixiang-win.key`（私钥，带密码）与同名 `.pub`（公钥）。发布前需在 GitHub 仓库 **Settings → Secrets and variables → Actions** 配置：
  - `TAURI_SIGNING_PRIVATE_KEY`：私钥文件的完整内容（或文件路径）；
  - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`：私钥密码；
  - `CLOUDBASE_ENV_ID`：CloudBase 环境 ID（`mcp-d8g7q8ars1c8af365`）；
  - `CLOUDBASE_API_KEY`：CloudBase API Key（service_role，用于上传 CloudBase 更新源）。
  私钥与密码只保存在本机/Secrets，不要提交到仓库或写进日志。
- 发布流程（需发版许可后执行）：
  1. 同步升级 `package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` 的版本号；
  2. 提交并推送 `main`，创建并推送 tag（如 `v0.1.5`）；
  3. `.github/workflows/release.yml` 在 `v*` tag 上运行：Windows runner 上跑 `cargo test`、用 `tauri-action` 构建 NSIS 安装包 + `.sig` 并发布 GitHub Release（含 `latest.json`）；随后 `Publish update to CloudBase` 步骤把 `latest.json` 的 url 改写成 CloudBase 公开 URL 并上传 `updates/latest.json` 与 `updates/v<版本>/…exe`（第二更新源，下载优先）；
  4. 已安装的旧版客户端启动后约 5 秒检查更新 → 弹窗确认 → 下载安装 → 自动重启。
- 说明：更新端点是 `releases/latest`（不会指向 draft / prerelease），所以 workflow 中 `releaseDraft: false`、`prerelease: false`；仅网页版内容变更时不需要发客户端新版（壳远程加载网页）。
- NSIS 安装钩子：`bundle.windows.nsis.installerHooks` 指向 `src-tauri/nsis/installer-hooks.nsh`（UTF-8 with BOM）。用于 0.1.1 旧版升级后旧快捷方式仍指向旧 exe 的问题：迁移 `回响.lnk` 到新 `huixiang.exe`、update 模式补建 `huixiang.lnk`、清理旧 `%LOCALAPPDATA%\回响` 安装目录与旧卸载项（不触碰 `%LOCALAPPDATA%\cn.xinmouren.huixiang` 用户数据）。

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

## 实测结果（2026-12-27，0.1.2，说话头像浮窗，本机）

- 实现：网页侧桥接脚本由 `client_init_script` 注入，用 `MutationObserver` 观察 `.sh-member.talking`，取 `.sh-member-name` 昵称与头像 `img`（相对地址按页面地址解析），防抖后调用 IPC `set_speaking_users`（最多 5 人，空列表隐藏）。壳侧 `speaking_overlay.rs` 创建 `speaking-overlay` 浮窗（`about:blank` + 初始化脚本渲染），并注册 `set_speaking_users` 命令清洗输入；昵称只用 `textContent` 写入，头像只接受 http/https 绝对地址。
- 权限（最小化）：`permissions/speaking.toml` 只放行 `set_speaking_users` 一个命令；`capabilities/speaking.json` 只对 `main` 窗口生效，`remote.urls` 精确为 `["https://ts.xinmouren.cn"]`，权限仅 `allow-set-speaking-users`。**实测发现**：Tauri CLI 发布构建启用 `custom-protocol` feature 后，`get_app_url()` 返回 `frontendDist`（`https://ts.xinmouren.cn`）使 `is_local_url` 判为本地上下文，若 `local: false` 会在 release 下报 `Command set_speaking_users not allowed by ACL`（debug 下 `cargo build` 不启用该 feature，走 remote 判定所以能通过）；因此 capability 同时声明 `local: true` 与精确 remote URL（开发构建走 remote 规则，生产构建走 local 规则），其他窗口/来源仍无法调用。
- 窗口样式：tao 创建顶层窗口时总会带 `WS_EX_APPWINDOW`，`skip_taskbar` 只调用 `ITaskbarList::DeleteTab`；且 `show()` 会按缓存窗口标志重放扩展样式。壳在创建后与每次 `show()` 后调用 `GetWindowLongPtrW/SetWindowLongPtrW/SetWindowPos`（`windows-sys`，仅 Windows target）设置 `WS_EX_TOOLWINDOW`、清除 `WS_EX_APPWINDOW`，浮窗不在任务栏与 Alt+Tab 中出现。
- 页面脚本：`about:blank` 初始文档加载过快，WebView2 的 `initialization_script`（`AddScriptToExecuteOnDocumentCreated`）可能来不及对首个文档生效（实测浮窗页面 DOM 为空）；`apply_overlay` 每次 `eval` 时先重放带 `__huixiangSpeakingOverlayReady` 守卫的幂等初始化脚本，再调用 `window.__huixiangOverlaySet(json)` 渲染，`about:blank` 页面也能稳定显示头像。
- 构建与测试：`cargo test` 17 passed；`cargo check` 通过；`npx tauri build --no-bundle` 成功产出 `src-tauri/target/release/huixiang.exe`。
- 实机验证（`node scripts/verify-speaking-overlay.mjs`，release 版 `huixiang.exe`，独立 WebView2 数据目录）：**15/15 项通过**——页面为 `https://ts.xinmouren.cn/` 且注入脚本已运行；初始无说话人时浮窗隐藏；远程页面调用 `set_speaking_users` 返回 `ok`；注入 `.sh-member.talking` 后浮窗显示；窗口样式 `topmost=true, toolwindow=true, appwindow=false, layered=true, noactivate=true, transparent=true`；前台窗口不是浮窗（不抢焦点）；窗口位置 `left=10px`（逻辑 10px，距屏幕左边缘）、垂直居中（centerY=720 / 屏幕中心 720）、尺寸 208×380；浮窗中心点命中不是浮窗自身（鼠标穿透生效）；页面 7 个 talking 成员时只渲染 5 人；移除 talking 类后浮窗隐藏；全程未抢焦点。
- 截图：`docs/verification/speaking-overlay.png`（2 人）与 `docs/verification/speaking-overlay-5.png`（7 个 talking 成员时只显示 5 人）。截图由 Win32 探针在浮窗显示时抓取屏幕对应区域（分层透明窗口 `PrintWindow` 会得到空白图，已做回退）。

## 实测结果（2026-12-27，0.1.3，本机）

- 版本：0.1.3 为「说话头像浮窗」正式版本（功能与验证见上一节 0.1.2 浮窗实测）；`package.json`、`package-lock.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tauri.conf.json` 版本统一为 `0.1.3`，updater 配置、签名公钥与应用标识不变。
- 构建与测试（Tauri CLI 2.13.1 / tauri 2.13.1）：`cargo test` 17 passed；`cargo check` 通过；`npx tauri build --no-bundle` 成功产出 `src-tauri/target/release/huixiang.exe`（0.1.3，7,033,344 字节）。
- 运行时（`node scripts/verify-cdp.mjs --skip-display`）：实际加载 `https://ts.xinmouren.cn/`，标题「回响 · 网页版」，`window.__HUIXIANG_CLIENT__` 为 `{ version: "0.1.3", platform: "windows" }`，麦克风采集成功，右键默认行为已拦截、Ctrl+V 未被拦截、通知权限为 granted。
- 发布：推送 tag `v0.1.3` 触发 `.github/workflows/release.yml`，产出 `huixiang_0.1.4_x64-setup.exe`、同名 `.sig` 与 `latest.json`（版本 0.1.3）。

## 实测结果（2026-12-27，0.1.4，本机）

- 0.1.4：新增「设置 → 客户端」客户端专属设置（开机自启动、关闭窗口行为、启动行为、记住窗口状态、界面缩放 100/110/125、说话头像浮窗开关/人数 1–10/左右/大小、客户端更新检查、全局快捷键、托盘菜单）；并加入托盘不可用时的兜底（托盘图标不可见时关闭窗口直接退出，不再出现「关了窗口退不出去」）。
- 构建与测试：`cargo test` 35 passed；`cargo check` 通过；`npx tauri build --no-bundle` 成功。
- 发布：推送 tag `v0.1.4` 触发 `.github/workflows/release.yml`，产出 `huixiang_0.1.4_x64-setup.exe`、同名 `.sig` 与 `latest.json`（版本 0.1.4）。

## 实测结果（2026-12-27，0.1.4 + 内存优化，本机）

内存优化（随 0.1.5 发布）：

- 后台空闲（最小化/隐藏到托盘/失焦后）把主窗口 WebView2 设为 `Low` 内存档位（`ICoreWebView2_19::SetMemoryUsageTargetLevel`，只切 Low/Normal，不启用 `TrySuspend`/Suspend，避免影响语音采集/直播共享）；窗口恢复显示后切回 `Normal`。
- 说话头像浮窗不再启动常驻：首次有人说话时才按需创建（独立线程创建，避免同步 IPC 回调里阻塞主事件循环导致页面 invoke 死锁）；隐藏后空闲 30 秒销毁浮窗窗口与它的 WebView2，再次说话时重建。0.5 秒 linger、位置、尺寸与槽位排版保持不变。
- 构建与测试：`cargo test` 50 passed；`cargo check` 通过；`npx tauri build --no-bundle` 成功（`src-tauri/target/release/huixiang.exe`，7,454,208 字节）。
- 最小化内存实测（`.tmp/mem81/after-min2/result.json`）：初始 wsPrivate 120.2 MB；最小化 35 秒后 84.2 MB（约降 36 MB）；最小化 50 秒 84.6 MB；恢复窗口 5/10 秒 85.2/86.4 MB；日志 `WebView2 内存档位已设为 Low/Normal（窗口 main）`。
- 浮窗按需创建/释放实测（`.tmp/mem81/after-overlay/result.json`，`HUIXIANG_OVERLAY_IDLE_RELEASE_MS=8000`）：初始无浮窗窗口、7 个 WebView2 进程 wsPrivate 110.5 MB；首次说话后按需创建（耗时约 97ms）显示时 140.8 MB；隐藏后空闲 8 秒销毁回到 7 个进程 115.1 MB；再次说话重建（约 86ms）显示 139.2 MB、空闲销毁后 110.1 MB。
- 行为回归（`node scripts/verify-speaking-overlay.mjs`）：15/15 项通过；初始无说话人不创建浮窗窗口；注入 talking 后按需创建并显示，置顶/跳过任务栏/不抢焦点/分层透明/鼠标穿透/左侧 10px/垂直居中/208×380/7 人只显示 5 人/隐藏均通过。

## 实测结果（2026-12-27，0.1.5，本机）

- 0.1.5：后台 WebView2 低内存优化（Low 档位）与说话头像浮窗按需创建/空闲销毁，另含浮窗槽位渲染防闪烁与托盘右键菜单上移；版本号在 `package.json`、`package-lock.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tauri.conf.json` 同步为 `0.1.5`，应用标识与更新配置不变。
- 验证：`cargo test` 50 passed；`cargo check` 通过；`npx tauri build --no-bundle` 成功；内存与浮窗实测见上一节。
- 发布：推送 tag `v0.1.5` 触发 `.github/workflows/release.yml`，产出 `huixiang_0.1.5_x64-setup.exe`、同名 `.sig` 与 `latest.json`（版本 0.1.5）；latest.json 两个平台 url 为 `https://github.com/MaXin-noob/huixiang-win/releases/download/v0.1.5/...` 直链（非 api.github.com）。

## 实测结果（2026-12-28，0.1.6，本机）

- 0.1.6：修复 0.1.1 旧版升级后旧快捷方式仍指向旧 exe 的问题（`src-tauri/nsis/installer-hooks.nsh` + `tauri.conf.json` 的 `bundle.windows.nsis.installerHooks`）：升级安装时迁移 `回响.lnk`（桌面 + 开始菜单）指向新 `huixiang.exe`，update 模式补建 `huixiang.lnk`，并清理旧 `%LOCALAPPDATA%\回响` 安装目录与旧卸载项（不触碰 `%LOCALAPPDATA%\cn.xinmouren.huixiang` 用户数据）。
- 验证（完整模拟 0.1.1 → 0.1.6 升级）：静默装 v0.1.1 旧包 → 桌面/开始菜单出现指向 `...\回响\huixiang-win.exe` 的 `回响.lnk` → 用 updater 同款 `/passive /UPDATE` 跑 `huixiang_0.1.6_x64-setup.exe` → `回响.lnk` 目标改为 `...\huixiang\huixiang.exe`、桌面/开始菜单 `huixiang.lnk` 出现、旧 `%LOCALAPPDATA%\回响` 目录与 `Uninstall\回响` 注册表项消失、`Uninstall\huixiang` 升为 0.1.6、用户数据目录 marker 未被删。
- 构建：`cargo test` 50 passed；`cargo check` 通过；`npx tauri build --bundles nsis` 成功产出 `huixiang_0.1.6_x64-setup.exe`（2.28 MiB）与 `.sig`。

## 已知限制 / TODO

- 屏幕共享：WebView2 的 `getDisplayMedia` 当前挂起不可用（见「实测结果」）。后续可评估 WebView2 的 `ScreenCaptureStarting` 事件 / 原生采集，或等上游修复。
- 自动更新：已接入 GitHub Releases 渠道（签名密钥本机生成、需先配置 Secrets 并发版）；尚未经过一次真实版本升级实测。
- 单实例锁：未做（托盘、全局快捷键、开机自启已随 0.1.4 支持）。
- 自定义标题栏/图标以外的高级桌面集成：未做。
- 代码签名：未做，安装包为未签名 NSIS。

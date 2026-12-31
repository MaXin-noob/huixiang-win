use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{NewWindowResponse, PermissionKind, PermissionResponse};
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, State, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as AutostartExt};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_global_shortcut::{
    GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState,
};
use tauri_plugin_updater::{Update, UpdaterExt};

mod memory;
mod settings;
mod speaking_overlay;
mod speaking_slots;

use settings::{
    config_file_path, load_settings, load_window_state, save_settings, save_window_state,
    startup_plan, CloseBehavior, ClientSettings, ShortcutRole, WindowState,
    MAX_OVERLAY_USERS, MIN_OVERLAY_USERS, SETTINGS_FILE, WINDOW_STATE_FILE,
};

/// 生产默认固定加载的回响 Web 地址。
const DEFAULT_URL: &str = "https://ts.xinmouren.cn/";

/// 开发期可用该环境变量覆盖入口地址（仅影响启动页及其同源放行范围）。
const URL_ENV: &str = "HUIXIANG_URL";

/// 仅用于本地排查/自动化验证：设置后为 WebView2 打开远程调试端口（如 9222）。
const DEBUG_PORT_ENV: &str = "HUIXIANG_DEBUG_PORT";

/// 仅用于本地排查/自动化验证：覆盖 WebView2 用户数据目录，避免与已安装实例共用同一份数据。
const DATA_DIR_ENV: &str = "HUIXIANG_WEBVIEW_DATA_DIR";

/// 仅用于本地排查/自动化验证：覆盖客户端设置与窗口状态的存放目录（默认 `app_config_dir()`）。
const CONFIG_DIR_ENV: &str = "HUIXIANG_CONFIG_DIR";

/// 启动后延迟多久再检查更新，避免和首屏加载抢时间。
const UPDATE_CHECK_DELAY: Duration = Duration::from_secs(5);

/// WebView2 默认参数（与 wry 保持一致），在其后追加调试参数。
const DEFAULT_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// 托盘图标 id。
const TRAY_ID: &str = "huixiang-tray";

/// 主窗口 label。
const MAIN_LABEL: &str = "main";

/// 客户端运行期状态：设置、窗口几何、快捷键录入状态。
pub(crate) struct AppState {
    /// 当前已应用的客户端设置（内存快照，与 `client-settings.json` 保持一致）。
    pub(crate) settings: Mutex<ClientSettings>,
    /// 设置文件路径。
    pub(crate) settings_path: PathBuf,
    /// 窗口几何状态文件路径。
    pub(crate) window_state_path: PathBuf,
    /// 是否正在录入快捷键（录入期间暂停全局快捷键，避免按键被吞或误触发）。
    pub(crate) capturing: AtomicBool,
    /// 待保存的窗口几何状态（去抖写盘）。
    pub(crate) window_state: Mutex<WindowState>,
    /// 窗口几何是否有变动待写盘。
    pub(crate) window_dirty: AtomicBool,
    /// 「已最小化到托盘」的提示是否已经弹过一次。
    pub(crate) tray_hint_shown: AtomicBool,
}

impl AppState {
    /// 当前设置快照。
    pub(crate) fn settings_snapshot(&self) -> ClientSettings {
        self.settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// 注入到主窗口页面的初始化脚本：
/// - 给前端一个客户端标记 `window.__HUIXIANG_CLIENT__ = { version, platform: 'windows' }`；
/// - 按设置里的浮窗人数上限初始化桥接脚本的上报上限；
/// - 禁用客户端窗口的右键菜单（仅本客户端生效，网页版不受影响）；不改动任何键盘事件，
///   因此 Ctrl+V 等粘贴快捷键保持原样。
fn client_init_script(max_overlay_users: usize) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let max_users = max_overlay_users.clamp(MIN_OVERLAY_USERS as usize, MAX_OVERLAY_USERS as usize);
    format!(
        "window.__HUIXIANG_CLIENT__ = Object.freeze({{ version: '{version}', platform: 'windows' }});\n\
         window.__huixiangBridgeMaxUsers = {max_users};\n\
         window.addEventListener('contextmenu', function (event) {{ event.preventDefault(); }}, {{ capture: true }});\n\
         {bridge}\n",
        bridge = speaking_overlay::BRIDGE_INIT_SCRIPT
    )
}

/// 主窗口自动放行麦克风与桌面通知（客户端默认允许系统通知）；其它权限和其它窗口走系统默认流程。
fn is_auto_allowed_permission(webview_label: &str, kind: PermissionKind) -> bool {
    webview_label == MAIN_LABEL
        && matches!(
            kind,
            PermissionKind::Microphone | PermissionKind::Notifications
        )
}

/// 客户端命令事件名（网页监听 `window.addEventListener('huixiang:client-command', e => e.detail)`）。
const CLIENT_COMMAND_EVENT: &str = "huixiang:client-command";

/// 由客户端主动发给网页的命令（全局快捷键 / 托盘静音）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientCommand {
    ToggleMute,
    PushToTalk(bool),
}

impl ClientCommand {
    /// 生成在网页里派发 `huixiang:client-command` 的脚本（全部为固定标识符，不拼接外部输入）。
    fn script(self) -> String {
        match self {
            ClientCommand::ToggleMute => format!(
                "window.dispatchEvent(new CustomEvent('{CLIENT_COMMAND_EVENT}', {{ detail: {{ action: 'toggle-mute' }} }}));"
            ),
            ClientCommand::PushToTalk(pressed) => format!(
                "window.dispatchEvent(new CustomEvent('{CLIENT_COMMAND_EVENT}', {{ detail: {{ action: 'push-to-talk', pressed: {pressed} }} }}));"
            ),
        }
    }
}

/// 向主窗口网页派发客户端命令事件。
fn emit_client_command(app: &AppHandle, command: ClientCommand) {
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        if let Err(err) = window.eval(command.script()) {
            eprintln!("[huixiang-win] 派发客户端命令失败: {err}");
        }
    }
}

/// 托盘菜单动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayAction {
    ShowWindow,
    ToggleMute,
    Quit,
}

/// 托盘菜单 id → 动作（纯函数，便于单测）。
fn tray_action(menu_id: &str) -> Option<TrayAction> {
    match menu_id {
        "tray-show" => Some(TrayAction::ShowWindow),
        "tray-mute" => Some(TrayAction::ToggleMute),
        "tray-quit" => Some(TrayAction::Quit),
        _ => None,
    }
}

/// 托盘图标鼠标事件 → 动作（纯函数，便于单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayClickAction {
    /// 左键按下：切换主窗口显示/隐藏。
    ToggleWindow,
    /// 右键松开：锚定托盘图标顶部弹出右键菜单。
    ShowMenu,
}

fn tray_click_action(event: &TrayIconEvent) -> Option<TrayClickAction> {
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Down,
            ..
        } => Some(TrayClickAction::ToggleWindow),
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            ..
        } => Some(TrayClickAction::ShowMenu),
        _ => None,
    }
}

/// 显示并聚焦主窗口（若窗口应保持最大化则先最大化）。
fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        let should_maximize = app
            .try_state::<AppState>()
            .map(|state| {
                state
                    .window_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .maximized
            })
            .unwrap_or(false);
        let _ = window.unminimize();
        let _ = window.show();
        // tao/Windows 在窗口尚不可见时会忽略最大化（SW_MAXIMIZE 被跳过），所以必须在 show 之后再最大化。
        if should_maximize {
            let _ = window.maximize();
        }
        let _ = window.set_focus();
    }
}

/// 切换主窗口显示/隐藏：可见且非最小化 → 隐藏到托盘；否则恢复显示并聚焦。
fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        let visible = window.is_visible().unwrap_or(false);
        let minimized = window.is_minimized().unwrap_or(false);
        if visible && !minimized {
            capture_window_state(app, &window);
            let _ = window.hide();
        } else {
            show_main_window(app);
        }
    }
}

/// 退出客户端：先保存窗口状态，再真正退出进程。
fn quit_app(app: &AppHandle) {
    save_window_state_now(app);
    app.exit(0);
}

/// 处理托盘菜单事件。
fn handle_tray_menu_event(app: &AppHandle, menu_id: &str) {
    match tray_action(menu_id) {
        Some(TrayAction::ShowWindow) => show_main_window(app),
        Some(TrayAction::ToggleMute) => emit_client_command(app, ClientCommand::ToggleMute),
        Some(TrayAction::Quit) => quit_app(app),
        None => {}
    }
}

/// 创建托盘图标与菜单：左键单击切换主窗口显示/隐藏，右键弹出「显示窗口 / 静音 / 退出」菜单。
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "tray-show", "显示窗口", true, None::<&str>)?;
    let mute_item = MenuItem::with_id(app, "tray-mute", "静音 / 取消静音", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "tray-quit", "退出回响", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show_item, &mute_item, &separator, &quit_item])?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .show_menu_on_left_click(false)
        // 关闭默认的「按鼠标位置弹出」：tray-icon 默认在右键松开时用
        // TrackPopupMenu(TPM_BOTTOMALIGN, cursor.x, cursor.y)，菜单底边贴在鼠标处，位置偏低。
        // 改由 on_tray_icon_event 手动 tray.show_menu()，它按托盘图标矩形顶部定位（rect.left,
        // rect.top），菜单整体比默认位置略高一点。
        .show_menu_on_right_click(false)
        .tooltip("回响")
        .on_menu_event(|app_handle, event| {
            handle_tray_menu_event(app_handle, event.id().as_ref());
        })
        .on_tray_icon_event(|tray, event| match tray_click_action(&event) {
            Some(TrayClickAction::ToggleWindow) => toggle_main_window(tray.app_handle()),
            Some(TrayClickAction::ShowMenu) => {
                if let Err(err) = tray.show_menu() {
                    eprintln!("[huixiang-win] 弹出托盘菜单失败: {err}");
                }
            }
            None => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// 托盘图标是否真的出现在系统托盘。Windows 上 `Shell_NotifyIcon` 在受限环境下可能
/// 静默失败（`TrayIconBuilder::build` 仍返回 Ok，但图标不存在），此时 `rect()` 为 None。
fn tray_is_visible(app: &AppHandle) -> bool {
    app.tray_by_id(TRAY_ID)
        .and_then(|tray| tray.rect().ok().flatten())
        .is_some()
}

/// 保存窗口几何状态到文件（同步，退出前/去抖写盘时调用）。
fn save_window_state_now(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if !state.settings_snapshot().remember_window_state {
        state.window_dirty.store(false, Ordering::SeqCst);
        return;
    }
    let snapshot = state
        .window_state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Err(err) = save_window_state(&state.window_state_path, &snapshot) {
        eprintln!("[huixiang-win] 保存窗口状态失败: {err}");
    }
    state.window_dirty.store(false, Ordering::SeqCst);
}

/// 从主窗口当前几何更新内存里的窗口状态，并标记需要写盘。
fn capture_window_state(app: &AppHandle, window: &WebviewWindow) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if !state.settings_snapshot().remember_window_state {
        return;
    }
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    let maximized = window.is_maximized().unwrap_or(false);
    let visible = window.is_visible().unwrap_or(false);
    let position = window.outer_position().ok();
    let size = window.inner_size().ok();
    {
        let mut guard = state
            .window_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.maximized = maximized;
        if !maximized && visible {
            if let Some(pos) = position {
                guard.x = pos.x;
                guard.y = pos.y;
            }
            if let Some(sz) = size {
                guard.width = sz.width;
                guard.height = sz.height;
            }
        }
    }
    state.window_dirty.store(true, Ordering::SeqCst);
}

/// 后台去抖写盘线程：主窗口移动/缩放时只更新内存并置脏，最多每秒落盘一次。
fn spawn_window_state_saver(app: AppHandle) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(800));
            let Some(state) = app.try_state::<AppState>() else {
                break;
            };
            if !state.window_dirty.swap(false, Ordering::SeqCst) {
                continue;
            }
            if !state.settings_snapshot().remember_window_state {
                continue;
            }
            let snapshot = state
                .window_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if let Err(err) = save_window_state(&state.window_state_path, &snapshot) {
                eprintln!("[huixiang-win] 保存窗口状态失败: {err}");
            }
        }
    });
}

/// 应用界面缩放（`zoom` 为 100/110/125，映射到 1.0/1.1/1.25）。
fn apply_zoom(app: &AppHandle, zoom: u32) -> Result<(), String> {
    let factor = zoom as f64 / 100.0;
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        window
            .set_zoom(factor)
            .map_err(|err| format!("应用界面缩放失败：{err}"))?;
    }
    Ok(())
}

/// 设置开机自启（调用系统自启动注册）。
fn apply_autostart(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(|err| format!("设置开机自启失败：{err}"))
}

/// 按设置注册全局快捷键；任一注册失败会回滚本次已注册的快捷键并返回中文错误。
fn register_shortcuts(app: &AppHandle, settings: &ClientSettings) -> Result<(), String> {
    let parsed = settings.parsed_shortcuts()?;
    let gs = app.global_shortcut();
    let mut registered: Vec<Shortcut> = Vec::new();
    for item in &parsed {
        if let Err(err) = gs.register(item.shortcut) {
            for done in &registered {
                let _ = gs.unregister(*done);
            }
            return Err(format!(
                "注册快捷键 {} 失败（可能已被其它程序占用）：{err}",
                item.shortcut
            ));
        }
        registered.push(item.shortcut);
    }
    Ok(())
}

/// 先注销当前全部快捷键，再按设置重新注册；失败时尽量注册回 `settings`。
fn swap_shortcuts(app: &AppHandle, new_settings: &ClientSettings) -> Result<(), String> {
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    register_shortcuts(app, new_settings)
}

/// 全局快捷键事件：静音 / 按住说话 / 显示隐藏窗口。
fn on_global_shortcut(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    // 录入快捷键期间暂停全局快捷键，避免录入时误触发。
    if state.capturing.load(Ordering::SeqCst) {
        return;
    }
    let settings = state.settings_snapshot();
    let Ok(parsed) = settings.parsed_shortcuts() else {
        return;
    };
    let Some(item) = parsed.iter().find(|item| item.shortcut == *shortcut) else {
        return;
    };
    let pressed = event.state() == ShortcutState::Pressed;
    match item.role {
        ShortcutRole::Mute => {
            if pressed {
                emit_client_command(app, ClientCommand::ToggleMute);
            }
        }
        ShortcutRole::PushToTalk => {
            emit_client_command(app, ClientCommand::PushToTalk(pressed));
        }
        ShortcutRole::ToggleWindow => {
            if pressed {
                toggle_main_window(app);
            }
        }
    }
}

/// 启动后在后台检查一次更新；失败只记日志，不影响使用。
fn spawn_update_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        // 简单延迟，等首屏加载完再弹更新确认。
        let _ = tauri::async_runtime::spawn_blocking(|| std::thread::sleep(UPDATE_CHECK_DELAY)).await;
        if let Err(err) = check_for_update(app).await {
            eprintln!("[huixiang-win] 检查更新失败: {err}");
        }
    });
}

async fn check_for_update(app: AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let update = match app.updater()?.check().await? {
        Some(update) => update,
        None => return Ok(()),
    };

    if !confirm_update(&app, &update).await {
        return Ok(());
    }

    install_update(&app, &update).await
}

/// 下载并安装更新；失败时弹窗提示并返回错误（保留当前客户端继续使用）。
async fn install_update(
    app: &AppHandle,
    update: &Update,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Windows 上 installer 启动成功后本进程会自行退出，安装程序按 /R 参数重新拉起新版本；
    // 下载或安装失败时弹窗提示并保留当前客户端继续使用。
    if let Err(err) = update
        .download_and_install(|_chunk_len, _content_len| {}, || {})
        .await
    {
        eprintln!("[huixiang-win] 下载/安装更新失败: {err}");
        show_message_dialog(
            app,
            "更新失败",
            format!("下载或安装更新失败：{err}"),
            MessageDialogKind::Error,
            MessageDialogButtons::Ok,
        );
        return Err(err.into());
    }
    Ok(())
}

async fn confirm_update(app: &AppHandle, update: &Update) -> bool {
    let mut message = format!(
        "回响 {} 已发布（当前版本 {}）。",
        update.version, update.current_version
    );
    if let Some(body) = update
        .body
        .as_deref()
        .map(str::trim)
        .filter(|body| !body.is_empty())
    {
        message.push_str("\n\n更新说明：\n");
        message.push_str(body);
    }
    message.push_str("\n\n是否立即下载并安装？安装完成后客户端会自动重启。");

    let (tx, rx) = mpsc::sync_channel::<bool>(1);
    let mut dialog = app
        .dialog()
        .message(message)
        .title("发现新版本")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "立即更新".into(),
            "稍后".into(),
        ));
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        dialog = dialog.parent(&window);
    }
    // 对话框由插件切回主线程创建，这里只等用户选择结果，不占用主线程。
    dialog.show(move |confirmed| {
        let _ = tx.send(confirmed);
    });
    tauri::async_runtime::spawn_blocking(move || rx.recv().unwrap_or(false))
        .await
        .unwrap_or(false)
}

fn show_message_dialog(
    app: &AppHandle,
    title: &str,
    message: String,
    kind: MessageDialogKind,
    buttons: MessageDialogButtons,
) {
    let mut dialog = app
        .dialog()
        .message(message)
        .title(title)
        .kind(kind)
        .buttons(buttons);
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        dialog = dialog.parent(&window);
    }
    dialog.show(|_| {});
}

/// 手动检查更新的返回结构（camelCase JSON，可选字段缺省时不序列化）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateCheckResult {
    /// `available` 或 `up-to-date`。
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_version: Option<String>,
}

impl UpdateCheckResult {
    fn up_to_date(current_version: String) -> Self {
        Self {
            status: "up-to-date",
            version: None,
            current_version: Some(current_version),
        }
    }

    fn available(version: String, current_version: String) -> Self {
        Self {
            status: "available",
            version: Some(version),
            current_version: Some(current_version),
        }
    }
}

/// 手动检查更新：返回是否有新版本；有新版本时弹确认框，用户同意后在后台下载安装。
#[tauri::command]
async fn client_check_update(app: AppHandle) -> Result<UpdateCheckResult, String> {
    let updater = app.updater().map_err(|err| format!("检查更新失败：{err}"))?;
    let update = updater
        .check()
        .await
        .map_err(|err| format!("检查更新失败：{err}"))?;
    match update {
        None => Ok(UpdateCheckResult::up_to_date(
            app.package_info().version.to_string(),
        )),
        Some(update) => {
            let version = update.version.clone();
            let current_version = update.current_version.clone();
            let app_for_update = app.clone();
            tauri::async_runtime::spawn(async move {
                if confirm_update(&app_for_update, &update).await {
                    if let Err(err) = install_update(&app_for_update, &update).await {
                        eprintln!("[huixiang-win] 手动检查更新后安装失败: {err}");
                    }
                }
            });
            Ok(UpdateCheckResult::available(version, current_version))
        }
    }
}

/// 读取客户端设置；`autostart` 返回系统实际注册状态。
#[tauri::command]
fn client_get_settings(app: AppHandle, state: State<'_, AppState>) -> ClientSettings {
    let mut snapshot = state.settings_snapshot();
    if let Ok(actual) = app.autolaunch().is_enabled() {
        snapshot.autostart = actual;
    }
    snapshot
}

/// 保存并应用客户端设置：校验 → 应用开机自启/快捷键/缩放 → 持久化 → 即时刷新浮窗与队列上限。
/// 应用或写盘失败时尽量回滚本次已生效的改动。
#[tauri::command]
fn client_set_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut settings: ClientSettings,
) -> Result<ClientSettings, String> {
    settings.normalize();
    settings.validate()?;
    let old = state.settings_snapshot();
    let capturing = state.capturing.load(Ordering::SeqCst);
    let shortcuts_changed = old.shortcuts != settings.shortcuts;

    // 1. 开机自启
    let autostart_changed = old.autostart != settings.autostart;
    if autostart_changed {
        apply_autostart(&app, settings.autostart)?;
    }

    // 2. 全局快捷键（录入期间保持暂停，不注册）
    if shortcuts_changed && !capturing {
        let gs = app.global_shortcut();
        let _ = gs.unregister_all();
        if let Err(err) = register_shortcuts(&app, &settings) {
            let _ = gs.unregister_all();
            if let Err(rollback_err) = register_shortcuts(&app, &old) {
                eprintln!("[huixiang-win] 回滚快捷键失败: {rollback_err}");
            }
            if autostart_changed {
                let _ = apply_autostart(&app, old.autostart);
            }
            return Err(err);
        }
    }

    // 3. 界面缩放
    if old.zoom != settings.zoom {
        if let Err(err) = apply_zoom(&app, settings.zoom) {
            let _ = apply_zoom(&app, old.zoom);
            if shortcuts_changed && !capturing {
                let _ = swap_shortcuts(&app, &old);
            }
            if autostart_changed {
                let _ = apply_autostart(&app, old.autostart);
            }
            return Err(err);
        }
    }

    // 4. 持久化
    if let Err(err) = save_settings(&state.settings_path, &settings) {
        if old.zoom != settings.zoom {
            let _ = apply_zoom(&app, old.zoom);
        }
        if shortcuts_changed && !capturing {
            let _ = swap_shortcuts(&app, &old);
        }
        if autostart_changed {
            let _ = apply_autostart(&app, old.autostart);
        }
        return Err(format!("保存设置失败：{err}"));
    }

    // 5. 生效：更新内存快照并刷新浮窗配置/桥接人数上限
    *state
        .settings
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings.clone();
    if old.overlay != settings.overlay {
        speaking_overlay::refresh_overlay(&app);
        if old.overlay.max_users != settings.overlay.max_users {
            if let Some(window) = app.get_webview_window(MAIN_LABEL) {
                let max_users = settings
                    .overlay
                    .max_users
                    .clamp(MIN_OVERLAY_USERS, MAX_OVERLAY_USERS);
                let _ = window.eval(format!(
                    "window.__huixiangSetMaxUsers && window.__huixiangSetMaxUsers({max_users});"
                ));
            }
        }
    }
    Ok(settings)
}

/// 快捷键录入期间暂停/恢复全局快捷键：`active=true` 先注销全部快捷键，
/// `active=false` 按当前设置重新注册。
#[tauri::command]
fn client_set_shortcut_capture(
    app: AppHandle,
    state: State<'_, AppState>,
    active: bool,
) -> Result<(), String> {
    if active {
        if state.capturing.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if let Err(err) = app.global_shortcut().unregister_all() {
            state.capturing.store(false, Ordering::SeqCst);
            return Err(format!("暂停全局快捷键失败：{err}"));
        }
        Ok(())
    } else {
        let was_capturing = state.capturing.swap(false, Ordering::SeqCst);
        if !was_capturing {
            return Ok(());
        }
        let settings = state.settings_snapshot();
        let gs = app.global_shortcut();
        let _ = gs.unregister_all();
        if let Err(err) = register_shortcuts(&app, &settings) {
            let _ = gs.unregister_all();
            eprintln!("[huixiang-win] 恢复全局快捷键失败: {err}");
            return Err(err);
        }
        Ok(())
    }
}

pub(crate) fn debug_browser_args() -> Option<String> {
    let port: u16 = std::env::var(DEBUG_PORT_ENV).ok()?.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!(
        "{DEFAULT_BROWSER_ARGS} --remote-debugging-port={port} --remote-allow-origins=*"
    ))
}

pub(crate) fn webview_data_dir() -> Option<PathBuf> {
    std::env::var(DATA_DIR_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// 客户端设置与窗口状态所在目录：默认 `app_config_dir()`，可用 `HUIXIANG_CONFIG_DIR` 覆盖（仅排查/验证用）。
fn config_dir(app: &AppHandle) -> PathBuf {
    if let Ok(raw) = std::env::var(CONFIG_DIR_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn default_url() -> Url {
    DEFAULT_URL
        .parse()
        .expect("DEFAULT_URL must be a valid absolute URL")
}

fn target_url() -> Url {
    match std::env::var(URL_ENV) {
        Ok(raw) if !raw.trim().is_empty() => {
            let value = raw.trim();
            match value.parse::<Url>() {
                Ok(url) if matches!(url.scheme(), "http" | "https") => url,
                Ok(_) => {
                    eprintln!("[huixiang-win] 忽略 {URL_ENV}={value}（仅支持 http/https 地址）");
                    default_url()
                }
                Err(err) => {
                    eprintln!("[huixiang-win] 忽略无法解析的 {URL_ENV}={value}: {err}");
                    default_url()
                }
            }
        }
        _ => default_url(),
    }
}

/// 是否与入口站点同源（协议、主机、端口均一致）。
fn is_same_origin(url: &Url, base: &Url) -> bool {
    url.scheme() == base.scheme()
        && url.host_str() == base.host_str()
        && url.port_or_known_default() == base.port_or_known_default()
}

fn is_allowed_navigation(url: &Url, base: &Url) -> bool {
    url.as_str() == "about:blank" || is_same_origin(url, base)
}

fn is_external_scheme(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "mailto")
}

fn open_in_system_browser(url: &str) {
    if let Err(err) = tauri_plugin_opener::open_url(url, None::<&str>) {
        eprintln!("[huixiang-win] 无法用系统浏览器打开 {url}: {err}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let entry = target_url();
    let allowed_base = entry.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    on_global_shortcut(app, shortcut, event);
                })
                .build(),
        )
        .manage(speaking_overlay::SpeakingOverlayState::default())
        .invoke_handler(tauri::generate_handler![
            speaking_overlay::set_speaking_users,
            client_get_settings,
            client_set_settings,
            client_check_update,
            client_set_shortcut_capture
        ])
        .on_permission_request(|webview, kind| {
            // 只自动允许主窗口的麦克风与桌面通知请求；其余权限和其它窗口走系统默认流程。
            if is_auto_allowed_permission(webview.label(), kind) {
                PermissionResponse::Allow
            } else {
                PermissionResponse::Default
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            let debug_args = debug_browser_args();
            let data_dir = webview_data_dir();
            let config_dir = config_dir(&handle);
            let settings_path = config_file_path(&config_dir, SETTINGS_FILE);
            let window_state_path = config_file_path(&config_dir, WINDOW_STATE_FILE);
            let settings = load_settings(&settings_path);
            let saved_window_state = load_window_state(&window_state_path);
            let plan = startup_plan(&settings, saved_window_state.as_ref());

            app.manage(AppState {
                settings: Mutex::new(settings.clone()),
                settings_path,
                window_state_path,
                capturing: AtomicBool::new(false),
                window_state: Mutex::new(saved_window_state.unwrap_or_default()),
                window_dirty: AtomicBool::new(false),
                tray_hint_shown: AtomicBool::new(false),
            });
            speaking_overlay::start_scheduler(&handle);

            let mut builder =
                WebviewWindowBuilder::new(app, MAIN_LABEL, WebviewUrl::External(entry))
                    .title("回响")
                    .inner_size(1280.0, 800.0)
                    .min_inner_size(960.0, 600.0)
                    .visible(false)
                    .initialization_script(client_init_script(settings.overlay.max_users as usize))
                    .on_navigation(move |url| {
                        if is_allowed_navigation(url, &allowed_base) {
                            return true;
                        }
                        // 站外链接（http/https/mailto）交给系统默认程序打开，不在客户端内跳转。
                        if is_external_scheme(url) {
                            open_in_system_browser(url.as_str());
                        }
                        false
                    })
                    .on_new_window(|url, _features| {
                        // 网页里的 window.open / target="_blank" 一律交给系统浏览器，不在壳内新开窗口。
                        if is_external_scheme(&url) {
                            open_in_system_browser(url.as_str());
                        }
                        NewWindowResponse::Deny
                    });
            if let Some(dir) = &data_dir {
                builder = builder.data_directory(dir.clone());
            }
            if let Some(args) = debug_args {
                builder = builder.additional_browser_args(&args);
            }
            let main_window = builder.build()?;

            // 按设置恢复窗口几何、最大化与启动可见性（最小化时保持隐藏到托盘）。
            if plan.restore_bounds {
                if let Some(saved) = saved_window_state {
                    let saved = saved.clamped();
                    let _ = main_window
                        .set_size(PhysicalSize::new(saved.width, saved.height));
                    let _ = main_window
                        .set_position(PhysicalPosition::new(saved.x, saved.y));
                }
            }
            if plan.visible {
                let _ = main_window.show();
                // 同 show_main_window：窗口可见后再最大化，隐藏状态下的 maximize 在 Windows 上不生效。
                if plan.maximized {
                    let _ = main_window.maximize();
                }
                let _ = main_window.set_focus();
            }

            // 主窗口事件：关闭行为（托盘/退出）与窗口几何记录。
            let event_handle = handle.clone();
            main_window.on_window_event(move |event| match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let state = event_handle.state::<AppState>();
                    save_window_state_now(&event_handle);
                    match state.settings_snapshot().close_behavior {
                        CloseBehavior::Tray => {
                            if tray_is_visible(&event_handle) {
                                api.prevent_close();
                                if let Some(window) =
                                    event_handle.get_webview_window(MAIN_LABEL)
                                {
                                    let _ = window.hide();
                                }
                                // 第一次隐藏到托盘时提示一下，避免用户以为窗口关掉就没了。
                                if !state.tray_hint_shown.swap(true, Ordering::SeqCst) {
                                    show_message_dialog(
                                        &event_handle,
                                        "已最小化到托盘",
                                        "回响已隐藏到系统托盘，仍在后台运行。\n\n左键点击托盘图标可重新显示窗口；右键点击可打开菜单退出。".into(),
                                        MessageDialogKind::Info,
                                        MessageDialogButtons::Ok,
                                    );
                                }
                            } else {
                                // 托盘图标不可用（如受限的沙箱/低完整性环境）：不能隐藏后又没有任何
                                // 退出入口，退化为直接退出，保证窗口关掉后不会「出不去了」。
                                eprintln!("[huixiang-win] 托盘图标不可用，关闭窗口时直接退出");
                                quit_app(&event_handle);
                            }
                        }
                        CloseBehavior::Quit => {
                            quit_app(&event_handle);
                        }
                    }
                }
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                    if let Some(window) = event_handle.get_webview_window(MAIN_LABEL) {
                        capture_window_state(&event_handle, &window);
                    }
                }
                _ => {}
            });

            build_tray(&handle)?;

            // 注册全局快捷键：非法/冲突的快捷键只记日志，不影响启动。
            if let Err(err) = register_shortcuts(&handle, &settings) {
                eprintln!("[huixiang-win] {err}");
                let _ = handle.global_shortcut().unregister_all();
            }

            if let Err(err) = apply_zoom(&handle, settings.zoom) {
                eprintln!("[huixiang-win] {err}");
            }

            if settings.auto_check_update {
                spawn_update_check(handle.clone());
            }
            spawn_window_state_saver(handle.clone());
            memory::spawn_background_memory_optimizer(handle.clone());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| match event {
        tauri::RunEvent::Exit => {
            speaking_overlay::stop_scheduler(app_handle);
            save_window_state_now(app_handle);
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == speaking_overlay::OVERLAY_LABEL => {
            speaking_overlay::handle_window_destroyed(app_handle);
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        s.parse().expect("test url")
    }

    #[test]
    fn allows_same_origin_and_about_blank() {
        let base = url("https://ts.xinmouren.cn/");
        assert!(is_allowed_navigation(&url("https://ts.xinmouren.cn/"), &base));
        assert!(is_allowed_navigation(&url("https://ts.xinmouren.cn/room/1?x=1#y"), &base));
        assert!(is_allowed_navigation(&url("about:blank"), &base));
    }

    #[test]
    fn rejects_other_origins() {
        let base = url("https://ts.xinmouren.cn/");
        assert!(!is_allowed_navigation(&url("https://example.com/"), &base));
        assert!(!is_allowed_navigation(&url("http://ts.xinmouren.cn/"), &base));
        assert!(!is_allowed_navigation(&url("https://ts.xinmouren.cn.evil.com/"), &base));
        assert!(!is_allowed_navigation(&url("https://ts.xinmouren.cn:8443/"), &base));
    }

    #[test]
    fn same_origin_is_port_aware_for_dev_override() {
        let base = url("http://127.0.0.1:5173/");
        assert!(is_allowed_navigation(&url("http://127.0.0.1:5173/abc"), &base));
        assert!(!is_allowed_navigation(&url("http://127.0.0.1:5174/abc"), &base));
    }

    #[test]
    fn external_scheme_is_limited() {
        assert!(is_external_scheme(&url("https://example.com")));
        assert!(is_external_scheme(&url("http://example.com")));
        assert!(is_external_scheme(&url("mailto:a@b.c")));
        assert!(!is_external_scheme(&url("javascript:alert(1)")));
        assert!(!is_external_scheme(&url("file:///c:/windows/win.ini")));
    }

    #[test]
    fn client_init_script_injects_marker_and_disables_context_menu() {
        let version = env!("CARGO_PKG_VERSION");
        let script = client_init_script(5);
        assert!(script.contains(&format!(
            "window.__HUIXIANG_CLIENT__ = Object.freeze({{ version: '{version}', platform: 'windows' }})"
        )));
        assert!(script.contains("window.__huixiangBridgeMaxUsers = 5;"));
        assert!(script.contains("addEventListener('contextmenu'"));
        assert!(script.contains("event.preventDefault()"));
        // 只拦截右键菜单，不拦截键盘事件，Ctrl+V 等粘贴快捷键不受影响。
        assert!(!script.contains("keydown"));
        assert!(!script.contains("keypress"));
        assert!(!script.contains("keyup"));
    }

    #[test]
    fn client_init_script_clamps_bridge_max_users() {
        assert!(client_init_script(0).contains("window.__huixiangBridgeMaxUsers = 1;"));
        assert!(client_init_script(99).contains("window.__huixiangBridgeMaxUsers = 10;"));
    }

    #[test]
    fn client_command_scripts_use_fixed_event_and_detail() {
        assert_eq!(
            ClientCommand::ToggleMute.script(),
            "window.dispatchEvent(new CustomEvent('huixiang:client-command', { detail: { action: 'toggle-mute' } }));"
        );
        assert_eq!(
            ClientCommand::PushToTalk(true).script(),
            "window.dispatchEvent(new CustomEvent('huixiang:client-command', { detail: { action: 'push-to-talk', pressed: true } }));"
        );
        assert_eq!(
            ClientCommand::PushToTalk(false).script(),
            "window.dispatchEvent(new CustomEvent('huixiang:client-command', { detail: { action: 'push-to-talk', pressed: false } }));"
        );
    }

    #[test]
    fn tray_click_event_maps_to_actions() {
        fn click(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
            TrayIconEvent::Click {
                id: tauri::tray::TrayIconId::new("huixiang-tray-test"),
                position: PhysicalPosition::new(0.0, 0.0),
                rect: tauri::Rect {
                    position: PhysicalPosition::new(0.0, 0.0).into(),
                    size: PhysicalSize::new(0.0, 0.0).into(),
                },
                button,
                button_state,
            }
        }
        assert_eq!(
            tray_click_action(&click(MouseButton::Left, MouseButtonState::Down)),
            Some(TrayClickAction::ToggleWindow)
        );
        assert_eq!(
            tray_click_action(&click(MouseButton::Right, MouseButtonState::Up)),
            Some(TrayClickAction::ShowMenu)
        );
        // 左键松开、右键按下都不触发动作；其余事件类型忽略。
        assert_eq!(
            tray_click_action(&click(MouseButton::Left, MouseButtonState::Up)),
            None
        );
        assert_eq!(
            tray_click_action(&click(MouseButton::Right, MouseButtonState::Down)),
            None
        );
        assert_eq!(
            tray_click_action(&click(MouseButton::Middle, MouseButtonState::Up)),
            None
        );
        assert_eq!(
            tray_click_action(&TrayIconEvent::Enter {
                id: tauri::tray::TrayIconId::new("huixiang-tray-test"),
                position: PhysicalPosition::new(0.0, 0.0),
                rect: tauri::Rect {
                    position: PhysicalPosition::new(0.0, 0.0).into(),
                    size: PhysicalSize::new(0.0, 0.0).into(),
                },
            }),
            None
        );
    }

    #[test]
    fn tray_menu_ids_map_to_actions() {
        assert_eq!(tray_action("tray-show"), Some(TrayAction::ShowWindow));
        assert_eq!(tray_action("tray-mute"), Some(TrayAction::ToggleMute));
        assert_eq!(tray_action("tray-quit"), Some(TrayAction::Quit));
        assert_eq!(tray_action("unknown"), None);
        assert_eq!(tray_action(""), None);
    }

    #[test]
    fn update_check_result_serializes_camel_case_and_skips_missing_version() {
        let up_to_date = UpdateCheckResult::up_to_date("0.1.3".into());
        let value = serde_json::to_value(&up_to_date).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "status": "up-to-date", "currentVersion": "0.1.3" })
        );
        let available = UpdateCheckResult::available("0.1.4".into(), "0.1.3".into());
        let value = serde_json::to_value(&available).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "status": "available", "version": "0.1.4", "currentVersion": "0.1.3" })
        );
    }

    #[test]
    fn main_window_auto_allows_only_microphone_and_notifications() {
        assert!(is_auto_allowed_permission(
            "main",
            PermissionKind::Microphone
        ));
        assert!(is_auto_allowed_permission(
            "main",
            PermissionKind::Notifications
        ));
        assert!(!is_auto_allowed_permission("main", PermissionKind::Camera));
        assert!(!is_auto_allowed_permission(
            "main",
            PermissionKind::Geolocation
        ));
        assert!(!is_auto_allowed_permission(
            "other",
            PermissionKind::Microphone
        ));
        assert!(!is_auto_allowed_permission(
            "other",
            PermissionKind::Notifications
        ));
    }

    #[test]
    fn client_settings_commands_are_declared_in_capability() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/client-settings.json")).unwrap();
        assert_eq!(capability["identifier"], "client-settings");
        assert_eq!(capability["windows"], serde_json::json!(["main"]));
        assert_eq!(
            capability["remote"]["urls"],
            serde_json::json!(["https://ts.xinmouren.cn"])
        );
        assert_eq!(capability["local"], true);
        assert_eq!(
            capability["permissions"],
            serde_json::json!(["allow-client-settings"])
        );
        let permission = include_str!("../permissions/client-settings.toml");
        assert!(permission.contains("identifier = \"allow-client-settings\""));
        for command in [
            "client_get_settings",
            "client_set_settings",
            "client_check_update",
            "client_set_shortcut_capture",
        ] {
            assert!(permission.contains(command), "缺少命令权限：{command}");
        }
    }
}

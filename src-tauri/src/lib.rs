use std::sync::mpsc;
use std::time::Duration;

use tauri::webview::{NewWindowResponse, PermissionKind, PermissionResponse};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::{Update, UpdaterExt};

mod speaking_overlay;

/// 生产默认固定加载的回响 Web 地址。
const DEFAULT_URL: &str = "https://ts.xinmouren.cn/";

/// 开发期可用该环境变量覆盖入口地址（仅影响启动页及其同源放行范围）。
const URL_ENV: &str = "HUIXIANG_URL";

/// 仅用于本地排查/自动化验证：设置后为 WebView2 打开远程调试端口（如 9222）。
const DEBUG_PORT_ENV: &str = "HUIXIANG_DEBUG_PORT";

/// 仅用于本地排查/自动化验证：覆盖 WebView2 用户数据目录，避免与已安装实例共用同一份数据。
const DATA_DIR_ENV: &str = "HUIXIANG_WEBVIEW_DATA_DIR";

/// 启动后延迟多久再检查更新，避免和首屏加载抢时间。
const UPDATE_CHECK_DELAY: Duration = Duration::from_secs(5);

/// WebView2 默认参数（与 wry 保持一致），在其后追加调试参数。
const DEFAULT_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// 注入到主窗口页面的初始化脚本：
/// - 给前端一个客户端标记 `window.__HUIXIANG_CLIENT__ = { version, platform: 'windows' }`；
/// - 禁用客户端窗口的右键菜单（仅本客户端生效，网页版不受影响）；不改动任何键盘事件，
///   因此 Ctrl+V 等粘贴快捷键保持原样。
fn client_init_script() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "window.__HUIXIANG_CLIENT__ = Object.freeze({{ version: '{version}', platform: 'windows' }});\n\
         window.addEventListener('contextmenu', function (event) {{ event.preventDefault(); }}, {{ capture: true }});\n\
         {bridge}\n",
        bridge = speaking_overlay::BRIDGE_INIT_SCRIPT
    )
}

/// 主窗口自动放行麦克风与桌面通知（客户端默认允许系统通知）；其它权限和其它窗口走系统默认流程。
fn is_auto_allowed_permission(webview_label: &str, kind: PermissionKind) -> bool {
    webview_label == "main"
        && matches!(
            kind,
            PermissionKind::Microphone | PermissionKind::Notifications
        )
}

/// 启动后在后台检查一次更新；失败只记日志，不影响使用。
fn spawn_update_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(err) = check_for_update(app).await {
            eprintln!("[huixiang-win] 检查更新失败: {err}");
        }
    });
}

async fn check_for_update(app: AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // 简单延迟，等首屏加载完再弹更新确认。
    let _ = tauri::async_runtime::spawn_blocking(|| std::thread::sleep(UPDATE_CHECK_DELAY)).await;

    let update = match app.updater()?.check().await? {
        Some(update) => update,
        None => return Ok(()),
    };

    if !confirm_update(&app, &update).await {
        return Ok(());
    }

    // Windows 上 installer 启动成功后本进程会自行退出，安装程序按 /R 参数重新拉起新版本；
    // 下载或安装失败时弹窗提示并保留当前客户端继续使用。
    if let Err(err) = update
        .download_and_install(|_chunk_len, _content_len| {}, || {})
        .await
    {
        eprintln!("[huixiang-win] 下载/安装更新失败: {err}");
        show_message_dialog(
            &app,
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
    if let Some(window) = app.get_webview_window("main") {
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
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.parent(&window);
    }
    dialog.show(|_| {});
}

fn debug_browser_args() -> Option<String> {
    let port: u16 = std::env::var(DEBUG_PORT_ENV).ok()?.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!(
        "{DEFAULT_BROWSER_ARGS} --remote-debugging-port={port} --remote-allow-origins=*"
    ))
}

fn webview_data_dir() -> Option<std::path::PathBuf> {
    std::env::var(DATA_DIR_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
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

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .manage(speaking_overlay::SpeakingOverlayState::default())
        .invoke_handler(tauri::generate_handler![
            speaking_overlay::set_speaking_users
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
            let debug_args = debug_browser_args();
            let data_dir = webview_data_dir();
            // 先建隐藏的说话头像浮窗，保证主页面加载后上报的第一个说话状态就能被渲染。
            let overlay = speaking_overlay::create_overlay_window(
                app.handle(),
                data_dir.as_deref(),
                debug_args.as_deref(),
            )?;
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(entry))
                .title("回响")
                .inner_size(1280.0, 800.0)
                .min_inner_size(960.0, 600.0)
                .initialization_script(client_init_script())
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
            // 浮窗是常驻窗口：主窗口关闭时一并关闭，否则隐藏的浮窗会让进程无法退出。
            let overlay_handle = overlay.clone();
            main_window.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { .. } = event {
                    let _ = overlay_handle.close();
                }
            });
            spawn_update_check(app.handle().clone());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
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
        let script = client_init_script();
        assert!(script.contains(&format!(
            "window.__HUIXIANG_CLIENT__ = Object.freeze({{ version: '{version}', platform: 'windows' }})"
        )));
        assert!(script.contains("addEventListener('contextmenu'"));
        assert!(script.contains("event.preventDefault()"));
        // 只拦截右键菜单，不拦截键盘事件，Ctrl+V 等粘贴快捷键不受影响。
        assert!(!script.contains("keydown"));
        assert!(!script.contains("keypress"));
        assert!(!script.contains("keyup"));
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
        assert!(!is_auto_allowed_permission(
            "main",
            PermissionKind::Camera
        ));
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
}

use tauri::webview::{NewWindowResponse, PermissionKind, PermissionResponse};
use tauri::{Url, WebviewUrl, WebviewWindowBuilder};

/// 生产默认固定加载的回响 Web 地址。
const DEFAULT_URL: &str = "https://ts.xinmouren.cn/";

/// 开发期可用该环境变量覆盖入口地址（仅影响启动页及其同源放行范围）。
const URL_ENV: &str = "HUIXIANG_URL";

/// 仅用于本地排查/自动化验证：设置后为 WebView2 打开远程调试端口（如 9222）。
const DEBUG_PORT_ENV: &str = "HUIXIANG_DEBUG_PORT";

/// WebView2 默认参数（与 wry 保持一致），在其后追加调试参数。
const DEFAULT_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

fn debug_browser_args() -> Option<String> {
    let port: u16 = std::env::var(DEBUG_PORT_ENV).ok()?.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!(
        "{DEFAULT_BROWSER_ARGS} --remote-debugging-port={port} --remote-allow-origins=*"
    ))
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
        .on_permission_request(|webview, kind| {
            // 只自动允许主窗口的麦克风请求；其余权限和其它窗口走系统默认流程。
            if webview.label() == "main" && kind == PermissionKind::Microphone {
                PermissionResponse::Allow
            } else {
                PermissionResponse::Default
            }
        })
        .setup(move |app| {
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(entry))
                .title("回响")
                .inner_size(1280.0, 800.0)
                .min_inner_size(960.0, 600.0)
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
            if let Some(args) = debug_browser_args() {
                builder = builder.additional_browser_args(&args);
            }
            let _main_window = builder.build()?;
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
}

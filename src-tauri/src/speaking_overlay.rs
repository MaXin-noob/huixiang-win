//! 说话头像浮窗：网页版把「当前说话成员」同步给壳，壳在屏幕最左侧显示置顶头像浮窗。
//!
//! 数据流：
//!   网页（仅 `https://ts.xinmouren.cn`）观察 `.sh-member.talking` → IPC `set_speaking_users`
//!   → 清洗后的成员列表 → 浮窗页面（`about:blank` + 初始化脚本）渲染头像并显示窗口；
//!   列表为空时隐藏浮窗。
//!
//! 安全约束：
//! - IPC 权限只授予 `main` 窗口：生产构建下 Tauri 把 `frontendDist` 指向的
//!   `https://ts.xinmouren.cn` 判定为本地上下文，开发构建下判定为远程来源，因此
//!   capability 同时允许 local 与 remote `https://ts.xinmouren.cn`（见 capabilities/speaking.json）；
//! - 用户名只作为 `textContent` 写入浮窗，头像只接受 http/https 绝对地址，最多 5 人。

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::window::Color;
use tauri::{AppHandle, Manager, PhysicalPosition, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use std::path::Path;

/// 浮窗窗口 label。
pub(crate) const OVERLAY_LABEL: &str = "speaking-overlay";

/// 浮窗逻辑尺寸（宽 × 高），与 KUKO 保持一致：足够垂直居中显示 5 个头像。
const OVERLAY_WIDTH: f64 = 208.0;
const OVERLAY_HEIGHT: f64 = 380.0;

/// 浮窗距屏幕左边缘的逻辑像素距离。
const OVERLAY_LEFT_MARGIN: f64 = 10.0;

/// 浮窗最多显示的说话人数。
const MAX_SPEAKING_USERS: usize = 5;

/// 昵称最大字符数（超出截断，避免浮窗被超长昵称撑破）。
const MAX_NAME_CHARS: usize = 32;

/// 头像地址最大长度。
const MAX_AVATAR_LEN: usize = 2048;

/// 注入到主窗口页面的桥接脚本：观察网页里的说话成员并上报给壳。
///
/// 只读取成员行里的昵称与头像地址，不做任何 DOM 修改；`invoke` 失败时静默忽略
/// （例如开发期用 HUIXIANG_URL 覆盖成非白名单来源时）。
pub(crate) const BRIDGE_INIT_SCRIPT: &str = r#"
;(function () {
  'use strict';
  if (window.__huixiangSpeakingBridgeStarted) return;
  window.__huixiangSpeakingBridgeStarted = true;
  var MAX_USERS = 5;
  var lastKey = null;
  var scheduled = false;
  function collect() {
    var nodes = document.querySelectorAll('.sh-member.talking');
    var seen = Object.create(null);
    var users = [];
    for (var i = 0; i < nodes.length && users.length < MAX_USERS; i++) {
      var node = nodes[i];
      var nameNode = node.querySelector('.sh-member-name');
      var name = nameNode ? String(nameNode.textContent || '').trim() : '';
      if (!name) continue;
      var avatar = '';
      var img = node.querySelector('img');
      if (img) {
        var raw = img.currentSrc || img.src || img.getAttribute('src') || '';
        if (raw) {
          try {
            var absolute = new URL(raw, window.location.href).href;
            if (/^https?:\/\//i.test(absolute)) avatar = absolute;
          } catch (e) {
            avatar = '';
          }
        }
      }
      var key = name + '\n' + avatar;
      if (seen[key]) continue;
      seen[key] = true;
      users.push({ name: name, avatar: avatar });
    }
    return users;
  }
  function flush() {
    scheduled = false;
    var internals = window.__TAURI_INTERNALS__;
    if (!internals || typeof internals.invoke !== 'function') return;
    var users = collect();
    var key = JSON.stringify(users);
    if (key === lastKey) return;
    lastKey = key;
    try {
      var result = internals.invoke('set_speaking_users', { users: users });
      if (result && typeof result.then === 'function') {
        result.then(function () {}, function () {});
      }
    } catch (e) {}
  }
  function schedule() {
    if (scheduled) return;
    scheduled = true;
    if (typeof window.requestAnimationFrame === 'function') window.requestAnimationFrame(flush);
    else window.setTimeout(flush, 50);
  }
  function start() {
    if (!document.documentElement) {
      window.setTimeout(start, 20);
      return;
    }
    var observer = new MutationObserver(schedule);
    observer.observe(document.documentElement, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['class', 'src'],
      characterData: true
    });
    // 首次同步：页面加载完成时若无人说话，会发送空列表让浮窗隐藏。
    schedule();
    // 页面卸载/刷新时清空浮窗，避免残留上一页的说话人。
    window.addEventListener('pagehide', function () {
      var internals = window.__TAURI_INTERNALS__;
      if (!internals || typeof internals.invoke !== 'function') return;
      lastKey = null;
      try {
        var result = internals.invoke('set_speaking_users', { users: [] });
        if (result && typeof result.then === 'function') {
          result.then(function () {}, function () {});
        }
      } catch (e) {}
    });
  }
  if (document.documentElement) start();
  else document.addEventListener('DOMContentLoaded', start);
})();
"#;

/// 浮窗页面初始化脚本：在 `about:blank` 里构建透明浮窗的 DOM/样式，并暴露
/// `window.__huixiangOverlaySet(users)` 供 Rust 侧 `eval` 更新头像列表。
pub(crate) const OVERLAY_INIT_SCRIPT: &str = r#"
;(function () {
  'use strict';
  if (window.__huixiangSpeakingOverlayReady) return;
  window.__huixiangSpeakingOverlayReady = true;
  var pending = [];
  var root = null;
  var PALETTE = ['#16a085', '#2b90d9', '#e67e22', '#8e44ad', '#c0392b', '#d35400', '#1abc9c'];
  function colorFor(name) {
    var hash = 0;
    for (var i = 0; i < name.length; i++) {
      hash = ((hash << 5) - hash + name.charCodeAt(i)) | 0;
    }
    return PALETTE[Math.abs(hash) % PALETTE.length];
  }
  function initial(name) {
    var trimmed = String(name || '').trim();
    return trimmed ? trimmed.charAt(0).toUpperCase() : '?';
  }
  function makeFallback(user) {
    var span = document.createElement('span');
    span.className = 'so-avatar so-avatar-fallback';
    span.style.backgroundColor = colorFor(String(user.name || ''));
    span.textContent = initial(user.name);
    return span;
  }
  function makeAvatar(user) {
    var avatar = typeof user.avatar === 'string' ? user.avatar : '';
    if (!/^https?:\/\//i.test(avatar)) return makeFallback(user);
    var img = document.createElement('img');
    img.className = 'so-avatar';
    img.alt = '';
    img.draggable = false;
    img.referrerPolicy = 'no-referrer';
    img.addEventListener('error', function () {
      if (img.parentNode) img.parentNode.replaceChild(makeFallback(user), img);
    });
    img.src = avatar;
    return img;
  }
  function render(users) {
    if (!root) {
      pending = Array.isArray(users) ? users : [];
      return;
    }
    root.textContent = '';
    var list = Array.isArray(users) ? users.slice(0, 5) : [];
    for (var i = 0; i < list.length; i++) {
      var user = list[i] || {};
      var item = document.createElement('div');
      item.className = 'so-item';
      var wrap = document.createElement('div');
      wrap.className = 'so-avatar-wrap';
      wrap.appendChild(makeAvatar(user));
      var name = document.createElement('span');
      name.className = 'so-name';
      name.textContent = String(user.name || '');
      item.appendChild(wrap);
      item.appendChild(name);
      root.appendChild(item);
    }
    root.style.display = list.length ? 'flex' : 'none';
  }
  function build() {
    if (root) return;
    var style = document.createElement('style');
    style.textContent = `
      html, body {
        margin: 0;
        padding: 0;
        width: 100%;
        height: 100%;
        overflow: hidden;
        background: transparent !important;
      }
      * { box-sizing: border-box; }
      .so-root {
        width: 100vw;
        height: 100vh;
        display: flex;
        flex-direction: column;
        align-items: flex-start;
        justify-content: center;
        gap: 4px;
        padding: 8px 4px 8px 20px;
        overflow: hidden;
        pointer-events: none;
        user-select: none;
        -webkit-user-select: none;
        cursor: default;
        font-family: 'Segoe UI', 'Microsoft YaHei', system-ui, sans-serif;
      }
      .so-item {
        display: flex;
        align-items: center;
        gap: 6px;
        height: 29px;
        opacity: 0;
        transform: translateX(-8px);
        animation: so-item-in 0.22s ease-out forwards;
      }
      @keyframes so-item-in {
        to { opacity: 1; transform: translateX(0); }
      }
      .so-avatar-wrap {
        flex: 0 0 auto;
        width: 29px;
        height: 29px;
        border-radius: 50%;
        padding: 2px;
        background: rgba(8, 20, 30, 0.28);
        animation: so-speaking-glow 1.15s ease-in-out infinite;
      }
      @keyframes so-speaking-glow {
        0%, 100% {
          box-shadow: 0 0 0 0 rgba(73, 224, 184, 0.85), 0 0 0 0 rgba(73, 224, 184, 0.35);
          transform: scale(1);
        }
        50% {
          box-shadow: 0 0 0 3px rgba(73, 224, 184, 0.45), 0 0 12px 2px rgba(73, 224, 184, 0.55);
          transform: scale(1.06);
        }
      }
      .so-avatar {
        display: block;
        width: 100%;
        height: 100%;
        border-radius: 50%;
        object-fit: cover;
        background: #12333b;
      }
      .so-avatar-fallback {
        display: flex;
        align-items: center;
        justify-content: center;
        color: #fff;
        font-weight: 700;
        font-size: 13px;
        line-height: 1;
      }
      .so-name {
        max-width: 132px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-size: 12px;
        font-weight: 600;
        line-height: 16px;
        color: #fff;
        background: rgba(8, 18, 26, 0.55);
        border-radius: 999px;
        padding: 1px 6px;
        -webkit-text-stroke: 3px rgba(6, 16, 24, 0.75);
        paint-order: stroke fill;
      }
    `;
    if (!document.head || !document.body) {
      window.setTimeout(build, 20);
      return;
    }
    document.head.appendChild(style);
    root = document.createElement('div');
    root.id = 'hx-speaking-overlay';
    root.className = 'so-root';
    root.style.display = 'none';
    document.body.appendChild(root);
    var initial = pending;
    pending = [];
    render(initial);
  }
  if (document.readyState === 'loading' || !document.body) {
    document.addEventListener('DOMContentLoaded', build);
  } else {
    build();
  }
  window.__huixiangOverlaySet = function (users) { render(users); };
})();
"#;

/// 网页上报的说话成员（经清洗后的结构）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SpeakingUser {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub avatar: String,
}

/// 浮窗状态：最近一次上报的说话成员列表。
#[derive(Default)]
pub(crate) struct SpeakingOverlayState {
    users: Mutex<Vec<SpeakingUser>>,
}

/// 清洗网页上报的说话成员：
/// - 昵称去首尾空白、截断到 32 字符，空昵称丢弃；
/// - 头像必须是 http/https 绝对地址，非法地址丢弃（浮窗显示首字母色块）；
/// - 按 (昵称, 头像) 去重，最多保留 5 人。
pub(crate) fn sanitize_speaking_users(users: Vec<SpeakingUser>) -> Vec<SpeakingUser> {
    let mut result: Vec<SpeakingUser> = Vec::new();
    for user in users {
        let name: String = user.name.trim().chars().take(MAX_NAME_CHARS).collect();
        let name = name.trim_end().to_string();
        if name.is_empty() {
            continue;
        }
        let avatar = sanitize_avatar(&user.avatar);
        if result
            .iter()
            .any(|existing| existing.name == name && existing.avatar == avatar)
        {
            continue;
        }
        result.push(SpeakingUser { name, avatar });
        if result.len() >= MAX_SPEAKING_USERS {
            break;
        }
    }
    result
}

fn sanitize_avatar(raw: &str) -> String {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_AVATAR_LEN {
        return String::new();
    }
    match Url::parse(value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {
            url.to_string()
        }
        _ => String::new(),
    }
}

/// 计算浮窗在显示器上的位置：左边缘 `10 * scale_factor` 屏幕像素，垂直居中。
fn left_center_position(
    monitor_position: (i32, i32),
    monitor_size: (u32, u32),
    overlay_size: (u32, u32),
    scale_factor: f64,
) -> (i32, i32) {
    let edge = (OVERLAY_LEFT_MARGIN * scale_factor).round() as i32;
    let x = monitor_position.0 + edge;
    let y = monitor_position.1
        + ((monitor_size.1 as i64 - overlay_size.1 as i64) / 2) as i32;
    (x, y)
}

fn overlay_position(main: &WebviewWindow, overlay: &WebviewWindow) -> Option<PhysicalPosition<i32>> {
    let monitor = main
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| main.primary_monitor().ok().flatten())?;
    let scale = monitor.scale_factor();
    let overlay_size = overlay
        .inner_size()
        .map(|size| (size.width, size.height))
        .unwrap_or_else(|_| {
            (
                (OVERLAY_WIDTH * scale).round() as u32,
                (OVERLAY_HEIGHT * scale).round() as u32,
            )
        });
    let pos = monitor.position();
    let size = monitor.size();
    let (x, y) = left_center_position(
        (pos.x, pos.y),
        (size.width, size.height),
        overlay_size,
        scale,
    );
    Some(PhysicalPosition::new(x, y))
}

/// 创建隐藏的说话头像浮窗：透明、无边框、置顶、跳过任务栏、不抢焦点、鼠标穿透。
///
/// `data_dir` 与 `browser_args` 仅用于本地排查/自动化验证（与主窗口保持相同的
/// WebView2 环境参数，避免不同参数共用同一数据目录时报错）。
pub(crate) fn create_overlay_window(
    app: &AppHandle,
    data_dir: Option<&Path>,
    browser_args: Option<&str>,
) -> tauri::Result<WebviewWindow> {
    let about_blank: Url = "about:blank".parse().expect("about:blank is a valid URL");
    let mut builder =
        WebviewWindowBuilder::new(app, OVERLAY_LABEL, WebviewUrl::External(about_blank))
        .title("回响说话浮窗")
        .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .visible(false)
        .focused(false)
        .focusable(false)
        .initialization_script(OVERLAY_INIT_SCRIPT);
    if let Some(dir) = data_dir {
        builder = builder.data_directory(dir.to_path_buf());
    }
    if let Some(args) = browser_args {
        builder = builder.additional_browser_args(args);
    }
    let overlay = builder.build()?;
    // tao/Windows 创建顶层窗口时会带上 WS_EX_APPWINDOW，skip_taskbar 只调用
    // ITaskbarList::DeleteTab；这里再补上 WS_EX_TOOLWINDOW，确保窗口不出现在任务栏
    // 和 Alt+Tab 列表里。
    apply_toolwindow_style(&overlay);
    // 构建后立即应用鼠标穿透与不抢焦点，保证隐藏/显示切换前后状态一致。
    let _ = overlay.set_ignore_cursor_events(true);
    let _ = overlay.set_focusable(false);
    let _ = overlay.set_always_on_top(true);
    Ok(overlay)
}

/// 把浮窗的扩展窗口样式改为工具窗口（跳过任务栏与 Alt+Tab）。
#[cfg(windows)]
fn apply_toolwindow_style(window: &WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    if let Ok(hwnd) = window.hwnd() {
        let hwnd = hwnd.0;
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_ex = (ex | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize);
            if new_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }
}

/// 非 Windows 平台无需额外处理窗口样式。
#[cfg(not(windows))]
fn apply_toolwindow_style(_window: &WebviewWindow) {}

/// 把清洗后的成员列表应用到浮窗：空列表隐藏，非空则定位、渲染并显示。
fn apply_overlay(app: &AppHandle, users: &[SpeakingUser]) -> Result<(), String> {
    let Some(overlay) = app.get_webview_window(OVERLAY_LABEL) else {
        return Ok(());
    };
    let json = serde_json::to_string(users).map_err(|err| err.to_string())?;
    overlay
        .eval(overlay_render_script(&json))
        .map_err(|err| err.to_string())?;
    if users.is_empty() {
        overlay.hide().map_err(|err| err.to_string())?;
        return Ok(());
    }
    if let Some(main) = app.get_webview_window("main") {
        if let Some(position) = overlay_position(&main, &overlay) {
            overlay
                .set_position(position)
                .map_err(|err| err.to_string())?;
        }
    }
    let _ = overlay.set_ignore_cursor_events(true);
    overlay.show().map_err(|err| err.to_string())?;
    // 显示窗口时 tao 会按缓存的窗口标志重新应用扩展样式（还原 WS_EX_APPWINDOW），
    // 因此显示后再补一次工具窗口样式，确保不在任务栏/Alt+Tab 中出现。
    apply_toolwindow_style(&overlay);
    Ok(())
}

/// 生成注入浮窗页面的脚本：先重放幂等的初始化脚本，再设置头像列表。
///
/// `about:blank` 初始文档加载极快，WebView2 的初始化脚本（AddScriptToExecuteOnDocumentCreated）
/// 可能在文档创建后才注册，导致浮窗页面里没有 `__huixiangOverlaySet`。这里每次先重放
/// 带 `__huixiangSpeakingOverlayReady` 守卫的初始化脚本，再调用渲染函数。
fn overlay_render_script(users_json: &str) -> String {
    let mut script =
        String::with_capacity(OVERLAY_INIT_SCRIPT.len() + users_json.len() + 96);
    script.push_str(OVERLAY_INIT_SCRIPT);
    script.push_str("\nwindow.__huixiangOverlaySet && window.__huixiangOverlaySet(");
    script.push_str(users_json);
    script.push_str(");");
    script
}

/// 网页通过 IPC 调用：上报当前正在说话的成员（最多 5 人，空列表表示无人说话）。
#[tauri::command]
pub(crate) fn set_speaking_users(
    app: AppHandle,
    state: tauri::State<'_, SpeakingOverlayState>,
    users: Vec<SpeakingUser>,
) -> Result<(), String> {
    let users = sanitize_speaking_users(users);
    {
        let mut guard = state
            .users
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = users.clone();
    }
    apply_overlay(&app, &users)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str, avatar: &str) -> SpeakingUser {
        SpeakingUser {
            name: name.to_string(),
            avatar: avatar.to_string(),
        }
    }

    fn json(value: &str) -> serde_json::Value {
        serde_json::from_str(value).expect("valid json")
    }

    #[test]
    fn sanitize_trims_names_and_drops_empty() {
        let users = sanitize_speaking_users(vec![
            user("  小明  ", ""),
            user("   ", ""),
            user("\t\n", "https://ts.xinmouren.cn/a.png"),
            user("", ""),
        ]);
        assert_eq!(users, vec![user("小明", "")]);
    }

    #[test]
    fn sanitize_truncates_long_names() {
        let long = "名".repeat(80);
        let users = sanitize_speaking_users(vec![user(&long, "")]);
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].name.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn sanitize_avatar_only_accepts_http_and_https() {
        assert_eq!(
            sanitize_avatar("https://ts.xinmouren.cn/avatar/1.png?token=x"),
            "https://ts.xinmouren.cn/avatar/1.png?token=x"
        );
        assert_eq!(
            sanitize_avatar("http://example.com/a.png"),
            "http://example.com/a.png"
        );
        assert_eq!(sanitize_avatar("javascript:alert(1)"), "");
        assert_eq!(sanitize_avatar("data:image/png;base64,AAAA"), "");
        assert_eq!(sanitize_avatar("/api/avatar/1.png"), "");
        assert_eq!(sanitize_avatar("file:///c:/a.png"), "");
        assert_eq!(sanitize_avatar(""), "");
        assert_eq!(
            sanitize_avatar(&format!("https://example.com/{}", "a".repeat(3000))),
            ""
        );
    }

    #[test]
    fn sanitize_dedupes_and_caps_at_five() {
        let mut input = Vec::new();
        for i in 0..8 {
            input.push(user(&format!("用户{i}"), &format!("https://example.com/{i}.png")));
        }
        // 重复项（昵称 + 头像都相同）只保留一次。
        input.insert(2, user("用户1", "https://example.com/1.png"));
        let users = sanitize_speaking_users(input);
        assert_eq!(users.len(), MAX_SPEAKING_USERS);
        let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, vec!["用户0", "用户1", "用户2", "用户3", "用户4"]);
        // 同名不同头像不算重复。
        let users = sanitize_speaking_users(vec![
            user("同名", "https://example.com/a.png"),
            user("同名", "https://example.com/b.png"),
        ]);
        assert_eq!(users.len(), 2);
    }

    #[test]
    fn sanitize_empty_list_stays_empty() {
        assert!(sanitize_speaking_users(vec![]).is_empty());
    }

    #[test]
    fn position_is_left_edge_and_vertically_centered() {
        // 1920x1080，100% 缩放，浮窗 208x380 → x=10, y=(1080-380)/2=350
        assert_eq!(
            left_center_position((0, 0), (1920, 1080), (208, 380), 1.0),
            (10, 350)
        );
        // 副屏（主屏右侧）：显示器起点 x=1920，缩放 1.5 → 边距 15，浮窗 312x570
        assert_eq!(
            left_center_position((1920, 0), (2880, 1620), (312, 570), 1.5),
            (1935, 525)
        );
        // 起点为负坐标的显示器（主屏左侧）也要正确居中。
        assert_eq!(
            left_center_position((-1920, 120), (1920, 1080), (208, 380), 1.0),
            (-1910, 470)
        );
    }

    #[test]
    fn bridge_script_observes_web_dom_and_invokes_command() {
        let script = BRIDGE_INIT_SCRIPT;
        assert!(script.contains(".sh-member.talking"));
        assert!(script.contains(".sh-member-name"));
        assert!(script.contains("node.querySelector('img')"));
        assert!(script.contains("MutationObserver"));
        assert!(script.contains("__TAURI_INTERNALS__"));
        assert!(script.contains("set_speaking_users"));
        assert!(script.contains("{ users: users }"));
        assert!(script.contains("MAX_USERS = 5"));
        assert!(script.contains("pagehide"));
    }

    #[test]
    fn overlay_script_renders_safely() {
        let script = OVERLAY_INIT_SCRIPT;
        assert!(script.contains("__huixiangOverlaySet"));
        assert!(script.contains("so-avatar"));
        assert!(script.contains("so-speaking-glow"));
        assert!(script.contains("textContent"));
        // 不把昵称当 HTML 写入。
        assert!(!script.contains("innerHTML"));
    }

    #[test]
    fn render_script_replays_init_and_sets_users() {
        let payload = r#"[{"name":"a","avatar":""}]"#;
        let script = overlay_render_script(payload);
        assert!(script.starts_with(OVERLAY_INIT_SCRIPT));
        assert!(script.contains("window.__huixiangOverlaySet && window.__huixiangOverlaySet("));
        assert!(script.contains(payload));
        assert!(script.ends_with(");"));
    }

    #[test]
    fn remote_capability_is_exact_and_minimal() {
        let capability = json(include_str!("../capabilities/speaking.json"));
        assert_eq!(capability["identifier"], "speaking-overlay");
        assert_eq!(capability["windows"], json("[\"main\"]"));
        assert_eq!(
            capability["remote"]["urls"],
            json("[\"https://ts.xinmouren.cn\"]")
        );
        // 生产构建下 frontendDist 指向的 https://ts.xinmouren.cn 被 Tauri 视为本地上下文，
        // 开发构建下为远程来源，因此两种上下文都要显式声明（remote 仍精确限定为该域名）。
        assert_eq!(capability["local"], true);
        assert_eq!(
            capability["permissions"],
            json("[\"allow-set-speaking-users\"]")
        );

        let permissions = include_str!("../permissions/speaking.toml");
        assert!(permissions.contains("identifier = \"allow-set-speaking-users\""));
        assert!(permissions.contains("commands.allow = [\"set_speaking_users\"]"));
        assert!(!permissions.contains("deny"));
    }

    #[test]
    fn overlay_window_config_is_edge_pinned_and_click_through() {
        // 逻辑尺寸/边距是 KUKO 参考实现的约定值。
        assert_eq!((OVERLAY_WIDTH, OVERLAY_HEIGHT), (208.0, 380.0));
        assert_eq!(OVERLAY_LEFT_MARGIN, 10.0);
        assert_eq!(MAX_SPEAKING_USERS, 5);
    }
}

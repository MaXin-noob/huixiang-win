//! 说话头像浮窗：网页版把「当前说话成员」同步给壳，壳在屏幕边缘显示置顶头像浮窗。
//!
//! 数据流：
//!   网页（仅 `https://ts.xinmouren.cn`）观察 `.sh-member.talking` → IPC `set_speaking_users`
//!   → 清洗后的成员列表 → 浮窗页面（`about:blank` + 初始化脚本）渲染头像并显示窗口；
//!   列表为空时隐藏浮窗。
//!
//! 用户可在客户端设置里调整浮窗开关、最多显示人数（1–10）、贴靠边缘（左/右）与尺寸档位
//! （小/中/大），修改即时生效（见 `refresh_overlay`）。
//!
//! 安全约束：
//! - IPC 权限只授予 `main` 窗口：生产构建下 Tauri 把 `frontendDist` 指向的
//!   `https://ts.xinmouren.cn` 判定为本地上下文，开发构建下判定为远程来源，因此
//!   capability 同时允许 local 与 remote `https://ts.xinmouren.cn`（见 capabilities/speaking.json）；
//! - 用户名只作为 `textContent` 写入浮窗，头像只接受 http/https 绝对地址。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::window::Color;
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

use crate::settings::{
    OverlayPosition, OverlaySettings, OverlaySize, MAX_OVERLAY_USERS, MIN_OVERLAY_USERS,
};
use crate::speaking_slots::{OverlaySlot, SpeakingSlots};

/// 浮窗窗口 label。
pub(crate) const OVERLAY_LABEL: &str = "speaking-overlay";

/// 浮窗距屏幕边缘的逻辑像素距离。
const OVERLAY_EDGE_MARGIN: f64 = 10.0;

/// 浮窗上下内边距（逻辑像素）。
const OVERLAY_VERTICAL_PADDING: f64 = 8.0;

/// 浮窗隐藏后经过多久销毁其窗口（WebView2）以释放内存；再次有人说话时按需重建。
const OVERLAY_IDLE_RELEASE_DELAY: Duration = Duration::from_secs(30);

/// 仅用于本地排查/自动化验证：覆盖浮窗空闲销毁延迟（毫秒，0 或非法值忽略）。
const OVERLAY_IDLE_RELEASE_ENV: &str = "HUIXIANG_OVERLAY_IDLE_RELEASE_MS";

/// 昵称最大字符数（超出截断，避免浮窗被超长昵称撑破）。
const MAX_NAME_CHARS: usize = 32;

/// 头像地址最大长度。
const MAX_AVATAR_LEN: usize = 2048;

/// 浮窗逻辑几何与排版参数（由设置里的尺寸档位/边缘/人数换算而来）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OverlayMetrics {
    /// 浮窗逻辑宽度。
    pub width: f64,
    /// 浮窗逻辑高度（至少能容纳 `max_users` 个条目）。
    pub height: f64,
    /// 头像（含外圈）逻辑尺寸。
    pub avatar_size: f64,
    /// 单个条目逻辑高度。
    pub item_height: f64,
    /// 条目间距。
    pub gap: f64,
    /// 昵称字号。
    pub font_size: f64,
    /// 昵称最大宽度。
    pub name_max: f64,
    /// 左侧内边距（按贴靠方向取值）。
    pub pad_left: f64,
    /// 右侧内边距（按贴靠方向取值）。
    pub pad_right: f64,
    /// 是否贴靠右边缘。
    pub right_aligned: bool,
    /// 最多显示人数。
    pub max_users: usize,
}

impl OverlayMetrics {
    /// 逻辑尺寸换算到物理像素。
    pub(crate) fn physical_size(&self, scale_factor: f64) -> (u32, u32) {
        (
            (self.width * scale_factor).round().max(1.0) as u32,
            (self.height * scale_factor).round().max(1.0) as u32,
        )
    }

    /// 传给浮窗页面的配置 JSON。
    pub(crate) fn script_config(&self) -> OverlayScriptConfig {
        OverlayScriptConfig {
            max_users: self.max_users,
            position: if self.right_aligned { "right" } else { "left" },
            avatar_size: self.avatar_size,
            item_height: self.item_height,
            gap: self.gap,
            font_size: self.font_size,
            name_max: self.name_max,
            pad_left: self.pad_left,
            pad_right: self.pad_right,
        }
    }
}

/// 注入浮窗脚本的配置对象（camelCase）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OverlayScriptConfig {
    pub max_users: usize,
    pub position: &'static str,
    pub avatar_size: f64,
    pub item_height: f64,
    pub gap: f64,
    pub font_size: f64,
    pub name_max: f64,
    pub pad_left: f64,
    pub pad_right: f64,
}

/// 根据浮窗设置计算逻辑几何与排版参数。
pub(crate) fn overlay_metrics(settings: &OverlaySettings) -> OverlayMetrics {
    let max_users = settings.max_users.clamp(MIN_OVERLAY_USERS, MAX_OVERLAY_USERS) as usize;
    let (width, base_height, avatar_size, item_height, gap, font_size, name_max, pad): (
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
    ) = match settings.size {
            OverlaySize::Small => (168.0, 300.0, 22.0, 22.0, 3.0, 10.0, 98.0, 20.0),
            OverlaySize::Medium => (208.0, 380.0, 29.0, 29.0, 4.0, 12.0, 132.0, 20.0),
            OverlaySize::Large => (256.0, 460.0, 38.0, 38.0, 5.0, 15.0, 166.0, 22.0),
        };
    // 高度按人数动态兜底，确保 max_users 个条目不会被裁剪（基础高度本来就够 10 人）。
    let needed = OVERLAY_VERTICAL_PADDING * 2.0
        + item_height * max_users as f64
        + gap * (max_users.saturating_sub(1)) as f64;
    let height = base_height.max(needed.ceil());
    let right_aligned = settings.position == OverlayPosition::Right;
    let (pad_left, pad_right) = if right_aligned {
        (4.0, pad)
    } else {
        (pad, 4.0)
    };
    OverlayMetrics {
        width,
        height,
        avatar_size,
        item_height,
        gap,
        font_size,
        name_max,
        pad_left,
        pad_right,
        right_aligned,
        max_users,
    }
}

/// 注入到主窗口页面的桥接脚本：观察网页里的说话成员并上报给壳。
///
/// 只读取成员行里的昵称与头像地址，不做任何 DOM 修改；`invoke` 失败时静默忽略
/// （例如开发期用 HUIXIANG_URL 覆盖成非白名单来源时）。
///
/// 上报人数上限由 `window.__huixiangBridgeMaxUsers`（初始化脚本里按设置写入）控制，
/// 运行中可通过 `window.__huixiangSetMaxUsers(n)` 调整。
pub(crate) const BRIDGE_INIT_SCRIPT: &str = r#"
;(function () {
  'use strict';
  if (window.__huixiangSpeakingBridgeStarted) return;
  window.__huixiangSpeakingBridgeStarted = true;
  var HARD_MAX = 10;
  var currentMax = Math.min(HARD_MAX, Math.max(1, Number(window.__huixiangBridgeMaxUsers) || 5));
  var lastKey = null;
  var scheduled = false;
  function collect() {
    var nodes = document.querySelectorAll('.sh-member.talking');
    var seen = Object.create(null);
    var users = [];
    for (var i = 0; i < nodes.length && users.length < currentMax; i++) {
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
  window.__huixiangSetMaxUsers = function (n) {
    var next = Math.min(HARD_MAX, Math.max(1, Number(n) || 1));
    if (next === currentMax) return;
    currentMax = next;
    lastKey = null;
    schedule();
  };
  if (document.documentElement) start();
  else document.addEventListener('DOMContentLoaded', start);
})();
"#;

/// 浮窗页面初始化脚本：在 `about:blank` 里构建透明浮窗的 DOM/样式，并暴露
/// `window.__huixiangOverlayApply(config, users)` / `window.__huixiangOverlaySet(users)`
/// 供 Rust 侧 `eval` 更新配置与头像列表。
pub(crate) const OVERLAY_INIT_SCRIPT: &str = r#"; (function () {
  'use strict';
  if (window.__huixiangSpeakingOverlayReady) return;
  window.__huixiangSpeakingOverlayReady = true;
  var pending = [];
  var root = null;
  var slotEls = [];
  var itemBySlot = Object.create(null);
  var maxUsers = 5;
  var rightAligned = false;
  var currentConfig = null;
  var PALETTE = ['#16a085', '#2b90d9', '#e67e22', '#8e44ad', '#c0392b', '#d35400', '#1abc9c'];
  function clampUsers(value) {
    var n = Number(value);
    if (!isFinite(n)) return 5;
    n = Math.round(n);
    if (n < 1) n = 1;
    if (n > 10) n = 10;
    return n;
  }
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
  function createSlotEls() {
    if (!root) return;
    root.textContent = '';
    slotEls = [];
    itemBySlot = Object.create(null);
    for (var i = 0; i < maxUsers; i++) {
      var slotEl = document.createElement('div');
      slotEl.className = 'so-slot';
      slotEl.setAttribute('data-slot', String(i));
      root.appendChild(slotEl);
      slotEls.push(slotEl);
    }
  }
  function buildItem(name, avatar) {
    var item = document.createElement('div');
    item.className = 'so-item so-item-enter';
    var wrap = document.createElement('div');
    wrap.className = 'so-avatar-wrap';
    wrap.appendChild(makeAvatar({ name: name, avatar: avatar }));
    var nameEl = document.createElement('span');
    nameEl.className = 'so-name';
    nameEl.textContent = String(name || '');
    item.appendChild(wrap);
    item.appendChild(nameEl);
    return item;
  }
  function removeItem(slot) {
    var record = itemBySlot[slot];
    if (record && record.el && record.el.parentNode) {
      record.el.parentNode.removeChild(record.el);
    }
    delete itemBySlot[slot];
  }
  function render(items) {
    if (!root) {
      pending = Array.isArray(items) ? items : [];
      return;
    }
    var list = Array.isArray(items) ? items : [];
    var visible = Object.create(null);
    var hasVisible = false;
    for (var i = 0; i < list.length; i++) {
      var item = list[i];
      if (!item || typeof item !== 'object') continue;
      var slot = Number(item.slot);
      if (!isFinite(slot)) slot = i;
      slot = Math.floor(slot);
      if (slot < 0 || slot >= maxUsers) continue;
      var name = String(item.name || '');
      var avatar = typeof item.avatar === 'string' ? item.avatar : '';
      visible[slot] = true;
      hasVisible = true;
      var key = name + '\n' + avatar;
      var record = itemBySlot[slot];
      if (record && record.key === key) {
        // 同一个人的状态更新：保留原节点，不重新触发入场动画。
        continue;
      }
      removeItem(slot);
      var el = buildItem(name, avatar);
      slotEls[slot].appendChild(el);
      itemBySlot[slot] = { key: key, el: el };
    }
    for (var s in itemBySlot) {
      if (!visible[s]) removeItem(s);
    }
    root.style.display = hasVisible ? 'flex' : 'none';
  }
  function applyConfig(config) {
    if (!config || typeof config !== 'object') return;
    currentConfig = config;
    var nextMax = clampUsers(config.maxUsers);
    rightAligned = config.position === 'right';
    var rootEl = document.documentElement;
    if (rootEl && rootEl.style && rootEl.style.setProperty) {
      var vars = {
        '--so-avatar-size': Number(config.avatarSize) || 29,
        '--so-item-height': Number(config.itemHeight) || 29,
        '--so-gap': Number(config.gap) || 4,
        '--so-font': Number(config.fontSize) || 12,
        '--so-name-max': Number(config.nameMax) || 132,
        '--so-pad-left': Number(config.padLeft) || 20,
        '--so-pad-right': Number(config.padRight) || 4
      };
      for (var key in vars) {
        rootEl.style.setProperty(key, String(vars[key]) + 'px');
      }
    }
    if (root) {
      root.classList.toggle('so-right', rightAligned);
      if (nextMax !== maxUsers) {
        maxUsers = nextMax;
        createSlotEls();
      }
    } else {
      maxUsers = nextMax;
    }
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
        gap: var(--so-gap, 4px);
        padding: 8px var(--so-pad-right, 4px) 8px var(--so-pad-left, 20px);
        overflow: hidden;
        pointer-events: none;
        user-select: none;
        -webkit-user-select: none;
        cursor: default;
        font-family: 'Segoe UI', 'Microsoft YaHei', system-ui, sans-serif;
      }
      .so-root.so-right {
        align-items: flex-end;
      }
      .so-slot {
        display: flex;
        align-items: center;
        flex: 0 0 auto;
        width: 100%;
        height: var(--so-item-height, 29px);
      }
      .so-root.so-right .so-slot {
        justify-content: flex-end;
      }
      .so-item {
        display: flex;
        align-items: center;
        gap: 6px;
        height: 100%;
        opacity: 1;
      }
      .so-item.so-item-enter {
        animation: so-item-in 0.22s ease-out both;
      }
      .so-root.so-right .so-item.so-item-enter {
        animation-name: so-item-in-right;
      }
      @keyframes so-item-in {
        from { opacity: 0; transform: translateX(-8px); }
        to { opacity: 1; transform: translateX(0); }
      }
      @keyframes so-item-in-right {
        from { opacity: 0; transform: translateX(8px); }
        to { opacity: 1; transform: translateX(0); }
      }
      .so-avatar-wrap {
        flex: 0 0 auto;
        width: var(--so-avatar-size, 29px);
        height: var(--so-avatar-size, 29px);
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
        font-size: calc(var(--so-avatar-size, 29px) * 0.45);
        line-height: 1;
      }
      .so-name {
        max-width: var(--so-name-max, 132px);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-size: var(--so-font, 12px);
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
    root.className = 'so-root' + (rightAligned ? ' so-right' : '');
    root.style.display = 'none';
    document.body.appendChild(root);
    createSlotEls();
    var initialItems = pending;
    pending = [];
    render(initialItems);
  }
  if (document.readyState === 'loading' || !document.body) {
    document.addEventListener('DOMContentLoaded', build);
  } else {
    build();
  }
  window.__huixiangOverlaySet = function (items) { render(items); };
  window.__huixiangOverlayApply = function (config, items) {
    applyConfig(config);
    render(items);
  };
  window.__huixiangOverlayState = function () {
    return { maxUsers: maxUsers, right: rightAligned, count: Object.keys(itemBySlot).length };
  };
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

/// 浮窗状态：槽位状态机 + 计时器代号（每次上报/设置刷新递增，旧计时器据此失效）。
#[derive(Default)]
pub(crate) struct SpeakingOverlayState {
    inner: Mutex<SpeakingOverlayInner>,
}

#[derive(Default)]
struct SpeakingOverlayInner {
    slots: SpeakingSlots,
    generation: u64,
}

/// 清洗网页上报的说话成员：
/// - 昵称去首尾空白、截断到 32 字符，空昵称丢弃；
/// - 头像必须是 http/https 绝对地址，非法地址丢弃（浮窗显示首字母色块）；
/// - 按 (昵称, 头像) 去重，最多保留 `max_users` 人（1–10）。
pub(crate) fn sanitize_speaking_users(users: Vec<SpeakingUser>, max_users: usize) -> Vec<SpeakingUser> {
    let limit = max_users.clamp(MIN_OVERLAY_USERS as usize, MAX_OVERLAY_USERS as usize);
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
        if result.len() >= limit {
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

/// 计算浮窗在显示器上的位置：贴靠左/右边缘 `10 * scale_factor` 屏幕像素，垂直居中。
pub(crate) fn overlay_position_in_monitor(
    monitor_position: (i32, i32),
    monitor_size: (u32, u32),
    overlay_size: (u32, u32),
    scale_factor: f64,
    position: OverlayPosition,
) -> (i32, i32) {
    let edge = (OVERLAY_EDGE_MARGIN * scale_factor).round() as i32;
    let x = match position {
        OverlayPosition::Left => monitor_position.0 + edge,
        OverlayPosition::Right => {
            monitor_position.0 + monitor_size.0 as i32 - overlay_size.0 as i32 - edge
        }
    };
    let y = monitor_position.1 + ((monitor_size.1 as i64 - overlay_size.1 as i64) / 2) as i32;
    (x, y)
}

/// 主窗口所在显示器上浮窗的物理位置。
fn overlay_position(
    main: &WebviewWindow,
    metrics: &OverlayMetrics,
    position: OverlayPosition,
) -> Option<PhysicalPosition<i32>> {
    let monitor = main
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| main.primary_monitor().ok().flatten())?;
    let scale = monitor.scale_factor();
    let overlay_size = metrics.physical_size(scale);
    let pos = monitor.position();
    let size = monitor.size();
    let (x, y) = overlay_position_in_monitor(
        (pos.x, pos.y),
        (size.width, size.height),
        overlay_size,
        scale,
        position,
    );
    Some(PhysicalPosition::new(x, y))
}

/// 创建隐藏的说话头像浮窗：透明、无边框、置顶、跳过任务栏、不抢焦点、鼠标穿透。
///
/// `data_dir` 与 `browser_args` 仅用于本地排查/自动化验证（与主窗口保持相同的
/// WebView2 环境参数，避免不同参数共用同一数据目录时报错）。
///
/// 浮窗不再在启动时创建：首次有人说话（或设置刷新需要显示）时才按需创建，
/// 空闲一段时间后销毁窗口释放 WebView2 内存（见 `schedule_overlay_release`）。
pub(crate) fn create_overlay_window(
    app: &AppHandle,
    data_dir: Option<&Path>,
    browser_args: Option<&str>,
) -> tauri::Result<WebviewWindow> {
    let about_blank: Url = "about:blank".parse().expect("about:blank is a valid URL");
    // 初始尺寸取中等档位基准值；真正的大小会在 apply_overlay 时按设置调整。
    let initial = overlay_metrics(&OverlaySettings::default());
    let mut builder =
        WebviewWindowBuilder::new(app, OVERLAY_LABEL, WebviewUrl::External(about_blank))
        .title("回响说话浮窗")
        .inner_size(initial.width, initial.height)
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

/// 把清洗后的成员列表与浮窗设置应用到浮窗：
/// - `overlay.enabled == false` 或列表为空 → 隐藏（浮窗不存在时什么都不做，避免无谓创建）；
/// - 浮窗窗口存在 → 按档位设置尺寸/位置/排版并显示；
/// - 浮窗窗口不存在 → 请求后台线程按需创建（创建完成后按最新状态应用）。
fn apply_overlay(
    app: &AppHandle,
    visible: &[OverlaySlot],
    settings: &OverlaySettings,
) -> Result<(), String> {
    if !settings.enabled || visible.is_empty() {
        if let Some(overlay) = app.get_webview_window(OVERLAY_LABEL) {
            overlay.hide().map_err(|err| err.to_string())?;
        }
        return Ok(());
    }
    match app.get_webview_window(OVERLAY_LABEL) {
        Some(overlay) => show_overlay_window(&overlay, app, visible, settings),
        None => {
            request_overlay_creation(app.clone());
            Ok(())
        }
    }
}

/// 把可见成员排版、尺寸、位置与显示状态应用到一个已存在的浮窗窗口。
fn show_overlay_window(
    overlay: &WebviewWindow,
    app: &AppHandle,
    visible: &[OverlaySlot],
    settings: &OverlaySettings,
) -> Result<(), String> {
    let metrics = overlay_metrics(settings);
    let config = serde_json::to_string(&metrics.script_config()).map_err(|err| err.to_string())?;
    let items_json = serde_json::to_string(visible).map_err(|err| err.to_string())?;
    overlay
        .eval(overlay_render_script(&config, &items_json))
        .map_err(|err| err.to_string())?;
    let scale = app
        .get_webview_window("main")
        .and_then(|main| main.current_monitor().ok().flatten())
        .map(|monitor| monitor.scale_factor())
        .unwrap_or(1.0);
    let (width, height) = metrics.physical_size(scale);
    overlay
        .set_size(PhysicalSize::new(width, height))
        .map_err(|err| err.to_string())?;
    if let Some(main) = app.get_webview_window("main") {
        if let Some(position) = overlay_position(&main, &metrics, settings.position) {
            overlay
                .set_position(position)
                .map_err(|err| err.to_string())?;
        }
    }
    let _ = overlay.set_ignore_cursor_events(true);
    overlay.show().map_err(|err| err.to_string())?;
    // 显示窗口时 tao 会按缓存的窗口标志重新应用扩展样式（还原 WS_EX_APPWINDOW），
    // 因此显示后再补一次工具窗口样式，确保不在任务栏/Alt+Tab 中出现。
    apply_toolwindow_style(overlay);
    Ok(())
}

/// 是否已有一个后台线程正在创建浮窗（避免说话状态高频上报时重复创建）。
static OVERLAY_CREATION_PENDING: AtomicBool = AtomicBool::new(false);

/// 后台线程按需创建浮窗。
///
/// 不能在同步 IPC 命令（主线程回调，如 `set_speaking_users`）里直接创建第二个 WebView2：
/// 窗口创建会阻塞等待主事件循环处理创建任务，而主线程正卡在 IPC 回调里，页面 `invoke` 会永远不返回。
/// 因此放到独立线程创建（Tauri 会把创建任务派发回主事件循环并等待其完成），创建完成后按最新状态应用。
fn request_overlay_creation(app: AppHandle) {
    if OVERLAY_CREATION_PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let data_dir = crate::webview_data_dir();
        let browser_args = crate::debug_browser_args();
        let started = Instant::now();
        let result = create_overlay_window(&app, data_dir.as_deref(), browser_args.as_deref());
        OVERLAY_CREATION_PENDING.store(false, Ordering::SeqCst);
        match result {
            Ok(_) => {
                eprintln!(
                    "[huixiang-win] 按需创建说话头像浮窗耗时 {}ms",
                    started.elapsed().as_millis()
                );
                refresh_overlay_after_creation(&app);
            }
            Err(err) => {
                eprintln!("[huixiang-win] 按需创建说话头像浮窗失败: {err}");
            }
        }
    });
}

/// 浮窗创建完成后按最新状态重新应用（不递增 generation，避免打断残留计时与空闲销毁）。
fn refresh_overlay_after_creation(app: &AppHandle) {
    let settings = app.state::<crate::AppState>().settings_snapshot();
    let state = app.state::<SpeakingOverlayState>();
    let (visible, generation) = {
        let inner = state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (inner.slots.visible(Instant::now()), inner.generation)
    };
    if let Err(err) = apply_overlay(app, &visible, &settings.overlay) {
        eprintln!("[huixiang-win] 应用说话浮窗失败: {err}");
    }
    if !(settings.overlay.enabled && !visible.is_empty()) {
        schedule_overlay_release(app.clone(), generation);
    }
}

/// 浮窗空闲销毁延迟：默认 30 秒，可用 `HUIXIANG_OVERLAY_IDLE_RELEASE_MS` 覆盖（仅排查/验证）。
fn overlay_idle_release_delay() -> Duration {
    std::env::var(OVERLAY_IDLE_RELEASE_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(OVERLAY_IDLE_RELEASE_DELAY)
}

/// 浮窗隐藏后延迟销毁其窗口（及其 WebView2），释放第二套 WebView 的内存。
///
/// 只在该 `generation` 仍有效、设置未禁用/未再有可见成员、窗口仍隐藏时销毁；
/// 期间只要有人再次说话（`set_speaking_users` 递增 generation）就放弃销毁，
/// 避免说话/停顿交替时反复重建 WebView。
fn schedule_overlay_release(app: AppHandle, generation: u64) {
    let delay = overlay_idle_release_delay();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let state = app.state::<SpeakingOverlayState>();
        let settings = app.state::<crate::AppState>().settings_snapshot();
        let destroyed = {
            let inner = state
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.generation != generation {
                return;
            }
            if settings.overlay.enabled && !inner.slots.visible(Instant::now()).is_empty() {
                return;
            }
            let Some(overlay) = app.get_webview_window(OVERLAY_LABEL) else {
                return;
            };
            if overlay.is_visible().unwrap_or(true) {
                return;
            }
            match overlay.destroy() {
                Ok(()) => true,
                Err(err) => {
                    eprintln!("[huixiang-win] 销毁空闲说话头像浮窗失败: {err}");
                    false
                }
            }
        };
        if destroyed {
            eprintln!(
                "[huixiang-win] 说话头像浮窗空闲 {}ms，已销毁窗口释放内存",
                delay.as_millis()
            );
        }
    });
}

/// 读取当前设置并重新应用浮窗（设置变更后调用，让开关/人数/位置/尺寸即时生效）。
pub(crate) fn refresh_overlay(app: &AppHandle) {
    let app_state = app.state::<crate::AppState>();
    let settings = app_state.settings_snapshot();
    let state = app.state::<SpeakingOverlayState>();
    let now = Instant::now();
    let (result, next, generation, hidden) = {
        let mut inner = state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.slots.set_capacity(settings.overlay.max_users as usize);
        inner.generation = inner.generation.wrapping_add(1);
        let visible = inner.slots.visible(now);
        let next = inner.slots.next_expiry(now);
        let result = apply_overlay(app, &visible, &settings.overlay);
        let hidden = !(settings.overlay.enabled && !visible.is_empty());
        (result, next, inner.generation, hidden)
    };
    if let Err(err) = result {
        eprintln!("[huixiang-win] 应用说话浮窗设置失败: {err}");
    }
    if hidden {
        schedule_overlay_release(app.clone(), generation);
    }
    if let Some(deadline) = next {
        spawn_linger_timer(app.clone(), deadline, generation);
    }
}

/// 生成注入浮窗页面的脚本：先重放幂等的初始化脚本，再应用配置与头像列表。
///
/// `about:blank` 初始文档加载极快，WebView2 的初始化脚本（AddScriptToExecuteOnDocumentCreated）
/// 可能在文档创建后才注册，导致浮窗页面里没有 `__huixiangOverlaySet`。这里每次先重放
/// 带 `__huixiangSpeakingOverlayReady` 守卫的初始化脚本，再调用渲染函数。
fn overlay_render_script(config_json: &str, items_json: &str) -> String {
    let mut script = String::with_capacity(
        OVERLAY_INIT_SCRIPT.len() + config_json.len() + items_json.len() + 120,
    );
    script.push_str(OVERLAY_INIT_SCRIPT);
    script.push_str("\nwindow.__huixiangOverlayApply && window.__huixiangOverlayApply(");
    script.push_str(config_json);
    script.push_str(",");
    script.push_str(items_json);
    script.push_str(");");
    script
}

/// 网页通过 IPC 调用：上报当前正在说话的成员（顺序无关；同批新发言人按上报顺序追加）。
///
/// 槽位状态机处理 0.5s 残留、固定槽位与满员策略，结果下发浮窗；若有人处于残留期，
/// 再起一个后台计时器，到期后重新计算并刷新浮窗（没有可见成员时隐藏）。
#[tauri::command]
pub(crate) fn set_speaking_users(
    app: AppHandle,
    state: tauri::State<'_, SpeakingOverlayState>,
    users: Vec<SpeakingUser>,
) -> Result<(), String> {
    let settings = app.state::<crate::AppState>().settings_snapshot();
    let active = sanitize_speaking_users(users, settings.overlay.max_users as usize);
    let now = Instant::now();
    let (result, next, generation, hidden) = {
        let mut inner = state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.slots.set_capacity(settings.overlay.max_users as usize);
        inner.slots.update(&active, now);
        inner.generation = inner.generation.wrapping_add(1);
        let visible = inner.slots.visible(now);
        let next = inner.slots.next_expiry(now);
        let result = apply_overlay(&app, &visible, &settings.overlay);
        let hidden = !(settings.overlay.enabled && !visible.is_empty());
        (result, next, inner.generation, hidden)
    };
    if hidden {
        schedule_overlay_release(app.clone(), generation);
    }
    if let Some(deadline) = next {
        spawn_linger_timer(app.clone(), deadline, generation);
    }
    result
}

/// 后台等待残留到期：到期后重新计算可见成员并刷新浮窗；之后若还有残留到期则继续等待。
///
/// 每次上报/设置刷新都会递增 `generation`，旧计时器醒来发现代号不符直接退出。
fn spawn_linger_timer(app: AppHandle, deadline: Instant, generation: u64) {
    std::thread::spawn(move || {
        let mut target = deadline;
        loop {
            let now = Instant::now();
            if let Some(wait) = target.checked_duration_since(now) {
                std::thread::sleep(wait + Duration::from_millis(2));
            }
            let state = app.state::<SpeakingOverlayState>();
            let settings = app.state::<crate::AppState>().settings_snapshot();
            let (result, next, hidden) = {
                let inner = state
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if inner.generation != generation {
                    return;
                }
                let now = Instant::now();
                let visible = inner.slots.visible(now);
                let next = inner.slots.next_expiry(now);
                let result = apply_overlay(&app, &visible, &settings.overlay);
                let hidden = !(settings.overlay.enabled && !visible.is_empty());
                (result, next, hidden)
            };
            if let Err(err) = result {
                eprintln!("[huixiang-win] 应用说话浮窗失败: {err}");
            }
            if hidden {
                schedule_overlay_release(app.clone(), generation);
            }
            match next {
                Some(next_deadline) => target = next_deadline,
                None => return,
            }
        }
    });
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

    fn default_overlay() -> OverlaySettings {
        OverlaySettings::default()
    }

    #[test]
    fn sanitize_trims_names_and_drops_empty() {
        let users = sanitize_speaking_users(
            vec![
                user("  小明  ", ""),
                user("   ", ""),
                user("\t\n", "https://ts.xinmouren.cn/a.png"),
                user("", ""),
            ],
            5,
        );
        assert_eq!(users, vec![user("小明", "")]);
    }

    #[test]
    fn sanitize_truncates_long_names() {
        let long = "名".repeat(80);
        let users = sanitize_speaking_users(vec![user(&long, "")], 5);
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
    fn sanitize_dedupes_and_caps_at_limit() {
        let mut input = Vec::new();
        for i in 0..8 {
            input.push(user(&format!("用户{i}"), &format!("https://example.com/{i}.png")));
        }
        // 重复项（昵称 + 头像都相同）只保留一次。
        input.insert(2, user("用户1", "https://example.com/1.png"));
        let users = sanitize_speaking_users(input.clone(), 5);
        assert_eq!(users.len(), 5);
        let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, vec!["用户0", "用户1", "用户2", "用户3", "用户4"]);
        // 上限跟随设置：10 人时全部保留。
        assert_eq!(sanitize_speaking_users(input.clone(), 10).len(), 8);
        // 边界夹紧。
        assert_eq!(sanitize_speaking_users(input.clone(), 0).len(), 1);
        assert_eq!(sanitize_speaking_users(input.clone(), 99).len(), 8);
        // 同名不同头像不算重复。
        let users = sanitize_speaking_users(
            vec![
                user("同名", "https://example.com/a.png"),
                user("同名", "https://example.com/b.png"),
            ],
            5,
        );
        assert_eq!(users.len(), 2);
    }

    #[test]
    fn sanitize_empty_list_stays_empty() {
        assert!(sanitize_speaking_users(vec![], 5).is_empty());
    }

    #[test]
    fn position_is_edge_pinned_and_vertically_centered() {
        // 左侧：1920x1080，100% 缩放，浮窗 208x380 → x=10, y=(1080-380)/2=350
        assert_eq!(
            overlay_position_in_monitor(
                (0, 0),
                (1920, 1080),
                (208, 380),
                1.0,
                OverlayPosition::Left
            ),
            (10, 350)
        );
        // 右侧：x = 1920 - 208 - 10 = 1702
        assert_eq!(
            overlay_position_in_monitor(
                (0, 0),
                (1920, 1080),
                (208, 380),
                1.0,
                OverlayPosition::Right
            ),
            (1702, 350)
        );
        // 副屏（主屏右侧）：显示器起点 x=1920，缩放 1.5 → 边距 15，浮窗 312x570
        assert_eq!(
            overlay_position_in_monitor(
                (1920, 0),
                (2880, 1620),
                (312, 570),
                1.5,
                OverlayPosition::Left
            ),
            (1935, 525)
        );
        // 右侧副屏：1920 + 2880 - 312 - 15 = 4473
        assert_eq!(
            overlay_position_in_monitor(
                (1920, 0),
                (2880, 1620),
                (312, 570),
                1.5,
                OverlayPosition::Right
            ),
            (4473, 525)
        );
        // 起点为负坐标的显示器（主屏左侧）也要正确居中。
        assert_eq!(
            overlay_position_in_monitor(
                (-1920, 120),
                (1920, 1080),
                (208, 380),
                1.0,
                OverlayPosition::Left
            ),
            (-1910, 470)
        );
        assert_eq!(
            overlay_position_in_monitor(
                (-1920, 120),
                (1920, 1080),
                (208, 380),
                1.0,
                OverlayPosition::Right
            ),
            (-218, 470)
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
        assert!(script.contains("__huixiangBridgeMaxUsers"));
        assert!(script.contains("__huixiangSetMaxUsers"));
        assert!(script.contains("pagehide"));
    }

    #[test]
    fn overlay_script_applies_config_safely() {
        let script = OVERLAY_INIT_SCRIPT;
        assert!(script.contains("__huixiangOverlaySet"));
        assert!(script.contains("__huixiangOverlayApply"));
        assert!(script.contains("so-avatar"));
        assert!(script.contains("so-speaking-glow"));
        assert!(script.contains("so-right"));
        assert!(script.contains("--so-avatar-size"));
        assert!(script.contains("textContent"));
        // 不把昵称当 HTML 写入。
        assert!(!script.contains("innerHTML"));
        // 槽位化渲染：节点按槽位 keyed，只在新增/换人时重建，避免整排重闪。
        assert!(script.contains("so-slot"));
        assert!(script.contains("so-item-enter"));
        assert!(script.contains("itemBySlot"));
    }

    #[test]
    fn overlay_items_serialize_with_stable_slot() {
        let item = OverlaySlot {
            slot: 1,
            name: "小明".to_string(),
            avatar: "https://example.com/a.png".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&item).unwrap(),
            json(r#"{"slot":1,"name":"小明","avatar":"https://example.com/a.png"}"#)
        );
    }

    #[test]
    fn render_script_replays_init_and_applies_config_and_users() {
        let users = r#"[{"name":"a","avatar":""}]"#;
        let config = serde_json::to_string(&overlay_metrics(&default_overlay()).script_config())
            .unwrap();
        let script = overlay_render_script(&config, users);
        assert!(script.starts_with(OVERLAY_INIT_SCRIPT));
        assert!(script
            .contains("window.__huixiangOverlayApply && window.__huixiangOverlayApply("));
        assert!(script.contains(&config));
        assert!(script.contains(users));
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
    fn overlay_metrics_default_is_medium_left_208x380() {
        let settings = default_overlay();
        let metrics = overlay_metrics(&settings);
        assert_eq!(metrics.width, 208.0);
        assert_eq!(metrics.height, 380.0);
        assert_eq!(metrics.avatar_size, 29.0);
        assert_eq!(metrics.item_height, 29.0);
        assert_eq!(metrics.gap, 4.0);
        assert_eq!(metrics.font_size, 12.0);
        assert_eq!(metrics.name_max, 132.0);
        assert_eq!(metrics.max_users, 5);
        assert!(!metrics.right_aligned);
        assert_eq!((metrics.pad_left, metrics.pad_right), (20.0, 4.0));
        let config = metrics.script_config();
        assert_eq!(config.position, "left");
        assert_eq!(config.max_users, 5);
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["maxUsers"], 5);
        assert_eq!(value["avatarSize"], 29.0);
        assert_eq!(value["itemHeight"], 29.0);
        assert_eq!(value["fontSize"], 12.0);
        assert_eq!(value["nameMax"], 132.0);
        assert_eq!(value["padLeft"], 20.0);
        assert_eq!(value["padRight"], 4.0);
        assert_eq!(value["position"], "left");
    }

    #[test]
    fn overlay_metrics_scales_with_size_position_and_users() {
        let mut settings = OverlaySettings {
            enabled: true,
            max_users: 10,
            position: OverlayPosition::Right,
            size: OverlaySize::Small,
        };
        let small = overlay_metrics(&settings);
        assert_eq!(small.width, 168.0);
        assert_eq!(small.avatar_size, 22.0);
        assert_eq!(small.font_size, 10.0);
        assert_eq!(small.name_max, 98.0);
        assert_eq!(small.max_users, 10);
        assert!(small.right_aligned);
        assert_eq!((small.pad_left, small.pad_right), (4.0, 20.0));
        assert_eq!(small.script_config().position, "right");
        // 高度足够容纳 10 人且不被裁剪
        assert!(small.height >= 16.0 + 10.0 * 22.0 + 9.0 * 3.0);
        assert_eq!(small.physical_size(1.5), (252, (small.height * 1.5).round() as u32));

        settings.size = OverlaySize::Large;
        settings.max_users = 1;
        let large = overlay_metrics(&settings);
        assert_eq!(large.width, 256.0);
        assert_eq!(large.avatar_size, 38.0);
        assert_eq!(large.font_size, 15.0);
        assert_eq!(large.name_max, 166.0);
        assert_eq!(large.max_users, 1);
        assert!(large.height >= 16.0 + 38.0);

        settings.max_users = 0;
        assert_eq!(overlay_metrics(&settings).max_users, 1);
        settings.max_users = 99;
        assert_eq!(overlay_metrics(&settings).max_users, 10);
    }

    #[test]
    fn overlay_height_fits_max_users_for_every_size() {
        for size in [
            OverlaySize::Small,
            OverlaySize::Medium,
            OverlaySize::Large,
        ] {
            for max_users in 1..=10u32 {
                let metrics = overlay_metrics(&OverlaySettings {
                    enabled: true,
                    max_users,
                    position: OverlayPosition::Left,
                    size,
                });
                let needed = OVERLAY_VERTICAL_PADDING * 2.0
                    + metrics.item_height * max_users as f64
                    + metrics.gap * (max_users as f64 - 1.0);
                assert!(
                    metrics.height >= needed,
                    "{size:?}/{max_users} 高度 {} 小于所需 {needed}",
                    metrics.height
                );
            }
        }
    }
}

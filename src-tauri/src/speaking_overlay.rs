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
use std::sync::{Arc, Condvar, Mutex};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowPhase {
    Absent,
    Creating,
    Present,
    Destroying,
}

/// 浮窗状态：槽位状态机、计时器代号及窗口生命周期都只在这里变更。
///
/// 此锁内不得调用任何窗口接口，也不得等待主线程；窗口操作由 `reconcile` 在锁外执行。
#[derive(Debug, Clone, PartialEq)]
enum WindowPlan {
    Wait,
    Create,
    Show {
        visible: Vec<OverlaySlot>,
        settings: OverlaySettings,
    },
    Hide,
    Destroy {
        generation: u64,
    },
}

struct SpeakingOverlayInner {
    slots: SpeakingSlots,
    generation: u64,
    phase: WindowPhase,
    release_due: bool,
}

impl Default for SpeakingOverlayInner {
    fn default() -> Self {
        Self {
            slots: SpeakingSlots::default(),
            generation: 0,
            phase: WindowPhase::Absent,
            release_due: false,
        }
    }
}

#[derive(Default)]
struct SchedulerDeadlines {
    linger: Option<(Instant, u64)>,
    release: Option<(Instant, u64)>,
    shutdown: bool,
}

#[derive(Default)]
struct SchedulerShared {
    deadlines: Mutex<SchedulerDeadlines>,
    wake: Condvar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayWake {
    Linger(u64),
    Release(u64),
}

#[derive(Default)]
pub(crate) struct SpeakingOverlayState {
    inner: Mutex<SpeakingOverlayInner>,
    schedule: Arc<SchedulerShared>,
}

impl SpeakingOverlayState {
    fn lock_inner(&self) -> std::sync::MutexGuard<'_, SpeakingOverlayInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 在持有 `inner` 时发布调度截止时刻。锁顺序固定为 `inner` → `deadlines`。
    fn publish_deadlines(
        &self,
        generation: u64,
        linger: Option<Instant>,
        release: Option<Instant>,
    ) {
        let mut deadlines = self
            .schedule
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        deadlines.linger = linger.map(|at| (at, generation));
        deadlines.release = release.map(|at| (at, generation));
        self.schedule.wake.notify_one();
    }

    /// 推进发言状态并发布下一次残留到期时间；隐藏时另起空闲回收时限。
    fn update_users_at(
        &self,
        active: &[SpeakingUser],
        max_users: u32,
        now: Instant,
        overlay: &OverlaySettings,
        release_delay: Duration,
    ) {
        let mut inner = self.lock_inner();
        let max_users = max_users as usize;
        inner.slots.set_capacity(max_users);
        inner.slots.update(active, now);
        inner.generation = inner.generation.wrapping_add(1);
        let generation = inner.generation;
        let visible = inner.slots.visible(now);
        let next = inner.slots.next_expiry(now);
        let hidden = !(overlay.enabled && !visible.is_empty());
        inner.release_due = false;
        let (linger, release) = if hidden {
            (None, Some(now + release_delay))
        } else {
            (next, None)
        };
        self.publish_deadlines(generation, linger, release);
    }

    /// 设置刷新沿用现有头像状态，但旧代号的计时器和回收任务全部失效。
    fn refresh_at(
        &self,
        max_users: u32,
        now: Instant,
        overlay: &OverlaySettings,
        release_delay: Duration,
    ) {
        let mut inner = self.lock_inner();
        let max_users = max_users as usize;
        inner.slots.set_capacity(max_users);
        inner.generation = inner.generation.wrapping_add(1);
        let generation = inner.generation;
        let visible = inner.slots.visible(now);
        let next = inner.slots.next_expiry(now);
        let hidden = !(overlay.enabled && !visible.is_empty());
        inner.release_due = false;
        let (linger, release) = if hidden {
            (None, Some(now + release_delay))
        } else {
            (next, None)
        };
        self.publish_deadlines(generation, linger, release);
    }

    /// 残留到期。若仍有可见成员，发布下一个到期时间；全部消失时才启动空闲回收。
    fn expire_linger_at(
        &self,
        generation: u64,
        overlay: &OverlaySettings,
        now: Instant,
        release_delay: Duration,
    ) -> bool {
        let inner = self.lock_inner();
        if inner.generation != generation {
            return false;
        }
        let visible = inner.slots.visible(now);
        let next = inner.slots.next_expiry(now);
        let hidden = !(overlay.enabled && !visible.is_empty());
        let (linger, release) = if hidden {
            (None, Some(now + release_delay))
        } else {
            (next, None)
        };
        self.publish_deadlines(generation, linger, release);
        true
    }

    fn mark_release_due(&self, generation: u64) -> bool {
        let mut inner = self.lock_inner();
        if inner.generation != generation {
            return false;
        }
        inner.release_due = true;
        true
    }

    /// 生成主线程下一步计划。可能发生的阶段变更在这里登记，实际窗口调用由调用者在锁外执行。
    fn next_plan(&self, overlay: &OverlaySettings, now: Instant) -> WindowPlan {
        let mut inner = self.lock_inner();
        let visible = inner.slots.visible(now);
        let desired = overlay.enabled && !visible.is_empty();
        match (desired, inner.phase) {
            (true, WindowPhase::Absent) => {
                inner.phase = WindowPhase::Creating;
                WindowPlan::Create
            }
            (true, WindowPhase::Present) => {
                let settings = overlay.clone();
                drop(inner);
                WindowPlan::Show { visible, settings }
            }
            (true, WindowPhase::Creating | WindowPhase::Destroying) => WindowPlan::Wait,
            (false, WindowPhase::Present) if inner.release_due => {
                let generation = inner.generation;
                WindowPlan::Destroy { generation }
            }
            (false, WindowPhase::Present) => WindowPlan::Hide,
            (false, WindowPhase::Absent | WindowPhase::Creating | WindowPhase::Destroying) => {
                WindowPlan::Wait
            }
        }
    }

    /// 真正发出销毁请求前复核状态，并先登记为 `Destroying`，防止新发言复用即将销毁的窗口。
    fn claim_destroy(
        &self,
        generation: u64,
        overlay: &OverlaySettings,
        now: Instant,
    ) -> bool {
        let mut inner = self.lock_inner();
        let visible = inner.slots.visible(now);
        let still_hidden = !(overlay.enabled && !visible.is_empty());
        if inner.generation != generation
            || inner.phase != WindowPhase::Present
            || !inner.release_due
            || !still_hidden
        {
            return false;
        }
        inner.phase = WindowPhase::Destroying;
        true
    }

    fn finish_creation(&self, succeeded: bool) -> bool {
        let mut inner = self.lock_inner();
        if inner.phase != WindowPhase::Creating {
            return false;
        }
        inner.phase = if succeeded {
            WindowPhase::Present
        } else {
            WindowPhase::Absent
        };
        true
    }

    fn restore_after_destroy_error(&self) {
        let mut inner = self.lock_inner();
        if inner.phase == WindowPhase::Destroying {
            inner.phase = WindowPhase::Present;
        }
    }

    /// 运行时窗口已不存在（收到销毁事件，或接口报告窗口缺失）。
    fn window_missing(&self) -> bool {
        let mut inner = self.lock_inner();
        if inner.phase == WindowPhase::Absent {
            return false;
        }
        inner.phase = WindowPhase::Absent;
        true
    }

    fn stop_scheduler(&self) {
        let mut deadlines = self
            .schedule
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        deadlines.shutdown = true;
        self.schedule.wake.notify_all();
    }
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
/// 隐藏一段时间后由主线程回收窗口，释放 WebView2 内存。
pub(crate) fn create_overlay_window(
    app: &AppHandle,
    data_dir: Option<&Path>,
    browser_args: Option<&str>,
) -> tauri::Result<WebviewWindow> {
    let about_blank: Url = "about:blank".parse().expect("about:blank is a valid URL");
    // 初始尺寸取中等档位基准值；真正的大小会在显示浮窗时按设置调整。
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

#[cfg(test)]
static WINDOW_BOUNDARY_CHECKS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 测试中在每个真实窗口调用入口确认状态锁已释放，防止以后又把窗口调用放回锁内。
#[cfg(test)]
fn check_window_boundary(app: &AppHandle) {
    use std::sync::atomic::Ordering;
    let state = app.state::<SpeakingOverlayState>();
    assert!(
        state.inner.try_lock().is_ok(),
        "窗口操作开始时浮窗状态锁仍被占用"
    );
    WINDOW_BOUNDARY_CHECKS.fetch_add(1, Ordering::SeqCst);
}

#[cfg(not(test))]
fn check_window_boundary(_app: &AppHandle) {}

/// 窗口后端。状态机只产出计划，由该接口在主线程执行实际的窗口调用。
trait OverlayHost {
    fn start_creation(&self) -> Result<(), String>;
    fn contains(&self) -> bool;
    fn apply(&self, visible: &[OverlaySlot], settings: &OverlaySettings) -> Result<(), String>;
    fn hide(&self) -> Result<(), String>;
    fn is_visible(&self) -> Result<bool, String>;
    fn destroy(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReconcileTrigger {
    StateChanged,
    CreationFinished,
    WindowDestroyed,
    Wake(OverlayWake),
}

struct TauriOverlayHost<'a> {
    app: &'a AppHandle,
}

impl OverlayHost for TauriOverlayHost<'_> {
    fn start_creation(&self) -> Result<(), String> {
        let app = self.app.clone();
        std::thread::Builder::new()
            .name("huixiang-overlay-create".into())
            .spawn(move || {
                let data_dir = crate::webview_data_dir();
                let browser_args = crate::debug_browser_args();
                let started = Instant::now();
                let result = create_overlay_window(&app, data_dir.as_deref(), browser_args.as_deref());
                let elapsed = started.elapsed();
                let callback_app = app.clone();
                let fallback_app = app.clone();
                if let Err(err) = app.run_on_main_thread(move || {
                    finish_overlay_creation(&callback_app, result, elapsed);
                }) {
                    eprintln!("[huixiang-win] 调度浮窗创建结果失败: {err}");
                    fallback_app
                        .state::<SpeakingOverlayState>()
                        .finish_creation(false);
                }
            })
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    fn contains(&self) -> bool {
        self.app.get_webview_window(OVERLAY_LABEL).is_some()
    }

    fn apply(&self, visible: &[OverlaySlot], settings: &OverlaySettings) -> Result<(), String> {
        check_window_boundary(self.app);
        let overlay = self
            .app
            .get_webview_window(OVERLAY_LABEL)
            .ok_or_else(|| "浮窗窗口不存在".to_string())?;
        show_overlay_window(&overlay, self.app, visible, settings)
    }

    fn hide(&self) -> Result<(), String> {
        check_window_boundary(self.app);
        if let Some(overlay) = self.app.get_webview_window(OVERLAY_LABEL) {
            overlay.hide().map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    fn is_visible(&self) -> Result<bool, String> {
        check_window_boundary(self.app);
        let overlay = self
            .app
            .get_webview_window(OVERLAY_LABEL)
            .ok_or_else(|| "浮窗窗口不存在".to_string())?;
        overlay.is_visible().map_err(|err| err.to_string())
    }

    fn destroy(&self) -> Result<(), String> {
        check_window_boundary(self.app);
        let overlay = self
            .app
            .get_webview_window(OVERLAY_LABEL)
            .ok_or_else(|| "浮窗窗口不存在".to_string())?;
        overlay.destroy().map_err(|err| err.to_string())
    }
}

/// 执行纯状态机生成的计划。只能在主线程调用，任何窗口调用前都已释放状态锁。
fn reconcile_overlay<H: OverlayHost>(
    host: &H,
    state: &SpeakingOverlayState,
    overlay: &OverlaySettings,
    trigger: ReconcileTrigger,
    release_delay: Duration,
) {
    match trigger {
        ReconcileTrigger::Wake(OverlayWake::Linger(generation)) => {
            if !state.expire_linger_at(generation, overlay, Instant::now(), release_delay) {
                return;
            }
        }
        ReconcileTrigger::Wake(OverlayWake::Release(generation)) => {
            if !state.mark_release_due(generation) {
                return;
            }
        }
        ReconcileTrigger::StateChanged
        | ReconcileTrigger::CreationFinished
        | ReconcileTrigger::WindowDestroyed => {}
    }

    loop {
        match state.next_plan(overlay, Instant::now()) {
            WindowPlan::Wait => return,
            WindowPlan::Create => {
                if let Err(err) = host.start_creation() {
                    eprintln!("[huixiang-win] 启动浮窗创建失败: {err}");
                    state.finish_creation(false);
                }
                return;
            }
            WindowPlan::Show { visible, settings } => {
                if let Err(err) = host.apply(&visible, &settings) {
                    eprintln!("[huixiang-win] 应用说话浮窗失败: {err}");
                    if !host.contains() && state.window_missing() {
                        continue;
                    }
                }
                return;
            }
            WindowPlan::Hide => {
                if let Err(err) = host.hide() {
                    eprintln!("[huixiang-win] 隐藏说话头像浮窗失败: {err}");
                }
                return;
            }
            WindowPlan::Destroy { generation } => {
                match host.is_visible() {
                    Ok(true) => {
                        eprintln!("[huixiang-win] 说话头像浮窗仍可见，暂不回收");
                        return;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        eprintln!("[huixiang-win] 查询说话头像浮窗可见性失败，保留窗口: {err}");
                        if !host.contains() && state.window_missing() {
                            continue;
                        }
                        return;
                    }
                }
                if !state.claim_destroy(generation, overlay, Instant::now()) {
                    continue;
                }
                match host.destroy() {
                    Ok(()) => {
                        eprintln!(
                            "[huixiang-win] 说话头像浮窗空闲 {}ms，已请求销毁窗口释放内存",
                            release_delay.as_millis()
                        );
                        return;
                    }
                    Err(err) => {
                        eprintln!("[huixiang-win] 销毁空闲说话头像浮窗失败: {err}");
                        if !host.contains() {
                            if state.window_missing() {
                                continue;
                            }
                        } else {
                            state.restore_after_destroy_error();
                        }
                        return;
                    }
                }
            }
        }
    }
}

fn reconcile_app(app: &AppHandle, trigger: ReconcileTrigger) {
    let settings = app.state::<crate::AppState>().settings_snapshot();
    let state = app.state::<SpeakingOverlayState>();
    let host = TauriOverlayHost { app };
    reconcile_overlay(
        &host,
        &state,
        &settings.overlay,
        trigger,
        overlay_idle_release_delay(),
    );
}

fn schedule_reconcile(app: &AppHandle, trigger: ReconcileTrigger) {
    let callback_app = app.clone();
    if let Err(err) = app.run_on_main_thread(move || reconcile_app(&callback_app, trigger)) {
        eprintln!("[huixiang-win] 调度浮窗主线程刷新失败: {err}");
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

/// 创建仍由独立后台线程发起，不能放进同步 IPC 回调直接等待 WebView2。
/// 成功或失败都回到主线程登记，再按最新状态决定显示、隐藏或回收。
fn finish_overlay_creation(
    app: &AppHandle,
    result: tauri::Result<WebviewWindow>,
    elapsed: Duration,
) {
    let state = app.state::<SpeakingOverlayState>();
    match result {
        Ok(_) => {
            if state.finish_creation(true) {
                eprintln!(
                    "[huixiang-win] 按需创建说话头像浮窗耗时 {}ms",
                    elapsed.as_millis()
                );
                reconcile_app(app, ReconcileTrigger::CreationFinished);
            }
        }
        Err(err) => {
            if state.finish_creation(false) {
                eprintln!("[huixiang-win] 按需创建说话头像浮窗失败: {err}");
            }
        }
    }
}

pub(crate) fn start_scheduler(app: &AppHandle) {
    let shared = Arc::clone(&app.state::<SpeakingOverlayState>().schedule);
    let scheduler_app = app.clone();
    let result = spawn_scheduler_thread(shared, move |wake| {
        schedule_reconcile(&scheduler_app, ReconcileTrigger::Wake(wake));
    });
    if let Err(err) = result {
        eprintln!("[huixiang-win] 启动浮窗调度线程失败: {err}");
    }
}

pub(crate) fn stop_scheduler(app: &AppHandle) {
    app.state::<SpeakingOverlayState>().stop_scheduler();
}

fn spawn_scheduler_thread<F>(
    shared: Arc<SchedulerShared>,
    mut notify: F,
) -> std::io::Result<std::thread::JoinHandle<()>>
where
    F: FnMut(OverlayWake) + Send + 'static,
{
    std::thread::Builder::new()
        .name("huixiang-overlay-scheduler".into())
        .spawn(move || loop {
            let wake = {
                let mut deadlines = shared
                    .deadlines
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                loop {
                    if deadlines.shutdown {
                        return;
                    }
                    let now = Instant::now();
                    if let Some((at, generation)) = deadlines.linger {
                        if at <= now {
                            deadlines.linger = None;
                            break OverlayWake::Linger(generation);
                        }
                    }
                    if let Some((at, generation)) = deadlines.release {
                        if at <= now {
                            deadlines.release = None;
                            break OverlayWake::Release(generation);
                        }
                    }
                    let next = [
                        deadlines.linger.map(|(at, _)| at),
                        deadlines.release.map(|(at, _)| at),
                    ]
                    .into_iter()
                    .flatten()
                    .min();
                    match next {
                        Some(at) => {
                            let wait = at.saturating_duration_since(now);
                            if wait.is_zero() {
                                continue;
                            }
                            deadlines = shared
                                .wake
                                .wait_timeout(deadlines, wait)
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .0;
                        }
                        None => {
                            deadlines = shared
                                .wake
                                .wait(deadlines)
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                        }
                    }
                }
            };
            notify(wake);
        })
}

pub(crate) fn handle_window_destroyed(app: &AppHandle) {
    let state = app.state::<SpeakingOverlayState>();
    if state.window_missing() {
        schedule_reconcile(app, ReconcileTrigger::WindowDestroyed);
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

/// 读取当前设置并重新应用浮窗（设置变更后调用，让开关/人数/位置/尺寸即时生效）。
pub(crate) fn refresh_overlay(app: &AppHandle) {
    let app_state = app.state::<crate::AppState>();
    let settings = app_state.settings_snapshot();
    let state = app.state::<SpeakingOverlayState>();
    state.refresh_at(
        settings.overlay.max_users,
        Instant::now(),
        &settings.overlay,
        overlay_idle_release_delay(),
    );
    schedule_reconcile(app, ReconcileTrigger::StateChanged);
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
/// 槽位状态机处理 0.5s 残留、固定槽位与满员策略，只更新内存状态并刷新调度期限；
/// 窗口操作统一由主线程在状态锁外执行，因此高层的 IPC 返回值不包含窗口操作的异步错误。
#[tauri::command]
pub(crate) fn set_speaking_users(
    app: AppHandle,
    state: tauri::State<'_, SpeakingOverlayState>,
    users: Vec<SpeakingUser>,
) -> Result<(), String> {
    let settings = app.state::<crate::AppState>().settings_snapshot();
    let active = sanitize_speaking_users(users, settings.overlay.max_users as usize);
    state.update_users_at(
        &active,
        settings.overlay.max_users,
        Instant::now(),
        &settings.overlay,
        overlay_idle_release_delay(),
    );
    schedule_reconcile(&app, ReconcileTrigger::StateChanged);
    Ok(())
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

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    #[derive(Default)]
    struct FakeShared {
        calls: Mutex<Vec<String>>,
        present: AtomicBool,
        visible: AtomicBool,
        fail_apply: AtomicBool,
        fail_visibility: AtomicBool,
        fail_destroy: AtomicBool,
    }

    impl FakeShared {
        fn record(&self, call: impl Into<String>) {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(call.into());
        }

        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    struct ApplyGate {
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    struct FakeHost {
        shared: Arc<FakeShared>,
        gate: Option<ApplyGate>,
    }

    impl FakeHost {
        fn new(present: bool) -> (Self, Arc<FakeShared>) {
            let shared = Arc::new(FakeShared::default());
            shared.present.store(present, Ordering::SeqCst);
            (
                Self {
                    shared: Arc::clone(&shared),
                    gate: None,
                },
                shared,
            )
        }

        fn without_gate(shared: &Arc<FakeShared>) -> Self {
            Self {
                shared: Arc::clone(shared),
                gate: None,
            }
        }

        fn finish_creation(&self, state: &SpeakingOverlayState, succeeded: bool) {
            assert!(state.finish_creation(succeeded));
            if succeeded {
                self.shared.present.store(true, Ordering::SeqCst);
            }
        }
    }

    impl OverlayHost for FakeHost {
        fn start_creation(&self) -> Result<(), String> {
            self.shared.record("create");
            Ok(())
        }

        fn contains(&self) -> bool {
            self.shared.present.load(Ordering::SeqCst)
        }

        fn apply(
            &self,
            visible: &[OverlaySlot],
            _settings: &OverlaySettings,
        ) -> Result<(), String> {
            let names = visible
                .iter()
                .map(|slot| slot.name.as_str())
                .collect::<Vec<_>>()
                .join(",");
            self.shared.record(format!("apply:{names}"));
            if let Some(gate) = &self.gate {
                let _ = gate.entered.try_send(());
                gate.release
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(|err| format!("模拟窗口调用等待失败: {err}"))?;
            }
            if self.shared.fail_apply.swap(false, Ordering::SeqCst) {
                return Err("模拟显示失败".into());
            }
            self.shared.present.store(true, Ordering::SeqCst);
            self.shared.visible.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn hide(&self) -> Result<(), String> {
            self.shared.record("hide");
            self.shared.visible.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn is_visible(&self) -> Result<bool, String> {
            self.shared.record("query");
            if self.shared.fail_visibility.swap(false, Ordering::SeqCst) {
                return Err("模拟可见性查询失败".into());
            }
            Ok(self.shared.visible.load(Ordering::SeqCst))
        }

        fn destroy(&self) -> Result<(), String> {
            self.shared.record("destroy");
            if self.shared.fail_destroy.swap(false, Ordering::SeqCst) {
                return Err("模拟销毁失败".into());
            }
            self.shared.visible.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    fn deadline_snapshot(state: &SpeakingOverlayState) -> (Option<(Instant, u64)>, Option<(Instant, u64)>) {
        let deadlines = state
            .schedule
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (deadlines.linger, deadlines.release)
    }

    #[test]
    fn state_updates_do_not_wait_for_a_blocked_window_call() {
        let state = Arc::new(SpeakingOverlayState::default());
        let overlay = default_overlay();
        let started = Instant::now();
        state.update_users_at(
            &[user("Alice", "")],
            5,
            started,
            &overlay,
            Duration::from_millis(30),
        );
        assert_eq!(
            state.next_plan(&overlay, started),
            WindowPlan::Create
        );
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::channel();
        let shared = Arc::new(FakeShared::default());
        shared.present.store(true, Ordering::SeqCst);
        let host = FakeHost {
            shared: Arc::clone(&shared),
            gate: Some(ApplyGate {
                entered: entered_tx,
                release: Mutex::new(release_rx),
            }),
        };
        assert!(state.finish_creation(true));
        let event_state = Arc::clone(&state);
        let event_overlay = overlay.clone();
        let event_thread = std::thread::spawn(move || {
            reconcile_overlay(
                &host,
                &event_state,
                &event_overlay,
                ReconcileTrigger::StateChanged,
                Duration::from_millis(30),
            );
        });
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("主线程应进入模拟窗口调用");
        assert_eq!(shared.calls(), vec!["apply:Alice"]);

        let update_started = Instant::now();
        state.update_users_at(
            &[user("Bob", "")],
            5,
            Instant::now(),
            &overlay,
            Duration::from_millis(30),
        );
        assert!(
            update_started.elapsed() < Duration::from_millis(200),
            "窗口调用等待返回时，新发言状态更新不应被阻塞"
        );
        assert!(
            state.inner.try_lock().is_ok(),
            "窗口调用等待返回时，浮窗状态锁应可取得"
        );
        release_tx.send(()).expect("放行模拟窗口调用");
        event_thread.join().expect("事件线程应正常结束");

        let next_host = FakeHost::without_gate(&shared);
        reconcile_overlay(
            &next_host,
            &state,
            &overlay,
            ReconcileTrigger::StateChanged,
            Duration::from_millis(30),
        );
        let last = shared.calls().last().cloned().unwrap_or_default();
        assert!(
            last.starts_with("apply:") && last.ends_with("Bob"),
            "窗口调用返回后应显示最新成员: {last}"
        );
    }

    #[test]
    fn lingering_deadlines_preserve_remaining_members_until_their_own_expiry() {
        let state = SpeakingOverlayState::default();
        let overlay = default_overlay();
        let delay = Duration::from_millis(30);
        let start = Instant::now();
        state.update_users_at(&[user("Alice", ""), user("Bob", "")], 5, start, &overlay, delay);
        assert_eq!(deadline_snapshot(&state), (None, None));
        assert_eq!(state.next_plan(&overlay, start), WindowPlan::Create);
        assert!(state.finish_creation(true));

        let alice_stop = start + Duration::from_millis(100);
        state.update_users_at(&[user("Bob", "")], 5, alice_stop, &overlay, delay);
        let gen2 = state.lock_inner().generation;
        let (linger, release) = deadline_snapshot(&state);
        assert_eq!(linger, Some((alice_stop + Duration::from_millis(500), gen2)));
        assert_eq!(release, None);

        let bob_stop = start + Duration::from_millis(200);
        state.update_users_at(&[], 5, bob_stop, &overlay, delay);
        let gen3 = state.lock_inner().generation;
        assert_eq!(gen3, gen2 + 1);
        assert_eq!(
            deadline_snapshot(&state).0,
            Some((alice_stop + Duration::from_millis(500), gen3))
        );
        assert!(!state.expire_linger_at(gen2, &overlay, alice_stop + Duration::from_millis(500), delay));
        assert!(!state.mark_release_due(gen2));

        let alice_expiry = alice_stop + Duration::from_millis(500);
        assert!(state.expire_linger_at(gen3, &overlay, alice_expiry, delay));
        assert_eq!(
            deadline_snapshot(&state),
            (Some((bob_stop + Duration::from_millis(500), gen3)), None)
        );
        assert_eq!(
            state.next_plan(&overlay, alice_expiry),
            WindowPlan::Show {
                visible: vec![OverlaySlot {
                    slot: 1,
                    name: "Bob".into(),
                    avatar: String::new(),
                }],
                settings: overlay.clone(),
            }
        );

        let bob_expiry = bob_stop + Duration::from_millis(500);
        assert!(state.expire_linger_at(gen3, &overlay, bob_expiry, delay));
        assert_eq!(
            deadline_snapshot(&state),
            (None, Some((bob_expiry + delay, gen3)))
        );
        assert_eq!(state.next_plan(&overlay, bob_expiry), WindowPlan::Hide);
    }

    #[test]
    fn destroy_request_pending_does_not_lose_new_speech_or_recreate_twice() {
        let state = SpeakingOverlayState::default();
        let enabled = default_overlay();
        let mut disabled = enabled.clone();
        disabled.enabled = false;
        let delay = Duration::from_millis(20);
        let (host, shared) = FakeHost::new(true);
        let start = Instant::now();
        state.update_users_at(&[user("Alice", "")], 5, start, &enabled, delay);
        assert_eq!(
            state.next_plan(&enabled, start),
            WindowPlan::Create
        );
        assert!(state.finish_creation(true));
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls().last().map(String::as_str), Some("apply:Alice"));

        let hidden_at = start + Duration::from_millis(10);
        state.refresh_at(5, hidden_at, &disabled, delay);
        let old_generation = state.lock_inner().generation;
        assert_eq!(
            deadline_snapshot(&state).1,
            Some((hidden_at + delay, old_generation))
        );
        reconcile_overlay(&host, &state, &disabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls().last().map(String::as_str), Some("hide"));
        assert!(!shared.visible.load(Ordering::SeqCst));

        reconcile_overlay(
            &host,
            &state,
            &disabled,
            ReconcileTrigger::Wake(OverlayWake::Release(old_generation)),
            delay,
        );
        assert_eq!(
            shared.calls().iter().rev().take(2).cloned().collect::<Vec<_>>(),
            vec!["destroy".to_string(), "query".to_string()]
        );
        assert_eq!(state.lock_inner().phase, WindowPhase::Destroying);

        state.update_users_at(
            &[user("Carol", "")],
            5,
            hidden_at + Duration::from_millis(1),
            &enabled,
            delay,
        );
        let calls_before_wait = shared.calls();
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls(), calls_before_wait, "销毁尚未完成时不得复用或重建窗口");
        assert_eq!(state.lock_inner().phase, WindowPhase::Destroying);

        assert!(!state.mark_release_due(old_generation));
        assert!(state.window_missing());
        shared.present.store(false, Ordering::SeqCst);
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::WindowDestroyed, delay);
        assert_eq!(shared.calls().last().map(String::as_str), Some("create"));
        assert_eq!(state.lock_inner().phase, WindowPhase::Creating);
        let calls_after_create = shared.calls();
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls(), calls_after_create, "创建未完成时不得重复创建");

        host.finish_creation(&state, true);
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::CreationFinished, delay);
        let last = shared.calls().last().cloned().unwrap_or_default();
        assert!(last.starts_with("apply:") && last.ends_with("Carol"), "最后一次显示应包含新发言人: {last}");
        assert!(shared.visible.load(Ordering::SeqCst));

        let calls_before_stale = shared.calls();
        reconcile_overlay(
            &host,
            &state,
            &enabled,
            ReconcileTrigger::Wake(OverlayWake::Release(old_generation)),
            delay,
        );
        assert_eq!(shared.calls(), calls_before_stale, "旧回收任务不得销毁新窗口");
        assert!(shared.visible.load(Ordering::SeqCst));
        assert_eq!(state.lock_inner().phase, WindowPhase::Present);
    }

    #[test]
    fn release_due_during_creation_is_applied_after_window_exists() {
        let state = SpeakingOverlayState::default();
        let enabled = default_overlay();
        let mut disabled = enabled.clone();
        disabled.enabled = false;
        let delay = Duration::from_millis(15);
        let (host, shared) = FakeHost::new(false);
        let start = Instant::now();
        state.update_users_at(&[user("Alice", "")], 5, start, &enabled, delay);
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls(), vec!["create"]);
        reconcile_overlay(&host, &state, &enabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls(), vec!["create"], "正在创建时重复上报不得重复创建");

        state.refresh_at(5, start + Duration::from_millis(1), &disabled, delay);
        let generation = state.lock_inner().generation;
        reconcile_overlay(
            &host,
            &state,
            &disabled,
            ReconcileTrigger::Wake(OverlayWake::Release(generation)),
            delay,
        );
        assert_eq!(shared.calls(), vec!["create"]);
        assert_eq!(state.lock_inner().phase, WindowPhase::Creating);
        assert!(state.lock_inner().release_due);

        host.finish_creation(&state, true);
        reconcile_overlay(&host, &state, &disabled, ReconcileTrigger::CreationFinished, delay);
        assert_eq!(shared.calls(), vec!["create", "query", "destroy"]);
        assert_eq!(state.lock_inner().phase, WindowPhase::Destroying);
    }

    #[test]
    fn window_failures_do_not_advance_destroy_or_lose_the_next_update() {
        let state = SpeakingOverlayState::default();
        let overlay = default_overlay();
        let delay = Duration::from_millis(20);
        let (host, shared) = FakeHost::new(true);
        let start = Instant::now();
        state.update_users_at(&[user("Alice", "")], 5, start, &overlay, delay);
        assert_eq!(
            state.next_plan(&overlay, start),
            WindowPlan::Create
        );
        assert!(state.finish_creation(true));
        shared.visible.store(true, Ordering::SeqCst);
        shared.fail_apply.store(true, Ordering::SeqCst);
        reconcile_overlay(&host, &state, &overlay, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls(), vec!["apply:Alice"]);
        assert_eq!(state.lock_inner().phase, WindowPhase::Present);
        reconcile_overlay(&host, &state, &overlay, ReconcileTrigger::StateChanged, delay);
        assert_eq!(
            shared.calls(),
            vec!["apply:Alice", "apply:Alice"],
            "显示失败后的下一次有效更新应可重试"
        );
        assert!(shared.visible.load(Ordering::SeqCst));

        shared.visible.store(false, Ordering::SeqCst);
        let mut disabled = overlay.clone();
        disabled.enabled = false;
        state.refresh_at(5, start + Duration::from_millis(1), &disabled, delay);
        let active_generation = state.lock_inner().generation;
        assert!(state.mark_release_due(active_generation));
        shared.fail_visibility.store(true, Ordering::SeqCst);
        let before = shared.calls().len();
        reconcile_overlay(&host, &state, &disabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(shared.calls()[before..], ["query".to_string()]);
        assert_eq!(state.lock_inner().phase, WindowPhase::Present);
        assert!(
            shared.present.load(Ordering::SeqCst),
            "可见性查询失败时必须保留窗口"
        );

        // 销毁请求同步失败时恢复 Present；只有运行时确认销毁事件后才允许重建。
        shared.fail_destroy.store(true, Ordering::SeqCst);
        reconcile_overlay(&host, &state, &disabled, ReconcileTrigger::StateChanged, delay);
        assert_eq!(state.lock_inner().phase, WindowPhase::Present);
        assert!(shared.present.load(Ordering::SeqCst));
    }

    #[test]
    fn single_scheduler_replaces_old_deadlines_and_exits_cleanly() {
        let state = SpeakingOverlayState::default();
        let overlay = default_overlay();
        let shared = Arc::clone(&state.schedule);
        let (tx, rx) = mpsc::channel::<OverlayWake>();
        let worker = spawn_scheduler_thread(shared, move |wake| {
            let _ = tx.send(wake);
        })
        .expect("启动测试调度线程");

        state.update_users_at(&[], 5, Instant::now(), &overlay, Duration::from_millis(80));
        std::thread::sleep(Duration::from_millis(20));
        state.update_users_at(&[], 5, Instant::now(), &overlay, Duration::from_millis(80));
        let latest_generation = state.lock_inner().generation;
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(600)),
            Ok(OverlayWake::Release(latest_generation))
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(60)).is_err(),
            "重置后的旧回收任务不应再触发"
        );

        state.update_users_at(
            &[user("Alice", "")],
            5,
            Instant::now(),
            &overlay,
            Duration::from_millis(80),
        );
        state.update_users_at(&[], 5, Instant::now(), &overlay, Duration::from_millis(80));
        let linger_generation = state.lock_inner().generation;
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(900)),
            Ok(OverlayWake::Linger(linger_generation))
        );
        assert!(!state.mark_release_due(latest_generation));
        state.stop_scheduler();
        worker.join().expect("调度线程应响应停止并退出");
    }

    #[test]
    fn real_window_boundary_is_reached_after_state_lock_release() {
        let app = tauri::Builder::default()
            .any_thread()
            .manage(SpeakingOverlayState::default())
            .manage(crate::AppState {
                settings: Mutex::default(),
                settings_path: Default::default(),
                window_state_path: Default::default(),
                capturing: Default::default(),
                window_state: Mutex::default(),
                window_dirty: Default::default(),
                tray_hint_shown: Default::default(),
            })
            .build(tauri::generate_context!())
            .expect("构建无事件循环测试应用");
        let handle = app.handle();
        let before = WINDOW_BOUNDARY_CHECKS.load(Ordering::SeqCst);
        handle.state::<SpeakingOverlayState>().lock_inner().phase = WindowPhase::Present;
        refresh_overlay(handle);
        set_speaking_users(handle.clone(), handle.state(), vec![]).expect("接受空成员上报");
        reconcile_app(handle, ReconcileTrigger::StateChanged);
        reconcile_app(handle, ReconcileTrigger::StateChanged);
        let after = WINDOW_BOUNDARY_CHECKS.load(Ordering::SeqCst);
        assert!(
            after >= before + 2,
            "刷新和上报都应到达真实窗口边界且通过锁已释放的断言: before={before}, after={after}"
        );
    }
}

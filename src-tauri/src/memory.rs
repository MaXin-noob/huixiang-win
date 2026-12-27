//! 客户端内存优化：主窗口最小化或隐藏到托盘后，把 WebView2 的内存目标档位降到 `Low`，
//! 恢复前台时升回 `Normal`。
//!
//! 说明：
//! - 只调用 WebView2 的 `MemoryUsageTargetLevel`，**不调用** `TrySuspend`，因此不会挂起
//!   页面脚本、音频与 WebSocket，语音/直播过程中也不会断线；
//! - `Low` 只是提示 WebView2 尽量降低内存目标（缓存/渲染资源优先释放），不影响页面执行；
//! - 需要持续后台 30 秒才降档，避免短暂最小化/切换时频繁抖动；恢复前台立即升回 `Normal`。

use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewWindow};

use crate::MAIN_LABEL;

/// 后台（最小化/隐藏到托盘）持续多久后把主窗口 WebView2 降到 `Low` 档。
pub(crate) const MAIN_BACKGROUND_MEMORY_DELAY: Duration = Duration::from_secs(30);

/// 轮询主窗口后台状态的时间间隔。
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// WebView2 内存目标档位（对应 `COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemoryUsageLevel {
    Normal,
    Low,
}

impl MemoryUsageLevel {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            MemoryUsageLevel::Normal => "Normal",
            MemoryUsageLevel::Low => "Low",
        }
    }
}

/// 后台内存策略的纯逻辑状态机（便于单元测试，不依赖 Tauri 运行时）。
///
/// - 进入后台后开始计时；持续达到 `delay` 才返回 `Some(Low)`；
/// - 期间回到前台会重置计时；
/// - 处于 `Low` 时回到前台立即返回 `Some(Normal)`；
/// - 只在档位需要变化时返回 `Some`，避免重复调用 WebView2。
#[derive(Debug)]
pub(crate) struct BackgroundMemoryPolicy {
    background_since: Option<Instant>,
    level: MemoryUsageLevel,
}

impl Default for BackgroundMemoryPolicy {
    fn default() -> Self {
        Self {
            background_since: None,
            level: MemoryUsageLevel::Normal,
        }
    }
}

impl BackgroundMemoryPolicy {
    pub(crate) fn observe(
        &mut self,
        background: bool,
        now: Instant,
        delay: Duration,
    ) -> Option<MemoryUsageLevel> {
        if background {
            let since = *self.background_since.get_or_insert(now);
            if self.level == MemoryUsageLevel::Normal
                && now.saturating_duration_since(since) >= delay
            {
                self.level = MemoryUsageLevel::Low;
                Some(MemoryUsageLevel::Low)
            } else {
                None
            }
        } else {
            self.background_since = None;
            if self.level != MemoryUsageLevel::Normal {
                self.level = MemoryUsageLevel::Normal;
                Some(MemoryUsageLevel::Normal)
            } else {
                None
            }
        }
    }
}

/// 主窗口是否处于后台（最小化、被隐藏到托盘或还不可见）。
fn main_window_in_background(window: &WebviewWindow) -> bool {
    window.is_minimized().unwrap_or(false) || !window.is_visible().unwrap_or(true)
}

/// 后台轮询线程：按 `BackgroundMemoryPolicy` 观察主窗口，需要变化时把档位应用到 WebView2。
pub(crate) fn spawn_background_memory_optimizer(app: AppHandle) {
    std::thread::spawn(move || {
        let mut policy = BackgroundMemoryPolicy::default();
        loop {
            std::thread::sleep(POLL_INTERVAL);
            let Some(window) = app.get_webview_window(MAIN_LABEL) else {
                continue;
            };
            let background = main_window_in_background(&window);
            if let Some(level) =
                policy.observe(background, Instant::now(), MAIN_BACKGROUND_MEMORY_DELAY)
            {
                apply_webview_memory_level(&window, level);
            }
        }
    });
}

/// 把内存档位应用到指定窗口的 WebView2。`with_webview` 会把回调派发到主线程执行，
/// 失败只记日志，不影响客户端正常使用。
pub(crate) fn apply_webview_memory_level(window: &WebviewWindow, level: MemoryUsageLevel) {
    #[cfg(windows)]
    {
        let label = window.label().to_string();
        let dispatch = window.with_webview(move |webview| {
            let controller = webview.controller();
            let outcome = unsafe {
                use webview2_com::Microsoft::Web::WebView2::Win32::{
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, ICoreWebView2_19,
                };
                use windows_core::Interface;
                let task = || -> Result<(), String> {
                    let core = controller.CoreWebView2().map_err(|err| err.to_string())?;
                    let webview19: ICoreWebView2_19 =
                        core.cast().map_err(|err: windows_core::Error| err.to_string())?;
                    let target = if level == MemoryUsageLevel::Low {
                        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                    } else {
                        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                    };
                    webview19
                        .SetMemoryUsageTargetLevel(target)
                        .map_err(|err| err.to_string())
                };
                task()
            };
            match outcome {
                Ok(()) => eprintln!(
                    "[huixiang-win] WebView2 内存档位已设为 {}（窗口 {label}）",
                    level.as_str()
                ),
                Err(err) => eprintln!(
                    "[huixiang-win] 设置 WebView2 内存档位失败（窗口 {label}）: {err}"
                ),
            }
        });
        if let Err(err) = dispatch {
            eprintln!(
                "[huixiang-win] 派发 WebView2 内存档位设置失败（窗口 {}）: {err}",
                window.label()
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn stays_normal_while_foreground() {
        let mut policy = BackgroundMemoryPolicy::default();
        let base = Instant::now();
        assert_eq!(policy.observe(false, base, Duration::from_secs(30)), None);
        assert_eq!(policy.observe(false, base, Duration::from_secs(30)), None);
    }

    #[test]
    fn becomes_low_only_after_delay() {
        let mut policy = BackgroundMemoryPolicy::default();
        let base = Instant::now();
        assert_eq!(policy.observe(true, base, Duration::from_secs(30)), None);
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(29), Duration::from_secs(30)),
            None
        );
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(30), Duration::from_secs(30)),
            Some(MemoryUsageLevel::Low)
        );
        // 已经处于 Low 时不重复触发。
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(60), Duration::from_secs(30)),
            None
        );
    }

    #[test]
    fn foreground_resets_delay_timer() {
        let mut policy = BackgroundMemoryPolicy::default();
        let base = Instant::now();
        assert_eq!(policy.observe(true, base, Duration::from_secs(30)), None);
        // 后台 20 秒后回到前台，重新计时。
        assert_eq!(
            policy.observe(false, base + Duration::from_secs(20), Duration::from_secs(30)),
            None
        );
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(20), Duration::from_secs(30)),
            None
        );
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(49), Duration::from_secs(30)),
            None
        );
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(50), Duration::from_secs(30)),
            Some(MemoryUsageLevel::Low)
        );
    }

    #[test]
    fn returning_to_foreground_restores_normal_once() {
        let mut policy = BackgroundMemoryPolicy::default();
        let base = Instant::now();
        policy.observe(true, base, Duration::from_secs(30));
        assert_eq!(
            policy.observe(true, base + Duration::from_secs(30), Duration::from_secs(30)),
            Some(MemoryUsageLevel::Low)
        );
        assert_eq!(
            policy.observe(false, base + Duration::from_secs(31), Duration::from_secs(30)),
            Some(MemoryUsageLevel::Normal)
        );
        // 已经是 Normal 时不重复触发。
        assert_eq!(
            policy.observe(false, base + Duration::from_secs(32), Duration::from_secs(30)),
            None
        );
    }
}

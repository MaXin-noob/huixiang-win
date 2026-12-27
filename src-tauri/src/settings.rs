//! 客户端本地设置（`client-settings.json`）与窗口状态（`window-state.json`）的读写、校验与默认值。
//!
//! 设置由 Rust 侧持久化到 `app_config_dir()`（可用 `HUIXIANG_CONFIG_DIR` 覆盖，仅用于本地验证），
//! 与网页 localStorage 无关；字段使用 camelCase JSON，与前端 task-68 的 IPC 契约保持一致。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri_plugin_global_shortcut::Shortcut;

/// 设置文件名（位于 `app_config_dir()`）。
pub(crate) const SETTINGS_FILE: &str = "client-settings.json";
/// 窗口几何状态文件名（位于 `app_config_dir()`）。
pub(crate) const WINDOW_STATE_FILE: &str = "window-state.json";

/// 关闭主窗口时的行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloseBehavior {
    /// 隐藏到托盘，不退出进程。
    Tray,
    /// 真正退出。
    Quit,
}

/// 启动时的窗口行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartupBehavior {
    Normal,
    Maximized,
    Minimized,
}

/// 说话头像浮窗贴靠的屏幕边缘。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverlayPosition {
    Left,
    Right,
}

/// 说话头像浮窗尺寸档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverlaySize {
    Small,
    Medium,
    Large,
}

/// 允许的界面缩放档位。
pub(crate) const ZOOM_LEVELS: [u32; 3] = [100, 110, 125];

/// 浮窗人数范围。
pub(crate) const MIN_OVERLAY_USERS: u32 = 1;
pub(crate) const MAX_OVERLAY_USERS: u32 = 10;

/// 说话头像浮窗配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OverlaySettings {
    pub enabled: bool,
    pub max_users: u32,
    pub position: OverlayPosition,
    pub size: OverlaySize,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_users: 5,
            position: OverlayPosition::Left,
            size: OverlaySize::Medium,
        }
    }
}

/// 全局快捷键配置（Tauri accelerator 字符串，空串表示禁用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShortcutSettings {
    pub mute: String,
    pub push_to_talk: String,
    pub toggle_window: String,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            mute: "Ctrl+Shift+M".into(),
            push_to_talk: "Ctrl+Shift+Space".into(),
            toggle_window: "Ctrl+Shift+H".into(),
        }
    }
}

impl ShortcutSettings {
    /// 三个快捷键槽位（中文名 + 设置值），固定顺序，便于校验与注册。
    pub(crate) fn entries(&self) -> [(&'static str, &str); 3] {
        [
            ("静音", self.mute.as_str()),
            ("按住说话", self.push_to_talk.as_str()),
            ("显示/隐藏窗口", self.toggle_window.as_str()),
        ]
    }
}

/// 客户端专属设置（与前端 IPC 契约一致，camelCase JSON）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientSettings {
    pub autostart: bool,
    pub close_behavior: CloseBehavior,
    pub startup_behavior: StartupBehavior,
    pub remember_window_state: bool,
    pub zoom: u32,
    pub auto_check_update: bool,
    pub overlay: OverlaySettings,
    pub shortcuts: ShortcutSettings,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            autostart: false,
            close_behavior: CloseBehavior::Tray,
            startup_behavior: StartupBehavior::Normal,
            remember_window_state: true,
            zoom: 100,
            auto_check_update: true,
            overlay: OverlaySettings::default(),
            shortcuts: ShortcutSettings::default(),
        }
    }
}

impl ClientSettings {
    /// 去掉快捷键字符串首尾空白（不改变语义）。
    pub(crate) fn normalize(&mut self) {
        self.shortcuts.mute = self.shortcuts.mute.trim().to_string();
        self.shortcuts.push_to_talk = self.shortcuts.push_to_talk.trim().to_string();
        self.shortcuts.toggle_window = self.shortcuts.toggle_window.trim().to_string();
    }

    /// 校验设置；失败时返回中文错误信息。
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !ZOOM_LEVELS.contains(&self.zoom) {
            return Err(format!(
                "界面缩放仅支持 {}、{} 或 {}（收到 {}）",
                ZOOM_LEVELS[0], ZOOM_LEVELS[1], ZOOM_LEVELS[2], self.zoom
            ));
        }
        if !(MIN_OVERLAY_USERS..=MAX_OVERLAY_USERS).contains(&self.overlay.max_users) {
            return Err(format!(
                "说话浮窗最多显示人数需在 {MIN_OVERLAY_USERS}–{MAX_OVERLAY_USERS} 之间（收到 {}）",
                self.overlay.max_users
            ));
        }
        let mut seen: Vec<(String, Shortcut)> = Vec::new();
        for (label, raw) in self.shortcuts.entries() {
            if raw.is_empty() {
                continue;
            }
            if raw.chars().count() > 64 {
                return Err(format!("{label}快捷键过长，请重新录入"));
            }
            let parsed: Shortcut = raw
                .parse()
                .map_err(|_| format!("{label}快捷键格式无效：{raw}"))?;
            if let Some((other_label, _)) = seen.iter().find(|(_, sc)| *sc == parsed) {
                return Err(format!(
                    "快捷键不能重复：{label}与{other_label}都设置成了 {raw}"
                ));
            }
            seen.push((label.to_string(), parsed));
        }
        Ok(())
    }

    /// 解析后的快捷键列表（按 静音 / 按住说话 / 显示隐藏窗口 / 的顺序，仅包含非空项）。
    pub(crate) fn parsed_shortcuts(&self) -> Result<Vec<ParsedShortcut>, String> {
        let mut result = Vec::new();
        for (label, raw) in self.shortcuts.entries() {
            if raw.is_empty() {
                continue;
            }
            let shortcut: Shortcut = raw
                .parse()
                .map_err(|_| format!("{label}快捷键格式无效：{raw}"))?;
            let role = match label {
                "静音" => ShortcutRole::Mute,
                "按住说话" => ShortcutRole::PushToTalk,
                _ => ShortcutRole::ToggleWindow,
            };
            result.push(ParsedShortcut { role, shortcut });
        }
        Ok(result)
    }
}

/// 快捷键用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutRole {
    Mute,
    PushToTalk,
    ToggleWindow,
}

/// 已解析的快捷键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParsedShortcut {
    pub role: ShortcutRole,
    pub shortcut: Shortcut,
}

/// 主窗口几何状态（物理像素），由客户端自行保存，不暴露给网页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            maximized: false,
        }
    }
}

/// 最小窗口尺寸（与主窗口 min_inner_size 保持一致）。
pub(crate) const MIN_WINDOW_WIDTH: u32 = 960;
pub(crate) const MIN_WINDOW_HEIGHT: u32 = 600;

impl WindowState {
    /// 尺寸至少为最小尺寸，避免坏数据把窗口缩没。
    pub(crate) fn clamped(mut self) -> Self {
        self.width = self.width.max(MIN_WINDOW_WIDTH);
        self.height = self.height.max(MIN_WINDOW_HEIGHT);
        self
    }
}

/// 启动阶段对主窗口的处理计划（纯函数，便于单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StartupPlan {
    /// 是否恢复保存的窗口几何（位置/大小）。
    pub restore_bounds: bool,
    /// 启动后是否最大化。
    pub maximized: bool,
    /// 启动后是否显示主窗口（false 表示最小化到托盘）。
    pub visible: bool,
}

/// 根据设置与保存的窗口状态计算启动计划。
///
/// - `startupBehavior=minimized` 时保持隐藏（即使恢复/最大化也不显示）；
/// - `rememberWindowState=false` 时忽略保存的几何与最大化状态；
/// - 保存的几何只在 `rememberWindowState=true` 且存在时恢复。
pub(crate) fn startup_plan(
    settings: &ClientSettings,
    saved: Option<&WindowState>,
) -> StartupPlan {
    let remember = settings.remember_window_state;
    let visible = settings.startup_behavior != StartupBehavior::Minimized;
    let saved_maximized = remember && saved.is_some_and(|state| state.maximized);
    let maximized = saved_maximized || settings.startup_behavior == StartupBehavior::Maximized;
    StartupPlan {
        restore_bounds: remember && saved.is_some(),
        maximized,
        visible,
    }
}

/// `app_config_dir()` 下拼出设置文件路径。
pub(crate) fn config_file_path(config_dir: &Path, file_name: &str) -> PathBuf {
    config_dir.join(file_name)
}

/// 读取设置：文件不存在或内容损坏回退到默认值（损坏时打印告警）。
pub(crate) fn load_settings(path: &Path) -> ClientSettings {
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<ClientSettings>(&raw) {
            Ok(mut settings) => {
                settings.normalize();
                // 损坏的字段（如越界人数/非法快捷键）不阻塞启动，按默认值处理并保留其余字段。
                if settings.validate().is_err() {
                    eprintln!("[huixiang-win] 设置文件 {} 存在非法值，已回退默认设置", path.display());
                    return ClientSettings::default();
                }
                settings
            }
            Err(err) => {
                eprintln!("[huixiang-win] 解析设置文件 {} 失败，使用默认设置: {err}", path.display());
                ClientSettings::default()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ClientSettings::default(),
        Err(err) => {
            eprintln!("[huixiang-win] 读取设置文件 {} 失败，使用默认设置: {err}", path.display());
            ClientSettings::default()
        }
    }
}

/// 原子写入 JSON：先写临时文件再重命名（同目录），避免半截文件。
pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    }
    let json = serde_json::to_string_pretty(value).map_err(|err| format!("序列化配置失败：{err}"))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json).map_err(|err| format!("写入配置失败：{err}"))?;
    std::fs::rename(&tmp, path).map_err(|err| format!("保存配置失败：{err}"))
}

pub(crate) fn save_settings(path: &Path, settings: &ClientSettings) -> Result<(), String> {
    write_json_atomic(path, settings)
}

/// 读取窗口状态；不存在或损坏返回 None。
pub(crate) fn load_window_state(path: &Path) -> Option<WindowState> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<WindowState>(&raw)
        .ok()
        .map(WindowState::clamped)
}

pub(crate) fn save_window_state(path: &Path, state: &WindowState) -> Result<(), String> {
    write_json_atomic(path, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(value: &str) -> serde_json::Value {
        serde_json::from_str(value).expect("valid json")
    }

    #[test]
    fn defaults_match_frontend_contract_exactly() {
        let settings = ClientSettings::default();
        let value = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            value,
            json(
                r#"{
                    "autostart": false,
                    "closeBehavior": "tray",
                    "startupBehavior": "normal",
                    "rememberWindowState": true,
                    "zoom": 100,
                    "autoCheckUpdate": true,
                    "overlay": { "enabled": true, "maxUsers": 5, "position": "left", "size": "medium" },
                    "shortcuts": { "mute": "Ctrl+Shift+M", "pushToTalk": "Ctrl+Shift+Space", "toggleWindow": "Ctrl+Shift+H" }
                }"#
            )
        );
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let settings: ClientSettings =
            serde_json::from_str(r#"{"zoom": 125, "overlay": {"maxUsers": 10}}"#).unwrap();
        assert_eq!(settings.zoom, 125);
        assert_eq!(settings.overlay.max_users, 10);
        assert_eq!(settings.overlay.position, OverlayPosition::Left);
        assert_eq!(settings.overlay.size, OverlaySize::Medium);
        assert!(settings.overlay.enabled);
        assert_eq!(settings.close_behavior, CloseBehavior::Tray);
        assert_eq!(settings.startup_behavior, StartupBehavior::Normal);
        assert!(settings.remember_window_state);
        assert!(settings.auto_check_update);
        assert_eq!(settings.shortcuts.mute, "Ctrl+Shift+M");
    }

    #[test]
    fn round_trips_through_json() {
        let mut settings = ClientSettings::default();
        settings.autostart = true;
        settings.close_behavior = CloseBehavior::Quit;
        settings.startup_behavior = StartupBehavior::Minimized;
        settings.remember_window_state = false;
        settings.zoom = 110;
        settings.auto_check_update = false;
        settings.overlay = OverlaySettings {
            enabled: false,
            max_users: 9,
            position: OverlayPosition::Right,
            size: OverlaySize::Large,
        };
        settings.shortcuts = ShortcutSettings {
            mute: "".into(),
            push_to_talk: "Alt+Space".into(),
            toggle_window: "CommandOrControl+Shift+H".into(),
        };
        let raw = serde_json::to_string(&settings).unwrap();
        let back: ClientSettings = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, settings);
        assert!(back.validate().is_ok());
    }

    #[test]
    fn validate_rejects_out_of_range_values() {
        let mut s = ClientSettings::default();
        s.zoom = 120;
        assert!(s.validate().unwrap_err().contains("缩放"));
        s.zoom = 100;
        s.overlay.max_users = 0;
        assert!(s.validate().unwrap_err().contains("1–10"));
        s.overlay.max_users = 11;
        assert!(s.validate().unwrap_err().contains("1–10"));
        s.overlay.max_users = 1;
        assert!(s.validate().is_ok());
        s.overlay.max_users = 10;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validate_accepts_all_zoom_levels() {
        for zoom in ZOOM_LEVELS {
            let mut s = ClientSettings::default();
            s.zoom = zoom;
            assert!(s.validate().is_ok(), "zoom {zoom} should be valid");
        }
    }

    #[test]
    fn shortcuts_accept_ctrl_aliases_and_reject_bad_or_duplicate() {
        let mut s = ClientSettings::default();
        s.shortcuts.mute = "Ctrl+Shift+M".into();
        s.shortcuts.push_to_talk = "Ctrl+Shift+Space".into();
        s.shortcuts.toggle_window = "Ctrl+Shift+H".into();
        let parsed = s.parsed_shortcuts().unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].role, ShortcutRole::Mute);
        assert_eq!(parsed[1].role, ShortcutRole::PushToTalk);
        assert_eq!(parsed[2].role, ShortcutRole::ToggleWindow);
        // Ctrl 与 Control 解析为同一个快捷键
        let control: Shortcut = "Control+Shift+M".parse().unwrap();
        assert_eq!(parsed[0].shortcut, control);

        s.shortcuts.mute = "Ctrl+".into();
        assert!(s.validate().unwrap_err().contains("静音快捷键格式无效"));
        s.shortcuts.mute = "Ctrl+Shift+NotAKey".into();
        assert!(s.validate().unwrap_err().contains("静音快捷键格式无效"));
        s.shortcuts.mute = "Ctrl+Shift+M".into();
        s.shortcuts.toggle_window = "Control+Shift+M".into();
        assert!(s.validate().unwrap_err().contains("快捷键不能重复"));

        // 空串=禁用，允许
        s.shortcuts = ShortcutSettings {
            mute: "".into(),
            push_to_talk: "".into(),
            toggle_window: "".into(),
        };
        assert!(s.validate().is_ok());
        assert!(s.parsed_shortcuts().unwrap().is_empty());
    }

    #[test]
    fn shortcut_strings_are_trimmed_by_normalize() {
        let mut s = ClientSettings::default();
        s.shortcuts.mute = "  Ctrl+Shift+M  ".into();
        s.shortcuts.push_to_talk = "   ".into();
        s.normalize();
        assert_eq!(s.shortcuts.mute, "Ctrl+Shift+M");
        assert_eq!(s.shortcuts.push_to_talk, "");
        assert!(s.validate().is_ok());
    }

    #[test]
    fn startup_plan_respects_behavior_and_remember_flag() {
        let saved = WindowState {
            x: 10,
            y: 20,
            width: 1100,
            height: 700,
            maximized: true,
        };
        let mut s = ClientSettings::default();
        // normal + remember + 保存的是最大化 → 恢复最大化并可见
        let plan = startup_plan(&s, Some(&saved));
        assert_eq!(plan, StartupPlan { restore_bounds: true, maximized: true, visible: true });

        // minimized 保持隐藏，但仍然恢复几何/最大化（下次托盘显示时沿用）
        s.startup_behavior = StartupBehavior::Minimized;
        let plan = startup_plan(&s, Some(&saved));
        assert_eq!(plan, StartupPlan { restore_bounds: true, maximized: true, visible: false });

        // maximized 启动：无保存状态也最大化
        s.startup_behavior = StartupBehavior::Maximized;
        let plan = startup_plan(&s, None);
        assert_eq!(plan, StartupPlan { restore_bounds: false, maximized: true, visible: true });

        // remember=false 忽略保存的几何与最大化
        s.startup_behavior = StartupBehavior::Normal;
        s.remember_window_state = false;
        let plan = startup_plan(&s, Some(&saved));
        assert_eq!(plan, StartupPlan { restore_bounds: false, maximized: false, visible: true });
    }

    #[test]
    fn window_state_is_clamped_to_min_size() {
        let state = WindowState {
            x: -50,
            y: 10,
            width: 100,
            height: 50,
            maximized: false,
        }
        .clamped();
        assert_eq!(state.width, MIN_WINDOW_WIDTH);
        assert_eq!(state.height, MIN_WINDOW_HEIGHT);
        assert_eq!(state.x, -50);
    }

    #[test]
    fn load_and_save_settings_roundtrip_and_corruption_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "huixiang-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = config_file_path(&dir, SETTINGS_FILE);
        // 不存在 → 默认
        assert_eq!(load_settings(&path), ClientSettings::default());

        let mut settings = ClientSettings::default();
        settings.zoom = 125;
        settings.overlay.max_users = 8;
        save_settings(&path, &settings).unwrap();
        assert_eq!(load_settings(&path), settings);

        // 损坏 JSON → 默认
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load_settings(&path), ClientSettings::default());

        // 越界值 → 默认
        std::fs::write(&path, r#"{"zoom": 999}"#).unwrap();
        assert_eq!(load_settings(&path), ClientSettings::default());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn window_state_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "huixiang-windowstate-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = config_file_path(&dir, WINDOW_STATE_FILE);
        assert_eq!(load_window_state(&path), None);
        let state = WindowState {
            x: 100,
            y: 80,
            width: 1280,
            height: 820,
            maximized: false,
        };
        save_window_state(&path, &state).unwrap();
        assert_eq!(load_window_state(&path), Some(state));
        std::fs::remove_dir_all(&dir).ok();
    }
}

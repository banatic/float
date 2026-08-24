//! 사용자 설정 저장/로드. 앱 config 디렉터리의 settings.json 하나로 관리한다.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// 캡처 오버레이를 어떻게 띄울지.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum OverlayMode {
    /// 가상 화면 전체를 덮는 오버레이 1개 (모니터 경계를 넘는 선택 가능)
    VirtualScreen,
    /// 모니터마다 오버레이 1개 (모니터별 DPI에 정확히 맞음)
    PerMonitor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// 캡처 핫키. `Win+Shift+S` 형태의 문자열.
    pub hotkey: String,
    /// 새 float 창의 기본 불투명도 (0.1 ~ 1.0)
    pub default_opacity: f64,
    /// 캡처 직후 클립보드에도 복사할지
    pub auto_copy_to_clipboard: bool,
    /// Windows 시작 시 자동 실행
    pub run_at_startup: bool,
    /// 오버레이 방식
    pub overlay_mode: OverlayMode,
    /// 리사이즈 시 원본 비율 유지
    pub preserve_aspect_ratio: bool,
    /// 휠 불투명도 조절에 Ctrl을 함께 눌러야 하는지 (false면 휠만으로 조절)
    pub opacity_wheel_requires_ctrl: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "Win+Shift+S".to_string(),
            default_opacity: 1.0,
            auto_copy_to_clipboard: false,
            run_at_startup: false,
            overlay_mode: OverlayMode::VirtualScreen,
            preserve_aspect_ratio: true,
            opacity_wheel_requires_ctrl: true,
        }
    }
}

pub struct SettingsState(pub Mutex<Settings>);

fn settings_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    Some(dir.join("settings.json"))
}

pub fn load(app: &AppHandle) -> Settings {
    let Some(path) = settings_path(app) else {
        return Settings::default();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Settings::default();
    };
    // 설정 파일이 깨졌거나 구버전이면 조용히 기본값으로 되돌린다.
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = settings_path(app).ok_or("설정 경로를 찾을 수 없습니다")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&path, raw).map_err(|e| e.to_string())
}

/// HKCU Run 키에 등록/해제해서 로그인 시 자동 실행을 켜고 끈다.
pub fn apply_run_at_startup(enabled: bool) -> Result<(), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let run = hkcu
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Run",
            KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;

    if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        run.set_value("float", &exe.to_string_lossy().to_string())
            .map_err(|e| e.to_string())
    } else {
        match run.delete_value("float") {
            Ok(()) => Ok(()),
            // 원래 등록돼 있지 않았으면 성공으로 친다.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[tauri::command]
pub fn get_settings(state: tauri::State<'_, SettingsState>) -> Settings {
    state.0.lock().unwrap().clone()
}

#[tauri::command]
pub fn set_settings(
    app: AppHandle,
    state: tauri::State<'_, SettingsState>,
    settings: Settings,
) -> Result<(), String> {
    let previous_startup = state.0.lock().unwrap().run_at_startup;
    if settings.run_at_startup != previous_startup {
        apply_run_at_startup(settings.run_at_startup)?;
    }

    save(&app, &settings)?;
    *state.0.lock().unwrap() = settings;
    Ok(())
}

//! 캡처 결과를 담은 "핀" 창들의 생성과 상태 관리.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Serialize;
use tauri::menu::{ContextMenu, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder,
};

use crate::capture;
use crate::clipboard;
use crate::settings::SettingsState;

/// 창 하나가 들고 있는 캡처 데이터. 원본 PNG만 보관하고,
/// 클립보드/저장이 필요할 때만 디코딩한다(메모리 절약).
pub struct FloatData {
    pub png: Vec<u8>,
    /// 캡처 원본 크기 (물리 픽셀). 더블클릭 시 이 크기로 되돌린다.
    pub width: u32,
    pub height: u32,
    pub opacity: f64,
}

#[derive(Default)]
pub struct FloatRegistry {
    pub windows: HashMap<String, FloatData>,
    /// 컨텍스트 메뉴가 어느 창에서 열렸는지. 메뉴 이벤트에는 창 정보가 없어서 따로 기억해 둔다.
    pub menu_target: Option<String>,
}

pub struct FloatState(pub Mutex<FloatRegistry>);

/// 핀 이미지 둘레에 남겨 두는 여백(물리 픽셀).
///
/// 창을 캡처 크기에 딱 맞추면 CSS 그림자가 창 경계에서 잘려 안 보인다.
/// 창을 이만큼 키우고 위치를 그만큼 당겨서, 이미지는 원래 자리에 그대로 두고
/// 여백에만 그림자를 그린다.
pub const SHADOW_PAD: u32 = 28;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FloatPayload {
    pub data_url: String,
    /// 캡처 원본 크기(물리 픽셀). 창 크기가 아니라 이미지 크기다.
    pub width: u32,
    pub height: u32,
    pub opacity: f64,
    pub preserve_aspect_ratio: bool,
    pub opacity_wheel_requires_ctrl: bool,
    /// 이미지 둘레 여백(물리 픽셀). 프론트에서 인셋과 그림자 크기를 잡는 데 쓴다.
    pub pad: u32,
}

/// 잘라낸 이미지를 담은 새 float 창을 만든다.
///
/// `x`/`y`는 캡처된 영역의 데스크톱 좌표(물리 픽셀)로, 창을 원래 있던 자리에
/// 정확히 겹쳐 띄워서 "화면 조각이 그 자리에 그대로 붙었다"는 느낌을 준다.
pub fn create(
    app: &AppHandle,
    png: Vec<u8>,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    opacity: f64,
) -> Result<(), String> {
    let label = format!("float-{}", uuid::Uuid::new_v4().simple());

    app.state::<FloatState>().0.lock().unwrap().windows.insert(
        label.clone(),
        FloatData {
            png,
            width,
            height,
            opacity,
        },
    );

    let window = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("float.html".into()))
        .title("float")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(true)
        .visible(false)
        .build()
        .map_err(|e| format!("float 창 생성 실패: {e}"))?;

    // 빌더의 inner_size/position은 논리 픽셀이라 DPI에 따라 어긋난다.
    // 캡처는 물리 픽셀이므로 물리 단위로 다시 지정해 1:1로 맞춘다.
    // 창은 그림자 여백만큼 크고, 위치는 그만큼 당겨서 이미지가 원래 자리에 오게 한다.
    let pad = SHADOW_PAD;
    window
        .set_size(PhysicalSize::new(width + pad * 2, height + pad * 2))
        .map_err(|e| format!("float 창 크기 설정 실패: {e}"))?;
    window
        .set_position(PhysicalPosition::new(x - pad as i32, y - pad as i32))
        .map_err(|e| format!("float 창 위치 설정 실패: {e}"))?;
    window
        .show()
        .map_err(|e| format!("float 창 표시 실패: {e}"))?;

    Ok(())
}

#[tauri::command]
pub fn float_init(
    label: String,
    float_state: tauri::State<'_, FloatState>,
    settings_state: tauri::State<'_, SettingsState>,
) -> Result<FloatPayload, String> {
    let registry = float_state.0.lock().unwrap();
    let data = registry
        .windows
        .get(&label)
        .ok_or_else(|| format!("알 수 없는 float 창: {label}"))?;

    let settings = settings_state.0.lock().unwrap();

    Ok(FloatPayload {
        data_url: capture::png_data_url(&data.png),
        width: data.width,
        height: data.height,
        opacity: data.opacity,
        preserve_aspect_ratio: settings.preserve_aspect_ratio,
        opacity_wheel_requires_ctrl: settings.opacity_wheel_requires_ctrl,
        pad: SHADOW_PAD,
    })
}

#[tauri::command]
pub fn float_set_opacity(label: String, opacity: f64, state: tauri::State<'_, FloatState>) {
    if let Some(data) = state.0.lock().unwrap().windows.get_mut(&label) {
        data.opacity = opacity.clamp(0.1, 1.0);
    }
}

#[tauri::command]
pub fn float_close(app: AppHandle, label: String) {
    close_one(&app, &label);
}

pub fn close_one(app: &AppHandle, label: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.close();
    }
    app.state::<FloatState>()
        .0
        .lock()
        .unwrap()
        .windows
        .remove(label);
}

#[tauri::command]
pub fn float_close_all(app: AppHandle) {
    let labels: Vec<String> = app
        .state::<FloatState>()
        .0
        .lock()
        .unwrap()
        .windows
        .keys()
        .cloned()
        .collect();
    for label in labels {
        close_one(&app, &label);
    }
}

fn decode(png: &[u8]) -> Result<image::RgbaImage, String> {
    image::load_from_memory(png)
        .map_err(|e| format!("이미지 디코딩 실패: {e}"))
        .map(|img| img.to_rgba8())
}

#[tauri::command]
pub fn float_copy(label: String, state: tauri::State<'_, FloatState>) -> Result<(), String> {
    // 클립보드 작업 동안 레지스트리 락을 잡고 있지 않도록 먼저 복사해서 나온다.
    let png = {
        let registry = state.0.lock().unwrap();
        registry
            .windows
            .get(&label)
            .ok_or_else(|| format!("알 수 없는 float 창: {label}"))?
            .png
            .clone()
    };
    clipboard::copy_image(&decode(&png)?)
}

/// 우클릭 컨텍스트 메뉴. HTML 메뉴는 창 밖으로 나갈 수 없어 작은 핀에서는
/// 잘려 보이므로 네이티브 팝업 메뉴를 쓴다.
#[tauri::command]
pub fn float_context_menu(app: AppHandle, label: String) -> Result<(), String> {
    let window = app
        .get_webview_window(&label)
        .ok_or_else(|| format!("알 수 없는 float 창: {label}"))?;

    app.state::<FloatState>().0.lock().unwrap().menu_target = Some(label.clone());

    let opacity_items: Vec<MenuItem<_>> = [100, 90, 75, 50, 25]
        .iter()
        .map(|percent| {
            MenuItem::with_id(
                &app,
                format!("opacity:{percent}"),
                format!("{percent}%"),
                true,
                None::<&str>,
            )
        })
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let opacity_refs: Vec<&dyn tauri::menu::IsMenuItem<_>> = opacity_items
        .iter()
        .map(|i| i as &dyn tauri::menu::IsMenuItem<_>)
        .collect();
    let opacity_menu = Submenu::with_items(&app, "투명도", true, &opacity_refs)
        .map_err(|e| e.to_string())?;

    let menu = Menu::with_items(
        &app,
        &[
            &opacity_menu,
            &PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?,
            &MenuItem::with_id(&app, "copy", "클립보드에 복사", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &MenuItem::with_id(&app, "save", "파일로 저장…", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &MenuItem::with_id(&app, "reset", "원본 크기로", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?,
            &MenuItem::with_id(&app, "close", "닫기", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &MenuItem::with_id(&app, "close_all", "모든 float 창 닫기", true, None::<&str>)
                .map_err(|e| e.to_string())?,
        ],
    )
    .map_err(|e| e.to_string())?;

    menu.popup(window.as_ref().window())
        .map_err(|e| e.to_string())
}

/// 컨텍스트 메뉴에서 고른 항목 처리. 메뉴를 띄운 창은 `menu_target`에 기억해 뒀다.
pub fn handle_menu_event(app: &AppHandle, id: &str) {
    let Some(label) = app.state::<FloatState>().0.lock().unwrap().menu_target.clone() else {
        return;
    };

    match id {
        "copy" => {
            if let Err(e) = float_copy(label, app.state::<FloatState>()) {
                eprintln!("[float] 복사 실패: {e}");
            }
        }
        "save" => save_to_file(app, &label),
        "reset" => {
            let _ = app.emit_to(&label, "float://reset-size", ());
        }
        "close" => close_one(app, &label),
        "close_all" => float_close_all(app.clone()),
        _ => {
            if let Some(percent) = id.strip_prefix("opacity:") {
                if let Ok(percent) = percent.parse::<f64>() {
                    let opacity = percent / 100.0;
                    float_set_opacity(label.clone(), opacity, app.state::<FloatState>());
                    let _ = app.emit_to(&label, "float://set-opacity", opacity);
                }
            }
        }
    }
}

fn save_to_file(app: &AppHandle, label: &str) {
    use tauri_plugin_dialog::DialogExt;

    let png = {
        let state = app.state::<FloatState>();
        let registry = state.0.lock().unwrap();
        match registry.windows.get(label) {
            Some(data) => data.png.clone(),
            None => return,
        }
    };

    // 콜백형 API라 어느 스레드에서 불러도 안전하다(블로킹 버전은 메인 스레드에서 데드락).
    app.dialog()
        .file()
        .add_filter("PNG 이미지", &["png"])
        .set_file_name("float.png")
        .save_file(move |path| {
            let Some(path) = path else { return };
            let Ok(path) = path.into_path() else { return };
            if let Err(e) = std::fs::write(&path, &png) {
                eprintln!("[float] 저장 실패: {e}");
            }
        });
}

/// 새 float 창에 적용할 현재 설정값(기본 투명도, 자동 클립보드 복사)을 읽어온다.
pub fn current_defaults(app: &AppHandle) -> (f64, bool) {
    let state = app.state::<SettingsState>();
    let settings = state.0.lock().unwrap();
    (settings.default_opacity, settings.auto_copy_to_clipboard)
}

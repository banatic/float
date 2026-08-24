//! 캡처 결과를 담은 "핀" 창들의 생성과 상태 관리.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Serialize;
use tauri::menu::{ContextMenu, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::capture;
use crate::clipboard;
use crate::settings::SettingsState;
use crate::window_effects;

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

    let window = match WebviewWindowBuilder::new(app, &label, WebviewUrl::App("float.html".into()))
        .title("float")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(true)
        .visible(false)
        .build()
    {
        Ok(window) => window,
        Err(e) => {
            // 창이 없으면 Destroyed 이벤트도 없어서 이 항목은 영영 정리되지 않는다.
            app.state::<FloatState>()
                .0
                .lock()
                .unwrap()
                .windows
                .remove(&label);
            return Err(format!("float 창 생성 실패: {e}"));
        }
    };

    // 빌더의 inner_size/position은 논리 픽셀이라 DPI에 따라 어긋난다.
    // 캡처는 물리 픽셀이므로 물리 단위로 다시 지정해 1:1로 맞춘다.
    // 창은 그림자 여백만큼 크고, 위치는 그만큼 당겨서 이미지가 원래 자리에 오게 한다.
    let pad = SHADOW_PAD;
    let outer_width = width + pad * 2;
    let outer_height = height + pad * 2;
    let (x, y) = clamp_into_virtual_screen(x - pad as i32, y - pad as i32, outer_width, outer_height);

    // 배치가 실패해도 창은 반드시 띄운다. 여기서 `?`로 빠져나가면 보이지도 않고
    // 닫히지도 않는 빈 창만 남아, 사용자에게는 "캡처했는데 핀이 안 뜬다"로 보인다.
    window_effects::place_physical(&window, x, y, outer_width, outer_height);

    window
        .show()
        .map_err(|e| format!("float 창 표시 실패: {e}"))?;

    Ok(())
}

/// 핀이 가상 화면 밖으로 나가면 화면 어디에도 보이지 않는다.
/// 좌표 계산이 어긋났거나 캡처 뒤에 모니터 구성이 바뀌었더라도 최소한
/// 화면 안에 걸치도록 당겨 둔다.
fn clamp_into_virtual_screen(x: i32, y: i32, width: u32, height: u32) -> (i32, i32) {
    clamp_into_rect(x, y, width, height, capture::virtual_screen_rect())
}

/// `clamp_into_virtual_screen`의 순수 함수 부분. `screen`은 `(x, y, width, height)`.
fn clamp_into_rect(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    screen: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (origin_x, origin_y, screen_width, screen_height) = screen;
    if screen_width <= 0 || screen_height <= 0 {
        return (x, y);
    }

    // 창이 화면보다 크면 하한이 상한보다 커진다. `clamp`는 그때 패닉이므로 순서를 맞춘다.
    let max_x = origin_x + screen_width - width as i32;
    let max_y = origin_y + screen_height - height as i32;
    (
        x.clamp(origin_x.min(max_x), origin_x.max(max_x)),
        y.clamp(origin_y.min(max_y), origin_y.max(max_y)),
    )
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

#[cfg(test)]
mod tests {
    use super::clamp_into_rect;

    /// 왼쪽에 모니터가 하나 더 있는 배치.
    const SCREEN: (i32, i32, i32, i32) = (-1920, 0, 5760, 2160);

    #[test]
    fn leaves_windows_that_already_fit_alone() {
        assert_eq!(clamp_into_rect(100, 100, 400, 300, SCREEN), (100, 100));
        assert_eq!(clamp_into_rect(-1920, 0, 400, 300, SCREEN), (-1920, 0));
    }

    #[test]
    fn pulls_offscreen_windows_back_in() {
        // 좌표가 어긋나 화면 밖으로 나간 핀은 보이지 않는다. 안으로 당겨 온다.
        assert_eq!(clamp_into_rect(-9000, -9000, 400, 300, SCREEN), (-1920, 0));
        assert_eq!(clamp_into_rect(9000, 9000, 400, 300, SCREEN), (3440, 1860));
    }

    #[test]
    fn handles_windows_larger_than_the_screen() {
        // 상한이 하한보다 작아지는 경우. clamp가 패닉하지 않아야 한다.
        assert_eq!(clamp_into_rect(0, 0, 9000, 9000, SCREEN), (-1920, 0));
    }
}

//! Windows 창 효과. 아크릴 블러 자체는 Tauri의 `.effects()`가 붙여 주고,
//! 여기서는 그것만으로 안 되는 것(둥근 모서리, 다크 모드 프레임)을 DWM으로 처리한다.

use tauri::WebviewWindow;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};

/// Tauri가 주는 핸들을 우리가 쓰는 `windows` 크레이트의 HWND로 바꾼다.
/// (Tauri가 의존하는 버전과 우리 버전이 달라도 포인터는 그대로 통한다.)
fn hwnd_of(window: &WebviewWindow) -> Option<HWND> {
    window.hwnd().ok().map(|raw| HWND(raw.0))
}

/// 테두리 없는 창의 모서리를 Windows 11 방식으로 둥글게 깎는다.
///
/// `decorations(false)`면 DWM이 알아서 둥글게 해 주지 않는다. CSS `border-radius`만으로는
/// 창 뒤에 깔린 아크릴이 사각형 그대로 삐져나오기 때문에 창 자체를 클리핑해야 한다.
/// Windows 10 등 미지원 환경에서는 조용히 무시된다.
pub fn apply_rounded_corners(window: &WebviewWindow) {
    let Some(hwnd) = hwnd_of(window) else { return };
    let preference = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const DWM_WINDOW_CORNER_PREFERENCE as *const core::ffi::c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

/// 다크 모드 프레임. 아크릴 뒤로 밝은 기본 프레임이 비쳐 보이는 걸 막는다.
pub fn apply_dark_frame(window: &WebviewWindow) {
    let Some(hwnd) = hwnd_of(window) else { return };
    let enabled: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &enabled as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

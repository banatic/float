//! 캡처 영역 선택 오버레이.
//!
//! 오버레이는 화면을 덮는 "투명한 딤 레이어"일 뿐이고, 실제로 잘라낼 픽셀은
//! 핫키를 누른 순간 Rust가 이미 떠 둔 스냅샷에서 가져온다. 스크린샷을
//! data URL로 웹뷰에 넘기면 4K에서 수 MB짜리 base64가 오가며 눈에 띄게 느려지는데,
//! 이 방식은 전송이 아예 없어서 즉시 뜬다.

use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

use crate::capture::{self, Snapshot};
use crate::floats;

pub const OVERLAY_LABEL: &str = "overlay";

/// 핫키를 누른 순간 얼려 둔 화면. 선택이 끝나면 여기서 잘라낸다.
pub struct SnapshotState(pub Mutex<Option<Snapshot>>);

/// 앱 시작 시 오버레이 창을 숨긴 채 미리 만들어 둔다.
/// 트리거마다 웹뷰를 새로 띄우면 수백 ms가 그대로 체감되기 때문이다.
pub fn prebuild(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(OVERLAY_LABEL).is_some() {
        return Ok(());
    }
    WebviewWindowBuilder::new(app, OVERLAY_LABEL, WebviewUrl::App("overlay.html".into()))
        .title("float 캡처")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        .visible(false)
        .build()
        .map_err(|e| format!("오버레이 창 생성 실패: {e}"))?;
    Ok(())
}

/// 핫키가 눌렸을 때의 진입점. 화면을 얼리고 오버레이를 띄운다.
///
/// GDI 캡처는 메인 스레드가 아니어도 되지만 창 조작은 메인 스레드에서 해야 하므로
/// 캡처 → (메인 스레드로) 창 표시 순으로 넘긴다.
pub fn trigger(app: &AppHandle) {
    let snapshot = match capture::capture_virtual_screen() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[float] 화면 캡처 실패: {e}");
            return;
        }
    };

    let origin = (snapshot.origin_x, snapshot.origin_y);
    let size = (snapshot.width(), snapshot.height());
    *app.state::<SnapshotState>().0.lock().unwrap() = Some(snapshot);

    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let Some(window) = app.get_webview_window(OVERLAY_LABEL) else {
            eprintln!("[float] 오버레이 창을 찾을 수 없습니다");
            return;
        };

        // 모니터 구성이 바뀌었을 수 있으니 매번 가상 화면 전체에 다시 맞춘다.
        if let Err(e) = window.set_position(PhysicalPosition::new(origin.0, origin.1)) {
            eprintln!("[float] 오버레이 위치 설정 실패: {e}");
        }
        if let Err(e) = window.set_size(PhysicalSize::new(size.0, size.1)) {
            eprintln!("[float] 오버레이 크기 설정 실패: {e}");
        }
        // 이전 선택 사각형이 남아 있지 않도록 초기화 신호를 보낸다.
        let _ = window.emit("overlay://reset", ());
        if let Err(e) = window.show() {
            eprintln!("[float] 오버레이 표시 실패: {e}");
        }
        let _ = window.set_focus();
    });
}

fn hide_overlay(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = window.hide();
    }
    *app.state::<SnapshotState>().0.lock().unwrap() = None;
}

#[tauri::command]
pub fn overlay_cancel(app: AppHandle) {
    hide_overlay(&app);
}

/// 선택 확정. 좌표는 오버레이 좌상단 기준의 **물리 픽셀**이며,
/// 오버레이가 가상 화면과 정확히 겹쳐 있으므로 스냅샷 이미지 좌표와 그대로 일치한다.
///
/// **반드시 async여야 한다.** 동기 커맨드는 메인 스레드에서 실행되는데,
/// WebView2는 초기화되는 동안 메시지 루프가 계속 돌아가야 한다.
/// 메인 스레드에서 창 생성을 기다리면 루프가 멈춘 채 서로를 기다리다 교착한다.
#[tauri::command]
pub async fn overlay_confirm(
    app: AppHandle,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<(), String> {
    // 오버레이를 먼저 숨긴다. 새 float 창이 딤 레이어 아래에 깔려 보이는 걸 막는다.
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        let _ = window.hide();
    }

    let snapshot = app
        .state::<SnapshotState>()
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or("스냅샷이 없습니다")?;

    // 선택 영역이 화면 밖으로 나가지 않도록 잘라낸다.
    let left = (x.max(0) as u32).min(snapshot.width().saturating_sub(1));
    let top = (y.max(0) as u32).min(snapshot.height().saturating_sub(1));
    let width = width.min(snapshot.width() - left);
    let height = height.min(snapshot.height() - top);

    if width < 2 || height < 2 {
        return Err("선택 영역이 너무 작습니다".into());
    }

    let cropped = image::imageops::crop_imm(&snapshot.image, left, top, width, height).to_image();
    let png = capture::encode_png(&cropped)?;

    let (opacity, auto_copy) = floats::current_defaults(&app);

    if auto_copy {
        if let Err(e) = crate::clipboard::copy_image(&cropped) {
            eprintln!("[float] 자동 클립보드 복사 실패: {e}");
        }
    }

    let result = floats::create(
        &app,
        png,
        width,
        height,
        snapshot.origin_x + left as i32,
        snapshot.origin_y + top as i32,
        opacity,
    );
    if let Err(e) = &result {
        eprintln!("[float] float 창 생성 실패: {e}");
    }
    result
}

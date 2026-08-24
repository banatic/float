//! 캡처 영역 선택 오버레이.
//!
//! 오버레이는 화면을 덮는 "투명한 딤 레이어"일 뿐이고, 실제로 잘라낼 픽셀은
//! 핫키를 누른 순간 Rust가 이미 떠 둔 스냅샷에서 가져온다. 스크린샷을
//! data URL로 웹뷰에 넘기면 4K에서 수 MB짜리 base64가 오가며 눈에 띄게 느려지는데,
//! 이 방식은 전송이 아예 없어서 즉시 뜬다.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
};

use crate::capture::{self, Snapshot};
use crate::floats;
use crate::window_effects;

pub const OVERLAY_LABEL: &str = "overlay";

/// 핫키를 누른 순간 얼려 둔 화면. 선택이 끝나면 여기서 잘라낸다.
pub struct SnapshotState(pub Mutex<Option<Snapshot>>);

/// 트리거가 겹쳐 들어오는 걸 막는 빗장.
///
/// 핫키 워커, 트레이 "지금 캡처", 프론트의 `trigger_capture`가 모두 같은 경로를 부른다.
/// 겹치면 가상 화면 전체를 여러 번 긁으며 서로의 스냅샷을 덮어써 엉뚱한 결과가 나온다.
static TRIGGERING: AtomicBool = AtomicBool::new(false);

/// `TRIGGERING`을 어떤 경로로 빠져나가도 반드시 풀어 주는 가드.
struct TriggerGuard;

impl Drop for TriggerGuard {
    fn drop(&mut self) {
        TRIGGERING.store(false, Ordering::Release);
    }
}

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

/// 오버레이를 확실하게 최전면으로 올린다.
///
/// 백그라운드 프로세스의 `SetForegroundWindow`는 Windows가 막는다(포그라운드 잠금).
/// 막히면 오버레이가 보이기는 해도 활성 창이 되지 못해서, 첫 클릭이 "창 활성화"로
/// 소비되고 드래그가 시작되지 않으며 ESC도 듣지 않는다 — 한 번에 안 먹고
/// 두 번 눌러야 되는 것처럼 보이는 큰 원인이다.
/// 현재 포그라운드 스레드에 입력 큐를 잠깐 붙여 두면 그 잠금이 풀린다.
///
/// 창을 소유한 스레드(= 메인 스레드)에서 불러야 한다.
fn force_foreground(window: &WebviewWindow) {
    let Ok(raw) = window.hwnd() else { return };
    let hwnd = HWND(raw.0);

    unsafe {
        let foreground = GetForegroundWindow();
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let this_thread = GetCurrentThreadId();
        let attached = foreground_thread != 0
            && foreground_thread != this_thread
            && AttachThreadInput(foreground_thread, this_thread, true).as_bool();

        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);

        if attached {
            let _ = AttachThreadInput(foreground_thread, this_thread, false);
        }
    }
}

/// 핫키가 눌렸을 때의 진입점. 화면을 얼리고 오버레이를 띄운다.
///
/// GDI 캡처는 메인 스레드가 아니어도 되지만 창 조작은 메인 스레드에서 해야 하므로
/// 캡처 → (메인 스레드로) 창 표시 순으로 넘긴다.
pub fn trigger(app: &AppHandle) {
    if TRIGGERING.swap(true, Ordering::AcqRel) {
        return;
    }
    let _guard = TriggerGuard;

    // 오버레이가 이미 떠 있으면 먼저 치운다. 딤 레이어는 CAPTUREBLT에 그대로 찍히기
    // 때문에, 안 치우면 두 번째 캡처가 어두워진 화면을 잘라낸다.
    if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
            // 화면에서 실제로 지워질 한 프레임을 준다.
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    }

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
        window_effects::place_physical(&window, origin.0, origin.1, size.0, size.1);

        // 이전 선택 사각형이 남아 있지 않도록 초기화 신호를 보낸다.
        let _ = window.emit("overlay://reset", ());
        if let Err(e) = window.show() {
            eprintln!("[float] 오버레이 표시 실패: {e}");
            return;
        }
        force_foreground(&window);
        // 첫 트리거에서는 웹뷰가 아직 로딩 중이라 위 emit을 놓칠 수 있다.
        // 창을 띄운 뒤 한 번 더 보내 두면 리스너가 붙은 다음에도 확실히 초기화된다.
        let _ = window.emit("overlay://reset", ());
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

/// 선택 확정.
///
/// 좌표는 **데스크톱 기준 물리 픽셀**이다. 오버레이가 스냅샷과 정확히 겹쳐 있다고
/// 가정하고 창 기준 좌표를 받던 예전 방식은, 배율이 다른 모니터가 섞여 있으면
/// 어긋났다. Windows가 `WM_DPICHANGED`로 오버레이 창 크기를 다시 잡아 버리거나
/// 웹뷰의 `devicePixelRatio`가 실제 창 배율과 달라질 수 있기 때문이다.
/// 지금은 프론트가 창의 실제 물리 위치·크기를 읽어 데스크톱 좌표로 변환해 보내고,
/// 여기서 스냅샷 원점만 빼면 되므로 그 가정이 필요 없다.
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

    let (left, top, width, height) = clip_to_snapshot(
        x,
        y,
        width,
        height,
        (snapshot.origin_x, snapshot.origin_y),
        (snapshot.width(), snapshot.height()),
    )
    .ok_or_else(|| format!("선택 영역이 화면 밖이거나 너무 작습니다: ({x}, {y}) {width}x{height}"))?;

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

/// 데스크톱 물리 좌표로 들어온 선택 영역을 스냅샷 이미지 좌표로 옮기고,
/// 스냅샷 밖으로 나간 부분을 잘라낸다. 결과는 `(left, top, width, height)`.
///
/// 네 모서리를 각각 clamp해야 한다. 좌상단만 안으로 밀어 넣고 폭·높이를 그대로 두면
/// 잘려 나간 만큼 영역 전체가 오른쪽·아래로 밀린다 — 화면 가장자리에서 시작한 드래그가
/// 엉뚱한 자리를 잘라 오던 원인이다.
///
/// 잘라낸 결과가 2px 미만이면 `None`(쓸 수 있는 영역이 없음).
fn clip_to_snapshot(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    origin: (i32, i32),
    size: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let snapshot_width = size.0 as i32;
    let snapshot_height = size.1 as i32;

    let left = (x - origin.0).clamp(0, snapshot_width);
    let top = (y - origin.1).clamp(0, snapshot_height);
    let right = (x - origin.0).saturating_add(width as i32).clamp(0, snapshot_width);
    let bottom = (y - origin.1).saturating_add(height as i32).clamp(0, snapshot_height);

    let width = (right - left).max(0) as u32;
    let height = (bottom - top).max(0) as u32;

    (width >= 2 && height >= 2).then_some((left as u32, top as u32, width, height))
}

#[cfg(test)]
mod tests {
    use super::clip_to_snapshot;

    /// 왼쪽/위쪽에 모니터가 더 있으면 가상 화면 원점이 음수가 된다.
    const ORIGIN: (i32, i32) = (-1920, -200);
    const SIZE: (u32, u32) = (5760, 2160);

    #[test]
    fn maps_desktop_coordinates_onto_the_snapshot() {
        assert_eq!(
            clip_to_snapshot(-1920, -200, 100, 80, ORIGIN, SIZE),
            Some((0, 0, 100, 80))
        );
        assert_eq!(
            clip_to_snapshot(0, 0, 300, 200, ORIGIN, SIZE),
            Some((1920, 200, 300, 200))
        );
    }

    #[test]
    fn clipping_the_left_edge_keeps_the_right_edge_in_place() {
        // 원점보다 100px 왼쪽에서 시작한 300px 폭 → 왼쪽 100px만 잘리고 200px가 남아야 한다.
        // 폭을 그대로 두면 오른쪽으로 100px 밀린 영역이 나온다.
        let (left, top, width, height) =
            clip_to_snapshot(ORIGIN.0 - 100, ORIGIN.1 - 50, 300, 200, ORIGIN, SIZE).unwrap();
        assert_eq!((left, top), (0, 0));
        assert_eq!((width, height), (200, 150));
    }

    #[test]
    fn clips_the_right_and_bottom_edges() {
        let x = ORIGIN.0 + SIZE.0 as i32 - 50;
        let y = ORIGIN.1 + SIZE.1 as i32 - 30;
        assert_eq!(
            clip_to_snapshot(x, y, 400, 400, ORIGIN, SIZE),
            Some((SIZE.0 - 50, SIZE.1 - 30, 50, 30))
        );
    }

    #[test]
    fn rejects_selections_that_leave_nothing_usable() {
        // 스냅샷 완전 바깥
        assert!(clip_to_snapshot(ORIGIN.0 - 500, ORIGIN.1, 100, 100, ORIGIN, SIZE).is_none());
        assert!(clip_to_snapshot(
            ORIGIN.0 + SIZE.0 as i32 + 10,
            ORIGIN.1,
            100,
            100,
            ORIGIN,
            SIZE
        )
        .is_none());
        // 걸치기는 하지만 1px만 남는 경우
        assert!(clip_to_snapshot(ORIGIN.0 - 99, ORIGIN.1, 100, 100, ORIGIN, SIZE).is_none());
    }
}

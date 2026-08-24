// 릴리스 빌드에서 콘솔 창이 같이 뜨지 않게 한다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod clipboard;
mod floats;
mod hotkey;
mod overlay;
mod settings;
mod tray;
mod window_effects;

use std::sync::mpsc;
use std::sync::Mutex;

use tauri::Manager;

use floats::{FloatRegistry, FloatState};
use overlay::SnapshotState;
use settings::SettingsState;

/// 설정 창에서 핫키를 바꿀 때 쓴다. 훅은 그대로 두고 대상 조합만 교체한다.
#[tauri::command]
fn set_hotkey(spec: String) -> Result<(), String> {
    let parsed = hotkey::parse(&spec)?;
    hotkey::set_hotkey(parsed);
    Ok(())
}

/// 설정 UI에서 조합을 미리 검증할 때 쓴다.
#[tauri::command]
fn validate_hotkey(spec: String) -> Result<(), String> {
    hotkey::parse(&spec).map(|_| ())
}

/// 트레이 "지금 캡처"와 동일한 동작을 프론트에서 부를 수 있게 열어 둔다.
#[tauri::command]
fn trigger_capture(app: tauri::AppHandle) {
    std::thread::spawn(move || overlay::trigger(&app));
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // 두 번째 인스턴스가 뜨면 훅이 둘 다 걸려 핫키가 두 번 처리된다. 한 개만 살린다.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            tray::show_settings(app);
        }))
        .manage(SnapshotState(Mutex::new(None)))
        .manage(FloatState(Mutex::new(FloatRegistry::default())))
        .invoke_handler(tauri::generate_handler![
            set_hotkey,
            validate_hotkey,
            trigger_capture,
            settings::get_settings,
            settings::set_settings,
            overlay::overlay_cancel,
            overlay::overlay_confirm,
            floats::float_init,
            floats::float_set_opacity,
            floats::float_close,
            floats::float_close_all,
            floats::float_copy,
            floats::float_context_menu,
        ])
        .on_menu_event(|app, event| {
            let id = event.id().as_ref().to_string();
            // 트레이 메뉴가 먼저 가져가고, 나머지는 float 컨텍스트 메뉴로 넘긴다.
            if !tray::handle_menu_event(app, &id) {
                floats::handle_menu_event(app, &id);
            }
        })
        .on_window_event(|window, event| {
            // 창이 어떤 경로로 사라지든 캡처 이미지를 레지스트리에서 지운다.
            // (close_one을 거치지 않고 닫히면 PNG가 메모리에 계속 남는다.)
            if matches!(event, tauri::WindowEvent::Destroyed) {
                window
                    .app_handle()
                    .state::<FloatState>()
                    .0
                    .lock()
                    .unwrap()
                    .windows
                    .remove(window.label());
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();

            let loaded = settings::load(&handle);
            // 저장된 핫키가 깨졌더라도 앱은 떠야 하므로 기본값으로 되돌린다.
            let parsed = hotkey::parse(&loaded.hotkey).unwrap_or_else(|e| {
                eprintln!("[float] 저장된 핫키가 올바르지 않아 기본값을 씁니다: {e}");
                hotkey::parse(&settings::Settings::default().hotkey).expect("기본 핫키는 항상 유효")
            });
            app.manage(SettingsState(Mutex::new(loaded)));

            overlay::prebuild(&handle)?;
            tray::build(&handle)?;

            // 훅 스레드 → 워커 스레드. 훅 콜백 안에서는 캡처 같은 무거운 일을 하면 안 되므로
            // 채널로 신호만 넘기고 실제 작업은 여기서 한다.
            let (tx, rx) = mpsc::channel::<()>();
            hotkey::spawn(parsed, tx);

            let worker = handle.clone();
            std::thread::spawn(move || {
                while rx.recv().is_ok() {
                    // 트리거가 연달아 밀려 있으면 마지막 것만 처리한다(키 반복 등).
                    while rx.try_recv().is_ok() {}
                    overlay::trigger(&worker);
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("float 앱 초기화 실패")
        .run(|_app, event| {
            // 창을 다 닫아도 트레이에 남아 있어야 한다.
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                api.prevent_exit();
            }
        });
}

//! 트레이 아이콘과 관리 메뉴.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::window::{Effect, EffectsBuilder};
use tauri::{AppHandle, Manager};

use crate::floats;
use crate::window_effects;

pub fn build(app: &AppHandle) -> Result<(), String> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "tray:capture", "지금 캡처", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &MenuItem::with_id(app, "tray:close_all", "모든 float 창 닫기", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &MenuItem::with_id(app, "tray:settings", "설정…", true, None::<&str>)
                .map_err(|e| e.to_string())?,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &MenuItem::with_id(app, "tray:quit", "float 종료", true, None::<&str>)
                .map_err(|e| e.to_string())?,
        ],
    )
    .map_err(|e| e.to_string())?;

    let mut builder = TrayIconBuilder::with_id("float-tray")
        .menu(&menu)
        .tooltip("float")
        // 좌클릭은 메뉴 대신 설정 창을 연다(메뉴는 우클릭).
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                show_settings(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app).map_err(|e| e.to_string())?;
    Ok(())
}

/// 트레이 메뉴 항목 처리. float 컨텍스트 메뉴와 id 접두사(`tray:`)로 구분한다.
pub fn handle_menu_event(app: &AppHandle, id: &str) -> bool {
    match id {
        "tray:capture" => {
            let app = app.clone();
            // 트리거는 캡처(블로킹)를 포함하므로 메뉴 콜백을 막지 않도록 스레드로 넘긴다.
            std::thread::spawn(move || crate::overlay::trigger(&app));
        }
        "tray:close_all" => floats::float_close_all(app.clone()),
        "tray:settings" => show_settings(app),
        "tray:quit" => app.exit(0),
        _ => return false,
    }
    true
}

pub fn show_settings(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }

    // 창 생성은 메인 스레드 밖에서 해야 한다. 트레이 메뉴 콜백은 메인 스레드에서
    // 불리는데, 거기서 WebView2 창을 만들면 메시지 루프가 멈춰 교착에 빠진다.
    let app = app.clone();
    std::thread::spawn(move || {
        match tauri::WebviewWindowBuilder::new(
            &app,
            "main",
            tauri::WebviewUrl::App("index.html".into()),
        )
        .title("float 설정")
        .inner_size(460.0, 610.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(true)
        // 아크릴은 창 뒤에 있는 다른 창까지 흐리게 비춰 준다(Mica는 배경화면만 샘플링).
        // 틴트 색은 지정하지 않는다 — 시스템 기본 중성 틴트만 쓴다.
        .effects(EffectsBuilder::new().effect(Effect::Acrylic).build())
        .center()
        .build()
        {
            Ok(window) => {
                window_effects::apply_dark_frame(&window);
                window_effects::apply_rounded_corners(&window);
                let _ = window.set_focus();
            }
            Err(e) => eprintln!("[float] 설정 창 생성 실패: {e}"),
        }
    });
}

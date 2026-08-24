//! `Win+Shift+S` 같은 조합을 전역으로 가로채는 저수준 키보드 훅.
//!
//! `RegisterHotKey`는 시스템이 이미 선점한 `Win+Shift+S`를 뺏어오지 못하기 때문에
//! `WH_KEYBOARD_LL` 훅을 쓴다. 이 훅은 셸의 핫키 처리보다 먼저 호출되므로
//! 1을 반환해 이벤트를 삼키면 기본 캡처 도구가 뜨지 않는다.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::sync::OnceLock;

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// 우리가 SendInput으로 넣은 이벤트에 붙이는 표식.
///
/// `LLKHF_INJECTED`로 합성 입력을 통째로 무시할 수도 있지만, 그러면 AutoHotkey나
/// 키 리매퍼, 원격 데스크톱으로 키를 보내는 사용자는 핫키를 아예 못 쓴다.
/// 우리가 만든 이벤트만 정확히 골라내는 편이 낫다.
const FLOAT_EVENT_TAG: usize = 0x0F10_A7;

pub const MOD_WIN: u8 = 1 << 0;
pub const MOD_CTRL: u8 = 1 << 1;
pub const MOD_ALT: u8 = 1 << 2;
pub const MOD_SHIFT: u8 = 1 << 3;

/// 훅 프로시저는 아주 빠르고 블로킹 없이 끝나야 하므로, 현재 핫키는
/// 락 대신 atomic으로 들고 있는다. 설정 창에서 언제든 갱신할 수 있다.
static HOTKEY_VK: AtomicU32 = AtomicU32::new(0);
static HOTKEY_MODS: AtomicU8 = AtomicU8::new(0);

/// keydown을 삼켰으면 짝이 되는 keyup도 삼켜야 한다.
/// (그때는 이미 수식키가 떼어져 있을 수 있어서 조합 검사로는 못 잡는다.)
static SWALLOWED_KEYDOWN: AtomicBool = AtomicBool::new(false);

static TRIGGER_TX: OnceLock<Sender<()>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u8,
    pub vk: u32,
}

/// `"Win+Shift+S"` 같은 문자열을 파싱한다. 대소문자와 별칭(Super/Cmd/Ctrl/Control 등)을 받아준다.
pub fn parse(spec: &str) -> Result<Hotkey, String> {
    let mut mods = 0u8;
    let mut vk = None;

    for part in spec.split('+') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        match token.to_ascii_lowercase().as_str() {
            "win" | "super" | "meta" | "cmd" => mods |= MOD_WIN,
            "ctrl" | "control" => mods |= MOD_CTRL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            _ => {
                if vk.is_some() {
                    return Err(format!("일반 키는 하나만 지정할 수 있습니다: {spec}"));
                }
                vk = Some(token_to_vk(token).ok_or_else(|| format!("알 수 없는 키: {token}"))?);
            }
        }
    }

    let vk = vk.ok_or_else(|| format!("일반 키가 없습니다: {spec}"))?;
    if mods == 0 {
        return Err(format!("수식키가 하나 이상 필요합니다: {spec}"));
    }
    Ok(Hotkey { mods, vk })
}

fn token_to_vk(token: &str) -> Option<u32> {
    let upper = token.to_ascii_uppercase();
    let bytes = upper.as_bytes();

    // A-Z, 0-9는 가상 키 코드가 ASCII 값과 같다.
    if bytes.len() == 1 && (bytes[0].is_ascii_alphabetic() || bytes[0].is_ascii_digit()) {
        return Some(bytes[0] as u32);
    }
    // F1 - F24 → VK_F1(0x70) 부터 연속
    if let Some(n) = upper.strip_prefix('F') {
        if let Ok(n) = n.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x6F + n);
            }
        }
    }
    Some(match upper.as_str() {
        "SPACE" => 0x20,
        "ENTER" | "RETURN" => 0x0D,
        "TAB" => 0x09,
        "ESC" | "ESCAPE" => 0x1B,
        "INSERT" => 0x2D,
        "DELETE" | "DEL" => 0x2E,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "PRINTSCREEN" | "PRTSC" => 0x2C,
        _ => return None,
    })
}

/// 현재 활성 핫키를 교체한다. 훅을 다시 걸 필요는 없다.
pub fn set_hotkey(hotkey: Hotkey) {
    HOTKEY_VK.store(hotkey.vk, Ordering::Relaxed);
    HOTKEY_MODS.store(hotkey.mods, Ordering::Relaxed);
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    // GetAsyncKeyState의 최상위 비트가 "지금 눌려 있음"을 뜻한다.
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

fn current_mods() -> u8 {
    let mut mods = 0u8;
    if key_down(VK_LWIN) || key_down(VK_RWIN) {
        mods |= MOD_WIN;
    }
    if key_down(VK_CONTROL) {
        mods |= MOD_CTRL;
    }
    if key_down(VK_MENU) {
        mods |= MOD_ALT;
    }
    if key_down(VK_SHIFT) {
        mods |= MOD_SHIFT;
    }
    mods
}

/// 아무 기능도 없는 가상 키(0xE8, 미할당)를 흘려보내 Win 조합을 "사용됨"으로 표시한다.
///
/// Win을 누른 채 S를 삼켜 버리면 셸 입장에서는 Win을 단독으로 눌렀다 뗀 것처럼 보여
/// 시작 메뉴가 열릴 수 있다. 더미 키를 하나 끼워 넣으면 그 오해가 사라진다.
/// 이 이벤트는 injected로 표시되므로 우리 훅은 그대로 통과시킨다.
fn mark_modifier_chord_used() {
    const VK_UNASSIGNED: u16 = 0xE8;
    let make_input = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_UNASSIGNED),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: FLOAT_EVENT_TAG,
            },
        },
    };
    let inputs = [
        make_input(KEYBD_EVENT_FLAGS(0)),
        make_input(KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // code < 0 이면 규칙상 손대지 말고 그대로 넘겨야 한다.
    if code != HC_ACTION as i32 {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    // 우리가 넣은 더미 키는 그냥 흘려보낸다(자기 자신에 반응하지 않도록).
    if kb.dwExtraInfo == FLOAT_EVENT_TAG {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let message = wparam.0 as u32;
    let is_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
    let is_up = message == WM_KEYUP || message == WM_SYSKEYUP;
    let target_vk = HOTKEY_VK.load(Ordering::Relaxed);

    if target_vk != 0 && kb.vkCode == target_vk {
        if is_down && current_mods() == HOTKEY_MODS.load(Ordering::Relaxed) {
            // 키를 누르고 있으면 keydown이 반복해서 오므로, 첫 번째만 트리거한다.
            if !SWALLOWED_KEYDOWN.swap(true, Ordering::Relaxed) {
                mark_modifier_chord_used();
                if let Some(tx) = TRIGGER_TX.get() {
                    // 훅 안에서는 절대 블로킹하면 안 된다. 보내고 바로 빠져나간다.
                    let _ = tx.send(());
                }
            }
            return LRESULT(1);
        }
        if is_up && SWALLOWED_KEYDOWN.swap(false, Ordering::Relaxed) {
            return LRESULT(1);
        }
    }

    CallNextHookEx(None, code, wparam, lparam)
}

/// 전용 스레드에 훅을 걸고 메시지 루프를 돌린다.
///
/// `WH_KEYBOARD_LL`은 훅을 설치한 스레드가 메시지를 펌프해야만 콜백이 불린다.
/// 그래서 Tauri 메인 스레드가 아니라 별도 스레드에서 돌린다.
pub fn spawn(initial: Hotkey, tx: Sender<()>) {
    set_hotkey(initial);
    let _ = TRIGGER_TX.set(tx);

    std::thread::spawn(|| unsafe {
        let module = match GetModuleHandleW(None) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("[float] 모듈 핸들 획득 실패: {e}");
                return;
            }
        };

        let hook = match SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(keyboard_proc),
            HINSTANCE(module.0),
            0,
        ) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("[float] 키보드 훅 설치 실패: {e}");
                return;
            }
        };

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnhookWindowsHookEx(hook);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_hotkey() {
        let hk = parse("Win+Shift+S").unwrap();
        assert_eq!(hk.mods, MOD_WIN | MOD_SHIFT);
        assert_eq!(hk.vk, b'S' as u32);
    }

    #[test]
    fn parsing_is_case_and_alias_insensitive() {
        assert_eq!(parse("win+shift+s").unwrap(), parse("Win+Shift+S").unwrap());
        assert_eq!(parse("ctrl+alt+a").unwrap(), parse("Control+Alt+A").unwrap());
    }

    #[test]
    fn parses_function_and_named_keys() {
        assert_eq!(parse("Ctrl+F12").unwrap().vk, 0x7B);
        assert_eq!(parse("Alt+PrintScreen").unwrap().vk, 0x2C);
    }

    #[test]
    fn rejects_malformed_specs() {
        // 수식키 없음 / 일반 키 없음 / 일반 키 두 개
        assert!(parse("S").is_err());
        assert!(parse("Win+Shift").is_err());
        assert!(parse("Win+A+B").is_err());
        assert!(parse("Win+Shift+Nope").is_err());
    }
}

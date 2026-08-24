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
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
};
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

/// 마지막으로 삼킨 keydown의 시각(`KBDLLHOOKSTRUCT::time`, 밀리초).
/// 자동 반복과 "새로 누름"을 구분하는 데 쓴다.
static LAST_KEYDOWN_MS: AtomicU32 = AtomicU32::new(0);

/// 훅이 직접 따라가는 수식키 상태.
///
/// `GetAsyncKeyState`는 물리 키보드 기준이라 키 리매퍼나 원격 입력이 보낸 수식키를
/// 놓칠 때가 있다. 훅으로 흘러온 이벤트를 그대로 세어 두고 보조 판정에 쓴다.
static TRACKED_MODS: AtomicU8 = AtomicU8::new(0);

/// 이 간격(밀리초) 안에 다시 들어온 같은 키의 keydown은 자동 반복으로 본다.
///
/// 자동 반복은 보통 30~40ms 간격이라 넉넉히 덮이고, 사람이 의도적으로 두 번 누르는
/// 간격보다는 짧다. 이 값이 있어야 keyup을 놓쳐 빗장이 걸린 채로 남아도
/// 다음 입력이 되살아난다.
const REPEAT_WINDOW_MS: u32 = 400;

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
    // 조합이 바뀌면 이전 키에 걸어 둔 빗장은 의미가 없다. 남겨 두면 다음 입력이 씹힌다.
    SWALLOWED_KEYDOWN.store(false, Ordering::Relaxed);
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

/// 훅으로 지나가는 수식키 keydown/keyup을 그대로 따라간다.
///
/// 좌/우 키를 따로 세지 않고 한 비트로 합친다. 한쪽을 뗐는데 다른 쪽이 눌려 있으면
/// 비트가 일찍 꺼질 수 있지만, 판정은 `GetAsyncKeyState` 쪽과 둘 중 하나만 맞으면
/// 되므로 실제로 문제가 되지 않는다.
fn track_modifier(vk: u32, down: bool) {
    let bit = match vk {
        0x5B | 0x5C => MOD_WIN,           // VK_LWIN / VK_RWIN
        0x11 | 0xA2 | 0xA3 => MOD_CTRL,   // VK_CONTROL / VK_LCONTROL / VK_RCONTROL
        0x12 | 0xA4 | 0xA5 => MOD_ALT,    // VK_MENU / VK_LMENU / VK_RMENU
        0x10 | 0xA0 | 0xA1 => MOD_SHIFT,  // VK_SHIFT / VK_LSHIFT / VK_RSHIFT
        _ => return,
    };
    let mods = TRACKED_MODS.load(Ordering::Relaxed);
    let next = if down { mods | bit } else { mods & !bit };
    TRACKED_MODS.store(next, Ordering::Relaxed);
}

/// 지금 눌린 수식키가 핫키 조합과 정확히 일치하는지.
///
/// 두 출처 중 하나만 맞아도 통과시킨다. 어느 쪽도 단독으로는 완전하지 않기 때문이다 —
/// `GetAsyncKeyState`는 합성 입력을 놓치고, 훅 추적은 훅을 걸기 전부터 눌려 있던
/// 키를 모른다.
fn mods_match(wanted: u8) -> bool {
    current_mods() == wanted || TRACKED_MODS.load(Ordering::Relaxed) == wanted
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

    if is_down || is_up {
        track_modifier(kb.vkCode, is_down);
    }

    // 삼킨 keydown의 짝 keyup을 놓치는 일이 실제로 있다 — 훅 콜백이
    // LowLevelHooksTimeout을 넘겨 그 이벤트만 건너뛰거나, 잠금 화면·UAC 같은
    // 보안 데스크톱으로 전환되거나, 오버레이가 뜨는 사이 세션이 바뀔 때다.
    // 그러면 빗장이 걸린 채로 남아 다음 입력이 통째로 무시되고,
    // 사용자에게는 "두 번 눌러야 한 번 먹는" 증상으로 보인다.
    // 키가 실제로 떼어져 있고 반복 간격도 지났으면 여기서 풀어 준다.
    if SWALLOWED_KEYDOWN.load(Ordering::Relaxed)
        && kb.time.wrapping_sub(LAST_KEYDOWN_MS.load(Ordering::Relaxed)) > REPEAT_WINDOW_MS
        && !key_down(VIRTUAL_KEY(target_vk as u16))
    {
        SWALLOWED_KEYDOWN.store(false, Ordering::Relaxed);
    }

    if target_vk != 0 && kb.vkCode == target_vk {
        if is_down && mods_match(HOTKEY_MODS.load(Ordering::Relaxed)) {
            let now = kb.time;
            let was_held = SWALLOWED_KEYDOWN.swap(true, Ordering::Relaxed);
            let previous = LAST_KEYDOWN_MS.swap(now, Ordering::Relaxed);
            // 키를 누르고 있으면 keydown이 반복해서 오므로 반복분은 흘려보낸다.
            // 빗장만 보고 판단하면 위 상태가 남아 있을 때 멀쩡한 입력까지 버리게 되므로,
            // 시간 간격까지 함께 본다.
            let auto_repeat = was_held && now.wrapping_sub(previous) < REPEAT_WINDOW_MS;
            if !auto_repeat {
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

        // 저수준 훅 콜백이 LowLevelHooksTimeout(기본 300ms) 안에 돌아오지 못하면
        // Windows가 그 이벤트에 대해 훅을 건너뛴다 — 키가 씹히는 직접적인 원인이다.
        // 이 스레드는 훅 콜백 말고는 하는 일이 없으니 우선순위를 올려 둔다.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);

        let mut msg = MSG::default();
        loop {
            // 0은 WM_QUIT, -1은 오류. `as_bool()`은 -1도 참으로 보기 때문에 직접 비교한다.
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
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

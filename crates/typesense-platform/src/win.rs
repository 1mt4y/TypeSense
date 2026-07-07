//! Windows implementation of the input hook and text injector.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};

use tracing::{debug, error, info};
use typesense_core::{Action, InputEvent};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, GetKeyboardState, SendInput, ToUnicodeEx, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT,
    VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    EVENT_OBJECT_FOCUS, EVENT_SYSTEM_FOREGROUND, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG,
    WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_KEYDOWN, WM_QUIT,
    WM_SYSKEYDOWN,
};

use crate::{SharedController, INJECT_SIGNATURE};

thread_local! {
    /// The controller for the input thread, set by [`run`] before hooks install.
    static CONTROLLER: RefCell<Option<SharedController>> = const { RefCell::new(None) };
}

/// Input-thread id, so [`stop`] can post `WM_QUIT` to the message loop.
static INPUT_THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// Install the hooks on the current thread and pump messages until [`stop`] is
/// called (or `WM_QUIT` arrives). Blocks. Must be run on a dedicated thread.
pub fn run(controller: SharedController) -> anyhow::Result<()> {
    CONTROLLER.with(|c| *c.borrow_mut() = Some(controller));
    INPUT_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);

    let kb_hook = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)
            .map_err(|e| anyhow::anyhow!("SetWindowsHookExW failed: {e}"))?
    };
    info!("low-level keyboard hook installed");

    // Foreground/focus changes → invalidate the shadow buffer and refresh the
    // active app for per-app rules. Skips our own process's events.
    let win_hook: HWINEVENTHOOK = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_FOCUS,
            None,
            Some(winevent_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    // Standard Win32 message loop; required to keep the hooks alive.
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        let _ = UnhookWindowsHookEx(kb_hook);
        if !win_hook.is_invalid() {
            let _ = UnhookWinEvent(win_hook);
        }
    }
    info!("input thread stopped, hooks removed");
    Ok(())
}

/// Ask the input thread to exit its message loop.
pub fn stop() {
    let tid = INPUT_THREAD_ID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// The low-level keyboard hook callback. Runs on the input thread for every
/// keystroke system-wide; must be fast and must ignore our own injected events.
unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        // Ignore the events we synthesized ourselves.
        let ours = kb.dwExtraInfo == INJECT_SIGNATURE;
        let is_keydown = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
        if !ours && is_keydown {
            if let Some(ev) = translate(kb) {
                let action = CONTROLLER.with(|c| {
                    c.borrow()
                        .as_ref()
                        .and_then(|ctrl| ctrl.lock().on_event(ev))
                });
                if let Some(action) = action {
                    inject(&action);
                    return LRESULT(1); // swallow the triggering key; we re-emit it
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// The WinEvent callback for foreground/focus changes.
unsafe extern "system" fn winevent_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _idobject: i32,
    _idchild: i32,
    _thread: u32,
    _time: u32,
) {
    let exe = foreground_exe();
    CONTROLLER.with(|c| {
        if let Some(ctrl) = c.borrow().as_ref() {
            let mut ctrl = ctrl.lock();
            ctrl.set_active_app(exe);
            ctrl.on_event(InputEvent::FocusChanged);
        }
    });
}

/// Translate a raw key event into a high-level [`InputEvent`], or `None` to let
/// the key pass through untouched.
fn translate(kb: &KBDLLHOOKSTRUCT) -> Option<InputEvent> {
    let vk = VIRTUAL_KEY(kb.vkCode as u16);

    // Modifier chords (Ctrl/Alt/Win + key) are commands, not text: invalidate.
    if modifier_down(VK_CONTROL)
        || modifier_down(VK_MENU)
        || modifier_down(VK_LWIN)
        || modifier_down(VK_RWIN)
    {
        return Some(InputEvent::Chord);
    }

    match vk {
        VK_BACK => Some(InputEvent::Backspace),
        VK_SPACE => Some(InputEvent::WordBreak(' ')),
        VK_RETURN => Some(InputEvent::WordBreak('\n')),
        VK_TAB => Some(InputEvent::WordBreak('\t')),
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT
        | VK_INSERT | VK_DELETE | VK_ESCAPE => Some(InputEvent::Navigation),
        _ => translate_char(kb.vkCode, kb.scanCode).map(classify_char),
    }
}

/// Classify a produced character: word characters extend the current word;
/// everything else ends it (and is re-emitted as the delimiter).
fn classify_char(c: char) -> InputEvent {
    if c.is_alphabetic() || c == '\'' || c == '\u{2019}' || c == '-' || c.is_ascii_digit() {
        InputEvent::Char(c)
    } else {
        InputEvent::WordBreak(c)
    }
}

/// Whether a modifier virtual key is currently down (high bit of async state).
fn modifier_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

/// Convert a virtual key + scan code to the Unicode character it would produce
/// under the current layout, honoring Shift/CapsLock. Returns `None` for keys
/// that produce no character (function keys, lone modifiers) or dead keys.
fn translate_char(vk: u32, scan: u32) -> Option<char> {
    let mut state = [0u8; 256];
    if unsafe { GetKeyboardState(&mut state) }.is_err() {
        return None;
    }
    let layout = unsafe { GetKeyboardLayout(0) };
    let mut buf = [0u16; 8];
    // NOTE: ToUnicodeEx mutates the kernel dead-key buffer. On the US layout
    // (the target) there are no dead keys, so this is a non-issue; on dead-key
    // layouts a more elaborate save/restore would be needed.
    let n = unsafe { ToUnicodeEx(vk, scan, &state, &mut buf, 0, layout) };
    if n <= 0 {
        return None; // no translation, or a dead key (-1)
    }
    char::from_u32(buf[0] as u32)
}

/// Inject an [`Action`] from outside the hook callback (e.g. the daemon thread
/// applying an async Mode-2 refinement). `SendInput` is thread-agnostic and our
/// events are tagged, so the hook ignores them.
pub fn apply_action(action: &Action) {
    inject(action);
}

/// Perform an [`Action`]: emit backspaces, then the corrected body, then the
/// delimiter — sending Space/Tab/Enter as real virtual keys (so e.g. Enter
/// actually "sends" in chat apps) and everything else as Unicode.
fn inject(action: &Action) {
    let mut inputs: Vec<INPUT> =
        Vec::with_capacity(action.backspaces * 2 + action.insert.len() * 2 + 2);

    for _ in 0..action.backspaces {
        inputs.push(key_vk(VK_BACK, false));
        inputs.push(key_vk(VK_BACK, true));
    }

    // Split a trailing whitespace delimiter off so it can be a real keypress.
    let (body, delim_vk) = match action.insert.chars().last() {
        Some(' ') => (&action.insert[..action.insert.len() - 1], Some(VK_SPACE)),
        Some('\t') => (&action.insert[..action.insert.len() - 1], Some(VK_TAB)),
        Some('\n') | Some('\r') => (&action.insert[..action.insert.len() - 1], Some(VK_RETURN)),
        _ => (action.insert.as_str(), None),
    };

    for unit in body.encode_utf16() {
        inputs.push(key_unicode(unit, false));
        inputs.push(key_unicode(unit, true));
    }
    if let Some(vk) = delim_vk {
        inputs.push(key_vk(vk, false));
        inputs.push(key_vk(vk, true));
    }

    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        error!(
            "SendInput injected {sent}/{} events (input may have been blocked)",
            inputs.len()
        );
    } else {
        debug!(
            "injected {} backspaces + '{}'",
            action.backspaces, action.insert
        );
    }
}

/// Build a keyboard INPUT for a virtual key press/release, tagged as ours.
fn key_vk(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let flags = if up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECT_SIGNATURE,
            },
        },
    }
}

/// Build a keyboard INPUT that types a UTF-16 code unit, tagged as ours.
fn key_unicode(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECT_SIGNATURE,
            },
        },
    }
}

/// The executable base name of the foreground window's process, e.g.
/// `"discord.exe"`, or `None` if it can't be determined.
fn foreground_exe() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let mut size = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        full.rsplit(['\\', '/']).next().map(|s| s.to_string())
    }
}

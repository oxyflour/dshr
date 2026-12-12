use std::cell::Cell;

use gpui::{Modifiers, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_PROCESSKEY, VK_RMENU, VK_SHIFT},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    },
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    WM_KEYDOWN, WM_KEYUP, WM_NCDESTROY, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use super::KeyboardKey;

#[derive(Clone, Copy)]
struct PhysicalInput {
    scan: u16,
    virtual_key: u16,
    shift: bool,
    right_alt_with_control: bool,
}

thread_local! {
    static CURRENT: Cell<Option<PhysicalInput>> = const { Cell::new(None) };
}

pub(in crate::conversation::react_workspace) fn attach(window: &Window) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return false;
    };
    unsafe { SetWindowSubclass(HWND(raw.hwnd.get() as _), Some(key_message), 0, 0).as_bool() }
}

// The physical key is available only while GPUI handles this window's native
// message. GPUI still owns dispatch, text input, and IME arbitration.
unsafe extern "system" fn key_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(key_message), id) };
    }
    if !matches!(message, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP) {
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }
    let previous = CURRENT.replace(Some(PhysicalInput {
        scan: ((lparam.0 >> 16) & 0x1ff) as u16,
        virtual_key: wparam.0 as u16,
        shift: unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0,
        right_alt_with_control: unsafe { GetKeyState(VK_RMENU.0.into()) } < 0
            && unsafe { GetKeyState(VK_CONTROL.0.into()) } < 0,
    }));
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    CURRENT.set(previous);
    result
}

pub(super) fn with_physical_key(mut key: KeyboardKey, original: Modifiers) -> KeyboardKey {
    let Some(input) = CURRENT.get() else {
        return key;
    };
    key.code = physical_code(input.scan, input.virtual_key);
    key.modifiers.shift = input.shift;
    // GPUI removes the synthetic Control and Alt modifiers on AltGr layouts.
    key.alt_graph = input.right_alt_with_control && !original.control && !original.alt;
    key.composing = input.virtual_key == VK_PROCESSKEY.0;
    key
}

fn physical_code(scan: u16, virtual_key: u16) -> String {
    // Windows exposes set-1 make codes with an extra bit for extended keys.
    // These ranges describe keyboard positions independent of the current layout.
    if (0x70..=0x87).contains(&virtual_key) {
        return format!("F{}", virtual_key - 0x70 + 1);
    }
    if let Some(letter) = [
        (0x10, b"QWERTYUIOP".as_slice()),
        (0x1e, b"ASDFGHJKL".as_slice()),
        (0x2c, b"ZXCVBNM".as_slice()),
    ]
    .into_iter()
    .find_map(|(start, row)| {
        scan.checked_sub(start)
            .and_then(|index| row.get(index as usize))
    }) {
        return format!("Key{}", char::from(*letter));
    }
    if (0x02..=0x0b).contains(&scan) {
        return format!("Digit{}", (scan - 1) % 10);
    }
    match scan {
        0x01 => "Escape",
        0x0c => "Minus",
        0x0d => "Equal",
        0x0e => "Backspace",
        0x0f => "Tab",
        0x1a => "BracketLeft",
        0x1b => "BracketRight",
        0x1c => "Enter",
        0x27 => "Semicolon",
        0x28 => "Quote",
        0x29 => "Backquote",
        0x2b => "Backslash",
        0x33 => "Comma",
        0x34 => "Period",
        0x35 => "Slash",
        0x39 => "Space",
        0x148 => "ArrowUp",
        0x150 => "ArrowDown",
        0x14b => "ArrowLeft",
        0x14d => "ArrowRight",
        0x153 => "Delete",
        _ => "Unidentified",
    }
    .to_owned()
}

#[cfg(test)]
#[test]
fn distinguishes_physical_positions_from_printed_keys() {
    assert_eq!(physical_code(0x10, b'A'.into()), "KeyQ");
    assert_eq!(physical_code(0x35, b'M'.into()), "Slash");
    assert_eq!(physical_code(0x0b, b'0'.into()), "Digit0");
    assert_eq!(physical_code(0x148, 0x26), "ArrowUp");
    assert_eq!(physical_code(0x135, 0x6f), "Unidentified");
}

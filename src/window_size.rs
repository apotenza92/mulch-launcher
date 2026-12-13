//! Lightly snap a dragged side to whole columns, in logical pixels.
use mulch_launcher::layout::snap_width;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, WM_SIZING, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT,
};

pub fn install(hwnd: isize, margins: f32) {
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as _), Some(subclass_proc), 1, margins.to_bits() as usize);
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    margins: usize,
) -> LRESULT {
    let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    let edge = wparam.0 as u32;
    if msg != WM_SIZING || matches!(edge, WMSZ_TOP | WMSZ_BOTTOM) || unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 {
        return result;
    }
    let rect = unsafe { &mut *(lparam.0 as *mut RECT) };
    let frame = frame_width(hwnd);
    let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.;
    let content = (rect.right - rect.left - frame) as f32 / scale;
    let fit = snap_width(content, f32::from_bits(margins as u32));
    if fit == content {
        return result;
    }
    let width = (fit * scale).round() as i32 + frame;
    if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
        rect.left = rect.right - width;
    } else {
        rect.right = rect.left + width;
    }
    LRESULT(1)
}

fn rect(hwnd: HWND, client: bool) -> RECT {
    let mut rect = RECT::default();
    unsafe {
        let _ = if client { GetClientRect(hwnd, &mut rect) } else { GetWindowRect(hwnd, &mut rect) };
    }
    rect
}

/// Width of the window's frame (zero or close to it with our own title bar).
fn frame_width(hwnd: HWND) -> i32 {
    let (window, client) = (rect(hwnd, false), rect(hwnd, true));
    ((window.right - window.left) - (client.right - client.left)).max(0)
}

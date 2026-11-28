//! Windows: the owner can change only the height of the main window. Its
//! layout has the width of the sharing popover of SAM.
//!
//! GPUI gives Windows only a minimum size (its answer to `WM_GETMINMAXINFO`
//! with `window_min_size`), and has no option for a maximum size. Thus a
//! subclass of the window procedure of GPUI changes two answers after GPUI:
//!
//! - `WM_GETMINMAXINFO`: the maximum width is the minimum width. Windows then
//!   keeps the width at each resize, also at a snap to an edge of the screen.
//! - `WM_NCHITTEST`: the left and the right edge are a border without a
//!   resize, and each corner resizes only the height. Thus the pointer shows
//!   no resize cursor for the width.
//!
//! The window also loses its maximize box (`WS_MAXIMIZEBOX`), because a
//! maximize changes the width. Without it, Windows does not maximize at a
//! double click on the title bar, at Windows + Up arrow, at a drag to the top
//! of the screen, and in the window menu.

#![allow(
    unsafe_code,
    reason = "the Win32 functions of a subclass have no safe interface"
)]

use std::ffi::c_void;

use gpui_kit::{AnyWindowHandle, App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, HTBORDER, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT,
    HTTOP, HTTOPLEFT, HTTOPRIGHT, MINMAXINFO, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WM_GETMINMAXINFO, WM_NCDESTROY,
    WM_NCHITTEST, WS_MAXIMIZEBOX,
};

/// Identifies the subclass of this module on the window
const SUBCLASS_ID: usize = 1;

/// Call it once after the window opened. The window needs a
/// `window_min_size`: without it, GPUI gives Windows no minimum width.
pub fn keep_width(window: AnyWindowHandle, cx: &mut App) {
    let Some(handle) = window
        .update(cx, |_, window, _| find_handle(window))
        .ok()
        .flatten()
    else {
        tracing::warn!("the main window has no Win32 handle, thus its width can change");
        return;
    };

    // SAFETY: the window of the handle exists. At `WM_NCDESTROY`, the last
    // message of the window, the procedure removes the subclass.
    // `subclass_procedure` has the signature of `SUBCLASSPROC`.
    let is_subclassed =
        unsafe { SetWindowSubclass(handle, Some(subclass_procedure), SUBCLASS_ID, 0) }.as_bool();
    if !is_subclassed {
        tracing::warn!("the main window got no subclass, thus its width can change");
        return;
    }
    remove_maximize_box(handle);
}

fn find_handle(window: &Window) -> Option<HWND> {
    // `Window` also has a method `window_handle` of GPUI
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

fn remove_maximize_box(handle: HWND) {
    // SAFETY: the window of the handle exists (see `keep_width`)
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_STYLE);
        SetWindowLongPtrW(handle, GWL_STYLE, style & !(WS_MAXIMIZEBOX.0 as isize));
    }
    // Windows uses a changed style only after this call
    let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    // SAFETY: the window of the handle exists (see `keep_width`)
    if let Err(error) = unsafe { SetWindowPos(handle, None, 0, 0, 0, 0, flags) } {
        tracing::warn!(%error, "the frame of the main window did not change");
    }
}

/// The left and the right edge do not resize, and each corner resizes only
/// the height
fn remove_width_resize(hit_test: LRESULT) -> LRESULT {
    let area = match u32::try_from(hit_test.0) {
        Ok(HTLEFT | HTRIGHT) => HTBORDER,
        Ok(HTTOPLEFT | HTTOPRIGHT) => HTTOP,
        Ok(HTBOTTOMLEFT | HTBOTTOMRIGHT) => HTBOTTOM,
        _ => return hit_test,
    };
    LRESULT(area as isize)
}

/// Windows calls it before the window procedure of GPUI. `DefSubclassProc`
/// calls the window procedure of GPUI.
unsafe extern "system" fn subclass_procedure(
    handle: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    _reference_data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        // SAFETY: the subclass of this module is on the window. Windows
        // requires its removal before the window is destroyed.
        let is_removed =
            unsafe { RemoveWindowSubclass(handle, Some(subclass_procedure), SUBCLASS_ID) };
        if !is_removed.as_bool() {
            tracing::warn!("the subclass of the main window was not removed");
        }
    }

    // SAFETY: the values are the values of the message of the window
    let result = unsafe { DefSubclassProc(handle, message, wparam, lparam) };
    match message {
        WM_GETMINMAXINFO => {
            // SAFETY: for this message, `lparam` points to the `MINMAXINFO`
            // of the window. GPUI wrote the minimum size into it.
            let limits = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            limits.ptMaxTrackSize.x = limits.ptMinTrackSize.x;
            result
        }
        WM_NCHITTEST => remove_width_resize(result),
        _ => result,
    }
}

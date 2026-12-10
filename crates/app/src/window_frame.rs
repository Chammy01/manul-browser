//! Native resize hit tests for the frameless Slint browser windows.

use std::rc::Rc;

use crate::vault::{Vault, lock_on_window_message};
use manul_ui::{AppWindow, Motion};
use slint::ComponentHandle;

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    },
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
            HTTOPLEFT, HTTOPRIGHT, IsZoomed, SIZE_MINIMIZED, SPI_GETCLIENTAREAANIMATION,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW, WM_NCDESTROY, WM_NCHITTEST,
            WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_SIZE, WM_WTSSESSION_CHANGE,
        },
    },
};

const SUBCLASS_ID: usize = 1;

pub(crate) fn reduced_motion() -> bool {
    let mut enabled = windows::core::BOOL(1);
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
    };
    !enabled.as_bool()
}

pub(crate) fn install<F: Fn() + 'static>(
    hwnd: HWND,
    window: &AppWindow,
    vault: Rc<dyn Vault>,
    resized: F,
) -> std::io::Result<()> {
    window.global::<Motion>().set_reduced(reduced_motion());
    let window = window.as_weak();
    install_subclass(hwnd, move |message, wparam| {
        if message == WM_WTSSESSION_CHANGE || message == WM_POWERBROADCAST {
            lock_on_window_message(&*vault, message, wparam);
        } else if message == WM_SETTINGCHANGE {
            if let Some(window) = window.upgrade() {
                window.global::<Motion>().set_reduced(reduced_motion());
            }
        } else {
            resized();
        }
    })
}

fn install_subclass<F: Fn(u32, usize) + 'static>(hwnd: HWND, resized: F) -> std::io::Result<()> {
    // winit already keeps WS_THICKFRAME for resizable undecorated windows
    // and makes their frame part of the client area via WM_NCCALCSIZE.
    let callback = Rc::into_raw(Rc::new(resized));
    if unsafe { SetWindowSubclass(hwnd, Some(subclass::<F>), SUBCLASS_ID, callback as usize) }
        .as_bool()
    {
        // Best effort: without it the idle lock still applies.
        let _ = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) };
        Ok(())
    } else {
        drop(unsafe { Rc::from_raw(callback) });
        Err(std::io::Error::other(
            "could not install browser window resize hit tests",
        ))
    }
}

/// Shared by the hit test and WebView bounds so the child cannot cover the
/// parent HWND's resize band. Both use physical pixels.
pub(crate) fn resize_inset(hwnd: HWND) -> u32 {
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            0
        } else {
            ((6 * GetDpiForWindow(hwnd) + 48) / 96).max(1)
        }
    }
}

unsafe extern "system" fn subclass<F: Fn(u32, usize) + 'static>(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // The installed subclass owns one strong reference until WM_NCDESTROY.
    let callback = data as *const F;
    if message == WM_NCHITTEST {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
            // The packed screen coordinates are signed on multi-monitor desktops.
            let x = i32::from(lparam.0 as i16);
            let y = i32::from((lparam.0 >> 16) as i16);
            return LRESULT(hit_test(rect, x, y, resize_inset(hwnd) as i32) as isize);
        }
    } else if message == WM_NCDESTROY {
        let _ = unsafe { WTSUnRegisterSessionNotification(hwnd) };
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(subclass::<F>), id) };
        drop(unsafe { Rc::from_raw(callback) });
    } else if message == WM_SETTINGCHANGE
        || message == WM_WTSSESSION_CHANGE
        || message == WM_POWERBROADCAST
        || (message == WM_SIZE && wparam.0 != SIZE_MINIMIZED as usize)
    {
        // Keep the callback alive if forwarding this message destroys the HWND.
        let resized = unsafe {
            Rc::increment_strong_count(callback);
            Rc::from_raw(callback)
        };
        let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        resized(message, wparam.0);
        return result;
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn hit_test(rect: RECT, x: i32, y: i32, inset: i32) -> u32 {
    let left = x < rect.left + inset;
    let right = x >= rect.right - inset;
    let top = y < rect.top + inset;
    let bottom = y >= rect.bottom - inset;
    match (left, right, top, bottom) {
        _ if inset == 0 => HTCLIENT,
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_tests_all_edges_and_corners_on_a_negative_origin_monitor() {
        let rect = RECT {
            left: -600,
            top: -360,
            right: -20,
            bottom: 0,
        };
        for (x, y, expected) in [
            (-595, -355, HTTOPLEFT),
            (-300, -355, HTTOP),
            (-26, -355, HTTOPRIGHT),
            (-26, -180, HTRIGHT),
            (-26, -6, HTBOTTOMRIGHT),
            (-300, -6, HTBOTTOM),
            (-595, -6, HTBOTTOMLEFT),
            (-595, -180, HTLEFT),
            (-594, -354, HTCLIENT),
            (-27, -7, HTCLIENT),
        ] {
            assert_eq!(hit_test(rect, x, y, 6), expected, "({x}, {y})");
            assert_eq!(hit_test(rect, x, y, 0), HTCLIENT, "({x}, {y})");
        }
    }
}

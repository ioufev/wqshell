//! Main-window notification icon. All callbacks run on the Win32 UI thread.
use gpui_kit::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, ptr::null};
use tokio::sync::oneshot;
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

const TRAY: u32 = WM_APP + 0x517;
const ID: usize = 1;
thread_local! {
    static EXIT: Cell<Option<oneshot::Sender<()>>> = const { Cell::new(None) };
    static RESTART: u32 = unsafe { RegisterWindowMessageW(windows_sys::w!("TaskbarCreated")) };
}

fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID as u32,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY,
        // Resource 1 is embedded by build.rs. LoadIcon returns a shared icon.
        hIcon: unsafe { LoadIconW(GetModuleHandleW(null()), 1usize as _) },
        ..Default::default()
    };
    for (slot, c) in data.szTip.iter_mut().zip("wqshell".encode_utf16()) {
        *slot = c;
    }
    data
}

pub fn hide(window: &Window, cx: &mut App) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return false;
    };
    let hwnd = raw.hwnd.get() as HWND;
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return true;
        }
        let data = icon(hwnd);
        if data.hIcon.is_null()
            || RESTART.with(|msg| *msg == 0)
            || SetWindowSubclass(hwnd, Some(callback), ID, 0) == 0
        {
            return false;
        }
        if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
            RemoveWindowSubclass(hwnd, Some(callback), ID);
            return false;
        }
        let (tx, rx) = oneshot::channel();
        EXIT.with(|sender| sender.set(Some(tx)));
        cx.spawn(async move |cx| {
            if rx.await.is_ok() {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        // Avoid re-entering GPUI while it is processing WM_CLOSE.
        if ShowWindowAsync(hwnd, SW_HIDE) == 0 {
            finish(hwnd, false);
            return false;
        }
    }
    true
}

fn finish(hwnd: HWND, restore: bool) {
    unsafe {
        RemoveWindowSubclass(hwnd, Some(callback), ID);
        Shell_NotifyIconW(NIM_DELETE, &icon(hwnd));
        EXIT.with(|sender| sender.set(None));
        if restore {
            ShowWindow(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(hwnd);
        }
    }
}

fn menu(hwnd: HWND) -> u32 {
    unsafe {
        let popup = CreatePopupMenu();
        if popup.is_null() {
            return 1;
        }
        for (id, label) in [
            (1, rust_i18n::t!("Restore window")),
            (2, rust_i18n::t!("Quit wqshell")),
        ] {
            let text: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            AppendMenuW(popup, MF_STRING, id, text.as_ptr());
        }
        let mut pos = POINT::default();
        GetCursorPos(&mut pos);
        SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(
            popup,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pos.x,
            pos.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(popup);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        choice as u32
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == TRAY && w == ID {
        match l as u32 {
            WM_LBUTTONUP => finish(hwnd, true),
            WM_RBUTTONUP => match menu(hwnd) {
                1 => finish(hwnd, true),
                2 => EXIT.with(|sender| {
                    if let Some(tx) = sender.take() {
                        finish(hwnd, false);
                        let _ = tx.send(());
                    }
                }),
                _ => {}
            },
            _ => {}
        }
        return 0;
    }
    if msg == WM_NCDESTROY {
        finish(hwnd, false);
    } else if RESTART.with(|restart| msg == *restart)
        && unsafe { Shell_NotifyIconW(NIM_ADD, &icon(hwnd)) } == 0
    {
        finish(hwnd, true);
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

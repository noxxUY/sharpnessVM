//! The icon as Windows shows it, with a menu of our own.

use i18n::app::tr;
use std::cell::RefCell;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICONDATAW,
    NOTIFYICONDATAW_0, NOTIFYICON_VERSION_4, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::{Watch, open_app, stop, tip_for, warning};
use crate::client::Info;

const CALLBACK: u32 = WM_APP + 1;
const TIMER: usize = 1;
const OPEN: usize = 1;
const STOP_ALL: usize = 2;
/// Menu entries of the VM number `i`: `FIRST + 2 * i` shows it, the next one stops it.
const FIRST: usize = 100;

#[derive(Default)]
struct Tray {
    watch: Watch,
    tip: String,
    taskbar_created: u32,
}

thread_local! {
    static TRAY: RefCell<Tray> = RefCell::default();
}

fn copy_text(dst: &mut [u16], text: &str) {
    let room = dst.len() - 1;
    dst.fill(0);
    dst.iter_mut().zip(text.encode_utf16().take(room)).for_each(|(d, c)| *d = c);
}

fn icon_data(hwnd: HWND, tip: &str) -> NOTIFYICONDATAW {
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: CALLBACK,
        hIcon: unsafe { GetModuleHandleW(None).and_then(|m| LoadIconW(Some(m.into()), PCWSTR(1 as _))) }.unwrap_or_default(),
        ..Default::default()
    };
    copy_text(&mut d.szTip, tip);
    d
}

fn add_icon(hwnd: HWND, tip: &str) {
    let mut d = icon_data(hwnd, tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &d);
        d.Anonymous = NOTIFYICONDATAW_0 { uVersion: NOTIFYICON_VERSION_4 };
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
}

fn balloon(hwnd: HWND, tip: &str, title: &str, text: &str) {
    let mut d = icon_data(hwnd, tip);
    d.uFlags |= NIF_INFO;
    d.dwInfoFlags = NIIF_INFO;
    copy_text(&mut d.szInfoTitle, title);
    copy_text(&mut d.szInfo, text);
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// Every second: which VMs are on, and whether anybody still shows them.
fn tick(hwnd: HWND) {
    TRAY.with_borrow_mut(|t| {
        let Some(seen) = t.watch.look() else {
            let _ = unsafe { DestroyWindow(hwnd) };
            return;
        };
        if seen.tip != t.tip {
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &icon_data(hwnd, &seen.tip)) };
            t.tip = seen.tip;
        }
        if let Some((title, text)) = seen.note {
            balloon(hwnd, &t.tip, title, &text);
        }
    });
}

fn confirm_stop(hwnd: HWND, vms: &[Info]) {
    let Some(text) = warning(vms) else { return };
    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND;
    if unsafe { MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("SharpnessVM"), style) } != IDYES {
        return;
    }
    stop(vms);
}

fn menu(hwnd: HWND) -> Result<()> {
    let vms = TRAY.with_borrow(|t| t.watch.sorted());
    let choice = unsafe {
        let menu = CreatePopupMenu()?;
        for (i, vm) in vms.iter().enumerate() {
            let sub = CreatePopupMenu()?;
            AppendMenuW(sub, MF_STRING, FIRST + 2 * i, &HSTRING::from(tr("Mostrar")))?;
            AppendMenuW(sub, MF_STRING, FIRST + 2 * i + 1, &HSTRING::from(tr("Detener…")))?;
            // "&" would underline the next letter.
            AppendMenuW(menu, MF_POPUP, sub.0 as usize, &HSTRING::from(vm.name.replace('&', "&&")))?;
        }
        if !vms.is_empty() {
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        }
        AppendMenuW(menu, MF_STRING, OPEN, &HSTRING::from(tr("Abrir SharpnessVM")))?;
        if vms.len() > 1 {
            AppendMenuW(menu, MF_STRING, STOP_ALL, &HSTRING::from(tr("Detener todas…")))?;
        }
        let _ = SetMenuDefaultItem(menu, OPEN as u32, 0);
        let mut at = POINT::default();
        GetCursorPos(&mut at)?;
        // Without this the menu stays open when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        choice
    };
    match choice {
        0 => {}
        OPEN => open_app(vms.first(), false),
        STOP_ALL => confirm_stop(hwnd, &vms),
        n => {
            if let Some(vm) = vms.get((n - FIRST) / 2) {
                if (n - FIRST) % 2 == 0 { open_app(Some(vm), true) } else { confirm_stop(hwnd, std::slice::from_ref(vm)) }
            }
        }
    }
    Ok(())
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => tick(hwnd),
        CALLBACK => match lp.0 as u32 & 0xFFFF {
            WM_CONTEXTMENU => {
                if let Err(e) = menu(hwnd) {
                    log::error!("tray menu: {e:#}");
                }
            }
            NIN_SELECT => {
                let vms = TRAY.with_borrow(|t| t.watch.sorted());
                open_app(vms.first(), vms.len() == 1);
            }
            _ => {}
        },
        WM_DESTROY => unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd, ""));
            PostQuitMessage(0);
        },
        // Explorer restarted: it forgot every icon.
        m if TRAY.with_borrow(|t| t.taskbar_created == m && m != 0) => add_icon(hwnd, &TRAY.with_borrow(|t| t.tip.clone())),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Shows the icon until no VM is on. Returns at once if another process shows it.
pub fn run() -> Result<()> {
    unsafe {
        let _only_one = CreateMutexW(None, false, w!("Local\\SharpnessVM-tray"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(window), hInstance: module.into(), lpszClassName: w!("SharpnessVMTray"), ..Default::default() };
        RegisterClassW(&class);
        // Not a message-only window: those do not hear that Explorer restarted.
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class.lpszClassName, w!("SharpnessVM"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)
            .context("tray window")?;
        TRAY.with_borrow_mut(|t| {
            t.taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            t.tip = tip_for(&[]);
        });
        add_icon(hwnd, "SharpnessVM");
        SetTimer(Some(hwnd), TIMER, 1000, None);
        tick(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod studio;
mod theme;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use gpui::{
    App, AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_ce_elements::editable_text::actions::{DEFAULT_INPUT_CONTEXT, default_bindings};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
};
use windows::core::PCWSTR;

fn main() {
    if !primary_instance() {
        focus_existing();
        return;
    }
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.bind_keys(default_bindings().as_keybindings(Some(DEFAULT_INPUT_CONTEXT)));
            let bounds = Bounds::centered(None, size(px(1460.), px(900.)), cx);
            cx.open_window(
                WindowOptions::default()
                    .window_bounds(WindowBounds::Windowed(bounds))
                    .window_min_size(size(px(900.), px(600.)))
                    .titlebar(Some(
                        TitlebarOptions::default()
                            .title(gpui::SharedString::from("Comet 串口工作台"))
                            .appears_transparent(true),
                    )),
                |_window, cx| cx.new(studio::Studio::new),
            )
            .unwrap();
            cx.activate(true);
        });
}

fn primary_instance() -> bool {
    let name = wide("Local\\CometSerialStudio");
    let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
    match handle {
        Ok(handle) => {
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already {
                unsafe { let _ = CloseHandle(handle); }
                false
            } else {
                std::mem::forget(handle);
                true
            }
        }
        Err(_) => true,
    }
}

fn focus_existing() {
    let title = wide("Comet 串口工作台");
    unsafe {
        let window = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr()));
        if let Ok(window) = window {
            let _ = ShowWindow(window, SW_RESTORE);
            let _ = SetForegroundWindow(window);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

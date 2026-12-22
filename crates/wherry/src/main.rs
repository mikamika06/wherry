#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::time::{Instant, SystemTime};

fn main() -> eframe::Result {
    let main_entered = Instant::now();
    let main_entered_wall = SystemTime::now();
    let args = match wherry_app::args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            attach_console();
            eprintln!("wherry: {e}\n\n{}", wherry_app::args::USAGE);
            std::process::exit(2);
        }
    };
    if args.help {
        attach_console();
        println!("{}", wherry_app::args::USAGE);
        return Ok(());
    }
    if args.version {
        attach_console();
        println!("wherry {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let result = wherry_app::run(args, main_entered, main_entered_wall);
    if let Err(e) = &result {
        report_start_failure(&e.to_string());
    }
    result
}

const NO_WINDOW: &str = "Wherry could not open its window. It draws with OpenGL 2.0 or newer: install or update \
the graphics driver, and in a virtual machine turn on 3D acceleration.";

#[cfg(windows)]
fn report_start_failure(detail: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let text: Vec<u16> = format!("{NO_WINDOW}\n\nDetails: {detail}").encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "Wherry".encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
fn report_start_failure(detail: &str) {
    let no_session = cfg!(all(unix, not(target_os = "macos")))
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none();
    if no_session {
        eprintln!("wherry: no graphical session found (DISPLAY and WAYLAND_DISPLAY are not set).\nDetails: {detail}");
    } else {
        eprintln!("wherry: {NO_WINDOW}\nDetails: {detail}");
    }
}

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn attach_console() {}

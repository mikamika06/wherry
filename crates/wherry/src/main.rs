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
    wherry_app::run(args, main_entered, main_entered_wall)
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

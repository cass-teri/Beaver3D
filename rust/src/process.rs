//! Console-free GUI launch and background helpers on Windows.
use std::{ffi::OsStr, process::Command};

pub(crate) fn background_command(program: impl AsRef<OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command
    };
    command
}

/// Command-line modes may use an existing terminal, but must never create one
/// or replace redirected worker/benchmark streams.
pub(crate) fn attach_parent_console() {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetStdHandle(kind: u32) -> *mut c_void;
            fn AttachConsole(process_id: u32) -> i32;
        }
        // SAFETY: these Win32 calls take only integer constants and return
        // borrowed handles. No handle is dereferenced or closed here.
        unsafe {
            let missing = |kind| {
                let handle = GetStdHandle(kind);
                handle.is_null() || handle as isize == -1
            };
            if missing(-10_i32 as u32) && missing(-11_i32 as u32) && missing(-12_i32 as u32) {
                let _ = AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
            }
        }
    }
}

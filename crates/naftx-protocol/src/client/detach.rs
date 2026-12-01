//! Starting processes that outlive their caller without holding it open.

use std::io;
use std::process::{Child, Command, Stdio};

/// Spawns `command` in its own process group with all standard streams closed.
///
/// On Windows this also stops the caller's own standard handles from being
/// inherited. Otherwise a script capturing the caller's output would wait for as
/// long as the new process lived.
pub fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        keep_standard_handles_private();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()
}

/// The only `unsafe` code outside the generated FFI scaffolding. Remove it once
/// `CommandExt::inherit_handles` is stable.
#[cfg(windows)]
#[allow(unsafe_code)]
fn keep_standard_handles_private() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: neither call dereferences caller memory. The handle belongs to
        // this process and is only inspected and has one flag cleared; it is
        // neither closed nor retained. A failure leaves the handle unchanged.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

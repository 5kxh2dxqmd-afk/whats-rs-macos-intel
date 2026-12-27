//! Reserve the inherited stdout for MCP before the app starts any threads.

use std::fs::File;
use std::io;

#[cfg(unix)]
pub(crate) fn isolate() -> io::Result<File> {
    use std::os::fd::{AsFd, AsRawFd};

    let output = io::stdout().as_fd().try_clone_to_owned()?;
    let null = File::options().write(true).open("/dev/null")?;
    // With the original stream duplicated, redirect fd 1 for Rust, native
    // libraries, and children that inherit ordinary stdout.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDOUT_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(File::from(output))
}

#[cfg(windows)]
pub(crate) fn isolate() -> io::Result<File> {
    use std::os::windows::io::{AsRawHandle, BorrowedHandle, IntoRawHandle, RawHandle};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> RawHandle;
        fn SetStdHandle(which: u32, handle: RawHandle) -> i32;
    }
    const STD_OUTPUT: u32 = (-11_i32) as u32;
    let handle = unsafe { GetStdHandle(STD_OUTPUT) };
    if handle.is_null() || handle as isize == -1 {
        return Err(io::Error::new(io::ErrorKind::NotConnected, "MCP requires inherited stdout"));
    }
    // The original is live at startup; only the non-inheritable clone is
    // passed to the transport thread.
    let output = unsafe { BorrowedHandle::borrow_raw(handle) }.try_clone_to_owned()?;
    let null = File::options().write(true).open("NUL")?;
    if unsafe { SetStdHandle(STD_OUTPUT, null.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // The process owns the installed standard handle until exit.
    let _ = null.into_raw_handle();
    Ok(File::from(output))
}

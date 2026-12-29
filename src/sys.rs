//! The few things that Rust's standard library can't do itself: they ask Linux directly.

use std::ffi::{CString, c_char, c_int, c_ulong};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::{Result, Stop};

#[repr(C)]
struct PollFd {
    file: c_int,
    wanted: i16,
    happened: i16,
}

unsafe extern "C" {
    fn poll(files: *mut PollFd, count: c_ulong, milliseconds: c_int) -> c_int;
    fn getuid() -> u32;
    fn getgid() -> u32;
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn umask(mode: u32) -> u32;
    fn signal(number: c_int, handler: extern "C" fn(c_int)) -> usize;
}

const HANG_UP: c_int = 1;
const INTERRUPT: c_int = 2;
const TERMINATE: c_int = 15;

static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn remember(number: c_int) {
    SIGNAL.store(number, Ordering::Relaxed);
}

/// From now on, a lost connection or Ctrl-C doesn't end the program at once, so that it can clean up.
pub fn catch_signals() {
    for number in [HANG_UP, INTERRUPT, TERMINATE] {
        // SAFETY: the handler only stores a number, which is allowed at any moment
        unsafe { signal(number, remember) };
    }
}

/// Stops if the connection was lost or Ctrl-C was pressed.
pub fn check_signals() -> Result<()> {
    match SIGNAL.load(Ordering::Relaxed) {
        0 => Ok(()),
        number => Err(Stop { code: 128 + number as u8, text: String::new() }),
    }
}

pub fn user() -> u32 {
    // SAFETY: always succeeds and touches no memory
    unsafe { getuid() }
}

pub fn group() -> u32 {
    // SAFETY: always succeeds and touches no memory
    unsafe { getgid() }
}

/// New files are for this user only.
pub fn private_files() {
    // SAFETY: always succeeds and touches no memory
    unsafe { umask(0o077) };
}

fn allowed(path: &Path, mode: c_int) -> bool {
    // SAFETY: the text ends in a zero byte and lives until after the call
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|path| unsafe { access(path.as_ptr(), mode) } == 0)
}

pub fn can_read(path: &Path) -> bool {
    allowed(path, 4)
}

/// Whether the names in a folder and the files behind them can be reached.
pub fn can_open_folder(path: &Path) -> bool {
    allowed(path, 4 | 1)
}

/// Whether something was typed, or comes within this time.
pub fn input_waits(milliseconds: c_int) -> bool {
    let mut input = PollFd { file: 0, wanted: 1, happened: 0 };
    // SAFETY: Linux only reads and writes this one entry, during the call
    unsafe { poll(&mut input, 1, milliseconds) > 0 }
}

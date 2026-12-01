use std::{
    io::{self, BufRead},
    time::Duration,
};

pub fn read_line() -> Option<String> {
    let stdin = io::stdin();
    let mut stdin = stdin.lock();
    let mut line = String::new();
    match stdin.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

pub fn read_timeout(
    timeout: Duration,
) -> Result<Option<String>, std::sync::mpsc::RecvTimeoutError> {
    match wait_readable(timeout) {
        Ok(true) => Ok(read_line()),
        Ok(false) => Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        Err(_) => Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
    }
}

#[cfg(unix)]
fn wait_readable(timeout: Duration) -> io::Result<bool> {
    use rustix::{
        event::{PollFd, PollFlags, poll},
        time::Timespec,
    };

    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: timeout.as_secs().min(i64::MAX as u64) as i64,
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    poll(&mut fds, Some(&timeout))?;
    Ok(fds[0]
        .revents()
        .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR))
}

#[cfg(windows)]
fn wait_readable(timeout: Duration) -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::{WAIT_FAILED, WAIT_OBJECT_0},
        System::{
            Console::{GetStdHandle, STD_INPUT_HANDLE},
            Threading::WaitForSingleObject,
        },
    };

    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let milliseconds = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    let result = unsafe { WaitForSingleObject(handle, milliseconds) };
    if result == WAIT_OBJECT_0 {
        Ok(true)
    } else if result == WAIT_FAILED {
        Err(io::Error::last_os_error())
    } else {
        Ok(false)
    }
}

#[cfg(not(any(unix, windows)))]
fn wait_readable(_timeout: Duration) -> io::Result<bool> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "timed terminal input is not supported on this platform",
    ))
}

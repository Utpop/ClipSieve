//! Start up elevation for the desktop window.
//!
//! The data directory lives under `%LOCALAPPDATA%` and both the session file and the
//! database are rewritten there constantly. On this machine the atomic replace of
//! `session.json` intermittently failed with `Access is denied` (os error 5) unless the
//! process was elevated: a scanner or backup tool holding the file open is enough to block
//! the replacement.
//!
//! Elevation is requested at run time rather than through the application manifest, and the
//! reason is concrete: a manifest applies to every target of a package, so a test or example
//! binary would also demand elevation and `cargo test` cannot launch such a binary at all
//! ("The requested operation requires elevation", os error 740). A relaunch keeps the tests
//! runnable and still ships an elevated window.
//!
//! This crate exists separately because every other crate in the workspace carries
//! `#![forbid(unsafe_code)]`, and the two Windows calls below have no safe wrapper.
#![warn(missing_docs)]

/// Environment variable set on the relaunched process so it does not elevate again.
pub const NO_ELEVATE: &str = "CS_NO_ELEVATE";

/// True when this process already runs with administrator rights.
#[must_use]
pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        imp::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Relaunches the current executable elevated; true means the new process started.
///
/// The caller should exit when this returns true: two windows sharing one data directory
/// would overwrite each other's session. A declined elevation returns false, and the window
/// then runs unelevated rather than refusing to open.
#[must_use]
pub fn relaunch_elevated() -> bool {
    #[cfg(windows)]
    {
        imp::relaunch_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Decides what start up should do about elevation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    /// Keep running in this process.
    Continue,
    /// Another, elevated process was started; this one must exit.
    Relaunch,
}

/// Elevates once, unless the process is already elevated or the relaunch already happened.
///
/// The environment marker breaks the loop where the shell hands back a non elevated process
/// (a policy that forbids elevation, for example): without it the window would relaunch
/// itself forever.
#[must_use]
pub fn elevate_once() -> Startup {
    if !should_attempt(is_elevated(), std::env::var_os(NO_ELEVATE).is_some()) {
        return Startup::Continue;
    }
    // The marker is inherited by the child, so a refused elevation cannot loop.
    std::env::set_var(NO_ELEVATE, "1");
    if relaunch_elevated() {
        Startup::Relaunch
    } else {
        Startup::Continue
    }
}

/// The decision itself, separated from the environment so it can be tested.
///
/// An already elevated process has nothing to do, and the marker means a relaunch was
/// already attempted: retrying it would spin forever on a machine whose policy refuses
/// elevation.
#[must_use]
pub fn should_attempt(elevated: bool, relaunch_marker: bool) -> bool {
    !elevated && !relaunch_marker
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_elevated_process_does_not_relaunch() {
        assert!(!should_attempt(true, false));
        assert!(!should_attempt(true, true));
    }

    #[test]
    fn the_marker_stops_a_relaunch_loop() {
        // A policy that refuses elevation leaves the child unelevated; without this guard
        // the window would relaunch itself on every start.
        assert!(!should_attempt(false, true));
    }

    #[test]
    fn an_unelevated_first_start_attempts_once() {
        assert!(should_attempt(false, false));
    }

    #[test]
    fn is_elevated_is_answerable_without_panicking() {
        // The test process is whatever shell started it; the point is that the query
        // returns a value instead of failing on a missing token.
        let _ = is_elevated();
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::mem::size_of;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    pub fn is_elevated() -> bool {
        // SAFETY: the token handle is owned by this block and closed on both paths, the
        // output buffer is sized from the same type that is written into it, and every
        // return value is checked before use.
        #[allow(unsafe_code)]
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                std::ptr::addr_of_mut!(token),
            ) == 0
            {
                return false;
            }
            let mut elevated: TOKEN_ELEVATION = std::mem::zeroed();
            let mut len = size_of::<TOKEN_ELEVATION>() as u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                std::ptr::addr_of_mut!(elevated).cast(),
                len,
                std::ptr::addr_of_mut!(len),
            );
            CloseHandle(token);
            ok != 0 && elevated.TokenIsElevated != 0
        }
    }

    pub fn relaunch_elevated() -> bool {
        use std::os::windows::ffi::OsStrExt;

        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let mut file: Vec<u16> = exe.as_os_str().encode_wide().collect();
        file.push(0);
        let verb: Vec<u16> = "runas\0".encode_utf16().collect();
        // ShellExecuteW takes the arguments as one string, so they are joined exactly the
        // way the child would receive them.
        let joined = std::env::args_os()
            .skip(1)
            .collect::<Vec<OsString>>()
            .join(std::ffi::OsStr::new(" "));
        let mut params: Vec<u16> = joined.encode_wide().collect();
        params.push(0);

        // SAFETY: both buffers are NUL terminated and outlive the call, the parent pointer is
        // null (no owner window), and the returned value is only compared against the
        // documented success threshold without retaining the handle.
        #[allow(unsafe_code)]
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        (result as isize) > 32
    }
}

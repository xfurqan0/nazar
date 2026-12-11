//! Is a process still alive? The port of `packages/core/src/liveness.ts`.
//!
//! "No news" is never treated as running: a session is alive only while its process
//! answers, and a session file left behind by a crash proves nothing.
//!
//! The TypeScript asked Node's `process.kill(pid, 0)` and left the per-OS meaning to libuv.
//! The port spells it out:
//!
//! - **Unix:** `kill(pid, 0)`. Success is alive; `EPERM` — the process exists and belongs
//!   to somebody else — is alive; anything else (`ESRCH` first) is gone. Signal 0 is never
//!   delivered. A pid above `i32::MAX` is refused before the call, because it would be a
//!   negative `pid_t` and `kill` would read it as a process *group*.
//! - **Windows:** `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` then
//!   `GetExitCodeProcess`. A handle whose exit code is `STILL_ACTIVE` is alive; a handle to
//!   a process that has exited (its object kept alive by somebody's open handle) is gone;
//!   `ERROR_ACCESS_DENIED` is alive, the `EPERM` of Windows; anything else is gone. libuv
//!   asked for more access rights (terminate and synchronise), so it read "access denied"
//!   on more processes than this does; both call those alive, and this one can tell a
//!   still-open exited process from a running one where libuv could not. A process that
//!   genuinely exited with code 259 reads as alive, which is the documented limit of
//!   `GetExitCodeProcess` and errs in the "do not drop a card" direction.
//!
//! A reused pid reads alive on both. The protection against that lives with the registry
//! (lane A): the liveness gate and the per-file "buried" memory.

/// Signature the registry takes so tests can decide liveness themselves.
pub type LivenessProbe = dyn Fn(u32) -> bool + Send + Sync;

/// A pid as JavaScript would have accepted it — a safe integer above zero — narrowed to a
/// `u32`. A value past `u32::MAX` is refused: no operating system issues one, and the
/// TypeScript's own probe could not have asked about it faithfully either.
#[must_use]
pub fn pid_from_number(value: f64) -> Option<u32> {
    if !crate::js::is_safe_integer(value) || value <= 0.0 || value > f64::from(u32::MAX) {
        return None;
    }
    Some(value as u32)
}

/// Whether a process id is alive, by the rules in the module documentation.
#[must_use]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    sys::is_pid_alive(pid)
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod sys {
    pub(super) fn is_pid_alive(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        if pid <= 0 {
            return false;
        }
        // SAFETY: `kill` with signal 0 performs the permission and existence checks and
        // delivers nothing. `pid` is positive, so it names one process, never a group.
        let result = unsafe { libc::kill(pid, 0) };
        if result == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod sys {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// `STILL_ACTIVE`, the exit code of a process that has not exited.
    const STILL_ACTIVE: u32 = 259;

    pub(super) fn is_pid_alive(pid: u32) -> bool {
        // SAFETY: plain Win32 calls. The handle is checked for null before use and closed
        // exactly once; `code` outlives the call that writes it.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == STILL_ACTIVE
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod sys {
    pub(super) fn is_pid_alive(_pid: u32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    //! The first two tests of `packages/core/test/liveness.test.ts`, under the same names.
    //! The third spawns a child and lives in `tests/liveness.rs`.

    use super::*;

    #[test]
    fn this_process_is_alive() {
        assert!(is_pid_alive(std::process::id()));
    }

    #[test]
    fn a_pid_that_cannot_exist_is_not_alive() {
        assert!(!is_pid_alive(0));
        // The JavaScript cases that a `u32` cannot spell are refused at the conversion.
        assert_eq!(pid_from_number(0.0), None);
        assert_eq!(pid_from_number(-1.0), None);
        assert_eq!(pid_from_number(1.5), None);
        assert_eq!(pid_from_number(f64::NAN), None);
        assert_eq!(pid_from_number(5e9), None);
        assert_eq!(pid_from_number(1001.0), Some(1001));
        // Past `i32::MAX` a unix pid would be a process group; refused, not probed.
        #[cfg(unix)]
        assert!(!is_pid_alive(u32::MAX));
    }
}

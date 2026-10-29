//! The Win32 half of the probe: the job object, the process snapshot, and the guarded
//! synthetic input the focus test uses.
//!
//! **The input guard.** The focus test clicks and types into the probe's own window and
//! nowhere else. Every batch of input is preceded by two checks — the foreground window is
//! the probe's window, and the window under the click point has the probe's window as its
//! root — and a failed check stops the test instead of sending anything. The probe never
//! asks to be put in front, and `Window::set_focus` is never called: on Windows it falls back
//! to a synthetic Alt key press sent to whichever window is in front when
//! `SetForegroundWindow` is refused, which is exactly the input to another application this
//! probe must not send. (N-WP26 should remember that tao behaviour too.)

use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, FILETIME, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, HWND, POINT,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_TERMINATE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetForegroundWindow, SetCursorPos, WindowFromPoint,
};

/* ------------------------------------------------------------------ *
 * The job object
 * ------------------------------------------------------------------ */

/// One job object, kill-on-close, holding every terminal's process tree.
///
/// Created with no security attributes, so its handle is not inheritable — and
/// `portable-pty` passes `bInheritHandles = FALSE` to `CreateProcessW` anyway, so no child
/// could hold it open past the probe's death even if it were.
pub struct Job(HANDLE);

// SAFETY: a kernel handle, usable from any thread; see `apps/desktop/src/server.rs`.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    pub fn kill_on_close() -> Result<Job, String> {
        // SAFETY: an anonymous job with default security; the handle is owned by `Job`.
        let job = unsafe { CreateJobObjectW(None, None) }
            .map_err(|error| format!("CreateJobObjectW: {error}"))?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: a fully initialised structure of the class named, outliving the call.
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(|error| format!("SetInformationJobObject: {error}"))?;
        Ok(Job(job))
    }

    /// Assign a process by the handle its spawner holds.
    pub fn assign_handle(&self, process: *mut c_void) -> Result<(), String> {
        // SAFETY: the caller's handle is live for the duration of the call.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(process)) }
            .map_err(|error| format!("AssignProcessToJobObject: {error}"))
    }

    /// Assign a process found by id (the sweep for descendants born before the child was
    /// assigned).
    pub fn assign_pid(&self, pid: u32) -> Result<(), String> {
        // SAFETY: the handle is opened, used once and closed here.
        unsafe {
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)
                .map_err(|error| format!("OpenProcess({pid}): {error}"))?;
            let result = AssignProcessToJobObject(self.0, process)
                .map_err(|error| format!("AssignProcessToJobObject({pid}): {error}"));
            let _ = CloseHandle(process);
            result
        }
    }

    /// Whether `pid` is in this job. `None` when the process cannot be opened.
    pub fn contains(&self, pid: u32) -> Option<bool> {
        // SAFETY: as above.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut inside = windows::core::BOOL(0);
            let ok = IsProcessInJob(process, Some(self.0), &mut inside).is_ok();
            let _ = CloseHandle(process);
            ok.then_some(inside.as_bool())
        }
    }

    /// Whether the job handle is marked inheritable. Expected: false.
    pub fn inheritable(&self) -> Option<bool> {
        let mut flags = 0u32;
        // SAFETY: a live handle owned by this value.
        unsafe { GetHandleInformation(self.0, &mut flags) }.ok()?;
        Some(flags & HANDLE_FLAG_INHERIT.0 != 0)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: created in `kill_on_close`, closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/* ------------------------------------------------------------------ *
 * The process snapshot
 * ------------------------------------------------------------------ */

#[derive(Debug, Clone, serde::Serialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub ppid: u32,
    pub exe: String,
}

pub fn snapshot() -> Vec<ProcessEntry> {
    let mut out = Vec::new();
    // SAFETY: the snapshot handle is closed below; the entry is sized as the API requires.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            out.push(ProcessEntry {
                pid: entry.th32ProcessID,
                ppid: entry.th32ParentProcessID,
                exe: String::from_utf16_lossy(&entry.szExeFile[..len]),
            });
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Every process whose parent chain reaches `root`, by the snapshot's parent ids. A
/// process whose parent has already exited is not found this way, which is why the job
/// test also asks the job itself.
pub fn descendants(root: u32, all: &[ProcessEntry]) -> Vec<ProcessEntry> {
    let mut found: Vec<ProcessEntry> = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for entry in all.iter().filter(|e| e.ppid == parent && e.pid != parent) {
            if !found.iter().any(|f| f.pid == entry.pid) {
                found.push(entry.clone());
                frontier.push(entry.pid);
            }
        }
    }
    found
}

/// The creation time as a FILETIME in one number, which with the pid identifies a process
/// across a pid being reused.
pub fn creation_time(pid: u32) -> Option<u64> {
    // SAFETY: the handle is opened, used once and closed here.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let ok =
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(process);
        ok.then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

/* ------------------------------------------------------------------ *
 * Guarded input into the probe's own window
 * ------------------------------------------------------------------ */

pub fn hwnd_from(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

pub fn is_foreground(window: HWND) -> bool {
    // SAFETY: a read of the current foreground window.
    unsafe { GetForegroundWindow() == window }
}

fn owns_point(window: HWND, x: i32, y: i32) -> bool {
    // SAFETY: plain reads of window handles at a point.
    unsafe {
        let under = WindowFromPoint(POINT { x, y });
        !under.is_invalid() && GetAncestor(under, GA_ROOT) == window
    }
}

/// Click at a screen point inside the probe's window.
pub fn click(window: HWND, x: i32, y: i32) -> Result<(), String> {
    if !is_foreground(window) {
        return Err("the probe window is not in front; nothing was sent".into());
    }
    if !owns_point(window, x, y) {
        return Err(format!(
            "the point ({x}, {y}) is not on the probe window; nothing was sent"
        ));
    }
    // SAFETY: moves the cursor; the guard above has established where it lands.
    unsafe { SetCursorPos(x, y) }.map_err(|error| format!("SetCursorPos: {error}"))?;
    let mouse = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let inputs = [mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)];
    if !is_foreground(window) || !owns_point(window, x, y) {
        return Err("the probe window lost the front before the click; nothing was sent".into());
    }
    // SAFETY: a well-formed input array.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(format!("SendInput sent {sent} of {}", inputs.len()));
    }
    std::thread::sleep(Duration::from_millis(120));
    Ok(())
}

/// Type text into whatever has keyboard focus inside the probe's window.
pub fn type_text(window: HWND, text: &str) -> Result<(), String> {
    let mut inputs = Vec::new();
    for unit in text.encode_utf16() {
        for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            });
        }
    }
    if !is_foreground(window) {
        return Err("the probe window is not in front; nothing was typed".into());
    }
    // SAFETY: a well-formed input array.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(format!("SendInput sent {sent} of {}", inputs.len()));
    }
    std::thread::sleep(Duration::from_millis(150));
    Ok(())
}

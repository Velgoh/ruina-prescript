use anyhow::{bail, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
};

#[cfg(windows)]
fn find_lor_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return pids;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if exe.eq_ignore_ascii_case("LibraryOfRuina.exe") {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    pids
}

/// Checks if `LibraryOfRuina.exe` is currently running without spawning any subprocesses.
pub fn is_lor_running() -> bool {
    #[cfg(windows)]
    {
        !find_lor_pids().is_empty()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CloseOutcome {
    pub was_running: bool,
    pub forced_kill: bool,
    pub elapsed_ms: u128,
}

/// Gracefully requests `LibraryOfRuina.exe` to close via `WM_CLOSE`, waits up to `timeout`
/// for it to flush saves and exit, and falls back to `TerminateProcess` only if hung.
pub fn close_lor_gracefully(timeout: Duration) -> Result<CloseOutcome> {
    let started = Instant::now();
    #[cfg(windows)]
    {
        let pids = find_lor_pids();
        if pids.is_empty() {
            return Ok(CloseOutcome {
                was_running: false,
                forced_kill: false,
                elapsed_ms: 0,
            });
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let pids = unsafe { &*(lparam as *const Vec<u32>) };
            let mut wpid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, &mut wpid) };
            if pids.contains(&wpid) {
                unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
            }
            1
        }

        unsafe {
            EnumWindows(Some(enum_cb), (&pids as *const Vec<u32>) as LPARAM);
        }

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !is_lor_running() {
                // Brief settle time so OS file buffers on save_slot_1.dat finish flushing.
                thread::sleep(Duration::from_millis(350));
                return Ok(CloseOutcome {
                    was_running: true,
                    forced_kill: false,
                    elapsed_ms: started.elapsed().as_millis(),
                });
            }
            thread::sleep(Duration::from_millis(150));
        }

        // Fallback termination only if WM_CLOSE timed out
        for pid in find_lor_pids() {
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
                if !h.is_null() {
                    TerminateProcess(h, 1);
                    WaitForSingleObject(h, 3000);
                    CloseHandle(h);
                }
            }
        }
        thread::sleep(Duration::from_millis(350));
        if is_lor_running() {
            bail!("LibraryOfRuina.exe did not exit cleanly");
        }
        Ok(CloseOutcome {
            was_running: true,
            forced_kill: true,
            elapsed_ms: started.elapsed().as_millis(),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (timeout, started);
        Ok(CloseOutcome {
            was_running: false,
            forced_kill: false,
            elapsed_ms: 0,
        })
    }
}

/// Launches vanilla Library of Ruina cleanly via Steam (`steam://rungameid/1256670`)
/// so Steam achievements remain enabled.
pub fn launch_lor_via_steam() -> Result<()> {
    #[cfg(windows)]
    {
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = "steam://rungameid/1256670\0".encode_utf16().collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if rc <= 32 {
            bail!("ShellExecuteW failed to launch Steam URI (code {rc})");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        bail!("Steam URI launch only supported on Windows")
    }
}

pub struct SaveWatcher {
    path: PathBuf,
    last_modified: Option<SystemTime>,
    last_len: u64,
}

impl SaveWatcher {
    pub fn new(path: PathBuf) -> Self {
        let (last_modified, last_len) = read_meta(&path);
        Self {
            path,
            last_modified,
            last_len,
        }
    }

    pub fn poll_changed(&mut self) -> bool {
        let (m, l) = read_meta(&self.path);
        if m != self.last_modified || l != self.last_len {
            self.last_modified = m;
            self.last_len = l;
            return true;
        }
        false
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn read_meta(path: &Path) -> (Option<SystemTime>, u64) {
    match fs::metadata(path) {
        Ok(m) => (m.modified().ok(), m.len()),
        Err(_) => (None, 0),
    }
}

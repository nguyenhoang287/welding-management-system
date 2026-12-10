use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Console::GetConsoleProcessList;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};
use windows::core::PCWSTR;
use wms_core::manager::stats::{CpuSample, cpu_percent, disk_percent};

/// DRIVE_FIXED from winnt.h. Kept as a local constant because the windows
/// feature set does not expose the drive-type enum directly here.
const DRIVE_FIXED: u32 = 3;

/// A fixed drive as the panel shows it: name, used/total GiB and percent.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskInfo {
    pub name: String,
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MachineHealth {
    pub cpu_percent: Option<f64>,
    pub disks: Vec<DiskInfo>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub administrator: bool,
    pub console_attached: bool,
}

pub fn machine_health() -> MachineHealth {
    let (memory_used_bytes, memory_total_bytes) = memory();
    MachineHealth {
        cpu_percent: cpu_sample(),
        disks: fixed_disks(),
        memory_used_bytes,
        memory_total_bytes,
        administrator: is_administrator(),
        console_attached: console_attached(),
    }
}

/// The Windows sampler keeps the previous tick reading between refreshes. The
/// first call deliberately answers None until there is a real delta to divide.
fn cpu_sample() -> Option<f64> {
    static LAST: OnceLock<Mutex<Option<CpuSample>>> = OnceLock::new();
    let slot = LAST.get_or_init(|| Mutex::new(None));
    let (idle, kernel, user) = unsafe {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
            return None;
        }
        (
            ((idle.dwHighDateTime as i64) << 32) | idle.dwLowDateTime as i64,
            ((kernel.dwHighDateTime as i64) << 32) | kernel.dwLowDateTime as i64,
            ((user.dwHighDateTime as i64) << 32) | user.dwLowDateTime as i64,
        )
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let current = CpuSample {
        idle_ticks: idle,
        // Windows kernel time INCLUDES idle time. Add kernel + user and
        // divide the idle delta out at the end; subtracting here would drift.
        total_ticks: kernel.saturating_add(user),
        observed_at_ms: now_ms,
    };
    let mut previous = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let percent = previous.and_then(|sample| cpu_percent(sample, current));
    *previous = Some(current);
    percent
}

fn fixed_disks() -> Vec<DiskInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut disks = Vec::new();
    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let root: Vec<u16> = format!("{letter}:\\")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            if GetDriveTypeW(PCWSTR(root.as_ptr())) != DRIVE_FIXED {
                continue;
            }
            // A volume that is busy, encrypted or being checked is simply one
            // fewer row; the rest of the dashboard still renders.
            let mut free_bytes = 0u64;
            let mut total_bytes = 0u64;
            if GetDiskFreeSpaceExW(
                PCWSTR(root.as_ptr()),
                None,
                Some(&mut total_bytes),
                Some(&mut free_bytes),
            )
            .is_err()
            {
                continue;
            }
            let used_bytes = total_bytes.saturating_sub(free_bytes);
            disks.push(DiskInfo {
                name: format!("{letter}:"),
                used_bytes,
                total_bytes,
                percent: disk_percent(used_bytes, total_bytes),
            });
        }
    }
    disks
}

fn memory() -> (Option<u64>, Option<u64>) {
    let status = unsafe {
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut status).is_err() {
            return (None, None);
        }
        status
    };
    (
        Some(status.ullTotalPhys.saturating_sub(status.ullAvailPhys)),
        Some(status.ullTotalPhys),
    )
}

fn is_administrator() -> bool {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: HANDLE, desired_access: u32, token: *mut HANDLE) -> i32;
    }
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), 0x0008, &mut token) == 0 {
            return false;
        }
        let mut elevation = windows::Win32::Security::TOKEN_ELEVATION::default();
        let mut length = 0u32;
        let ok = windows::Win32::Security::GetTokenInformation(
            token,
            windows::Win32::Security::TokenElevation,
            Some((&mut elevation as *mut windows::Win32::Security::TOKEN_ELEVATION).cast()),
            std::mem::size_of_val(&elevation) as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && elevation.TokenIsElevated != 0
    }
}

fn console_attached() -> bool {
    let mut pids = [0u32; 128];
    let count = unsafe { GetConsoleProcessList(&mut pids) };
    count > 1
}

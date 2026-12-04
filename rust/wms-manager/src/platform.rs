use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_NOT_FOUND, FILETIME, HANDLE,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Services::SC_HANDLE;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetCurrentProcess,
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
};
use windows_core::{PCWSTR, PWSTR};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, SYNCHRONIZE,
};
use windows_sys::Win32::System::Console::{GetConsoleProcessList, GetStdHandle, STD_INPUT_HANDLE};

use crate::core::{ServiceCommand, ServiceControlResult, ServiceSnapshot};
use crate::{Error, Result};
use wms_core::manager::stats::{CpuSample, cpu_percent, disk_percent};

/// DRIVE_FIXED from winnt.h. Kept as a local constant because the windows-sys
/// feature set does not re-export the drive-type enum here.
const DRIVE_FIXED: u32 = 3;

/// Store a manager session blob in Windows Credential Manager. The blob contains
/// an opaque token, never a password, and is readable only by this Windows user.
pub fn write_credential(target: &str, value: &[u8]) -> Result<()> {
    use windows::Win32::Security::Credentials::{
        CRED_PERSIST_SESSION, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
    };
    let mut target = wide_null(target);
    let mut secret = value.to_vec();
    let mut credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlob: secret.as_mut_ptr(),
        CredentialBlobSize: secret.len() as u32,
        ..Default::default()
    };
    // The UTF-16 target and blob buffers must stay alive until CredWriteW has
    // copied them. CredWriteW does not retain either pointer.
    let _keep_alive = (&target, &secret);
    // Thirty days is the product promise; Credential Manager's own machine
    // persistence would keep a forgotten token after that. SESSION persistence
    // still survives a Manager restart, but only while this Windows logon lasts.
    credential.Persist = CRED_PERSIST_SESSION;
    unsafe { CredWriteW(&credential, 0) }
        .map_err(|error| Error::Message(format!("Could not store the manager session: {error}")))
}

pub fn read_credential(target: &str) -> Result<Vec<u8>> {
    use windows::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredReadW};
    let target = wide_null(target);
    let mut credential = std::ptr::null_mut();
    unsafe {
        CredReadW(
            PCWSTR(target.as_ptr()),
            CRED_TYPE_GENERIC,
            Some(0),
            &mut credential,
        )
    }
    .map_err(|error| {
        if error.code() == ERROR_NOT_FOUND.into() {
            Error::CredentialNotFound
        } else {
            Error::Message(format!("Could not read the manager session: {error}"))
        }
    })?;
    if credential.is_null() {
        return Err(Error::Message(
            "Credential Manager returned no manager session.".into(),
        ));
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (*credential).CredentialBlob,
            (*credential).CredentialBlobSize as usize,
        )
        .to_vec()
    };
    // CredReadW returns ONE allocation: the CREDENTIALW header followed by the
    // blob it points at. CredFree must receive the pointer CredReadW produced.
    // Passing the interior CredentialBlob pointer frees an address the heap
    // manager never handed out — heap corruption that shows up as a random
    // STATUS_HEAP_CORRUPTION later, long after the login that caused it.
    unsafe {
        windows::Win32::Security::Credentials::CredFree(credential.cast());
    }
    Ok(bytes)
}

pub fn delete_credential(target: &str) -> Result<()> {
    use windows::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
    let target = wide_null(target);
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, Some(0)) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERROR_NOT_FOUND.into() => Ok(()),
        Err(error) => Err(Error::Message(format!(
            "Could not remove the manager session: {error}"
        ))),
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct ProcessState {
    pub pid: u32,
    pub executable: PathBuf,
    pub started_at_unix: i64,
    /// WMS.Admin writes this ISO-8601 field under the same admin_state key.
    /// Keeping it when present lets the native manager observe the panel's server
    /// instead of rejecting a valid shared row whose shape is older than its own.
    #[serde(default, alias = "startedAt", rename = "startedAt")]
    pub started_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub executable: PathBuf,
    pub started_at_unix: i64,
}

/// Owns a Windows job object. Its RAII handle stays alive for the manager's
/// lifetime, so closing the job also terminates the complete server tree.
pub struct HiddenJob {
    #[allow(dead_code)]
    handle: JobHandle,
    pub process: HANDLE,
    pub process_id: u32,
}

struct JobHandle(HANDLE);
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
impl Drop for HiddenJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process);
        }
    }
}

unsafe impl Send for HiddenJob {}
unsafe impl Sync for HiddenJob {}

pub struct JobLimits {
    pub active_process_limit: u32,
    pub kill_on_job_close: bool,
}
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

/// Starts a hidden process tree owned by the interactive manager's lifetime.
pub fn launch_hidden(
    command: &Path,
    arguments: &[String],
    working_directory: &Path,
    log_path: &Path,
) -> Result<HiddenJob> {
    launch_hidden_with_limits(
        command,
        arguments,
        working_directory,
        log_path,
        None,
        None,
        JobLimits {
            active_process_limit: 0,
            kill_on_job_close: true,
        },
    )
}

/// Same as [`launch_hidden`], with extra environment for the child.
pub fn launch_hidden_with_env(
    command: &Path,
    arguments: &[String],
    working_directory: &Path,
    log_path: &Path,
    migrations_dir: Option<&Path>,
    shutdown_file: Option<&Path>,
) -> Result<HiddenJob> {
    launch_hidden_with_limits(
        command,
        arguments,
        working_directory,
        log_path,
        migrations_dir,
        shutdown_file,
        JobLimits {
            active_process_limit: 0,
            kill_on_job_close: true,
        },
    )
}

/// Starts a hidden process tree that outlives a one-shot headless command.
pub fn launch_hidden_detached(
    command: &Path,
    arguments: &[String],
    working_directory: &Path,
    log_path: &Path,
) -> Result<HiddenJob> {
    launch_hidden_with_limits(
        command,
        arguments,
        working_directory,
        log_path,
        None,
        None,
        JobLimits {
            active_process_limit: 0,
            kill_on_job_close: false,
        },
    )
}

/// Same as [`launch_hidden_detached`], with extra environment for the child.
pub fn launch_hidden_detached_with_env(
    command: &Path,
    arguments: &[String],
    working_directory: &Path,
    log_path: &Path,
    migrations_dir: Option<&Path>,
    shutdown_file: Option<&Path>,
) -> Result<HiddenJob> {
    launch_hidden_with_limits(
        command,
        arguments,
        working_directory,
        log_path,
        migrations_dir,
        shutdown_file,
        JobLimits {
            active_process_limit: 0,
            kill_on_job_close: false,
        },
    )
}

fn launch_hidden_with_limits(
    command: &Path,
    arguments: &[String],
    working_directory: &Path,
    log_path: &Path,
    migrations_dir: Option<&Path>,
    shutdown_file: Option<&Path>,
    limits: JobLimits,
) -> Result<HiddenJob> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    // Rust opens files non-inheritable by default. CreateProcessW only honours
    // hStdOutput/hStdError for an INHERITABLE handle, so without this the child
    // gets a closed stream and an unattended start leaves a zero-byte log.
    unsafe {
        windows::Win32::Foundation::SetHandleInformation(
            HANDLE(log.as_raw_handle()),
            windows::Win32::Foundation::HANDLE_FLAG_INHERIT.0,
            windows::Win32::Foundation::HANDLE_FLAG_INHERIT,
        )
    }
    .map_err(|error| Error::Message(format!("SetHandleInformation(log) failed: {error}")))?;
    let job = unsafe { CreateJobObjectW(None, None) }
        .map_err(|error| Error::Message(format!("CreateJobObject failed: {error}")))?;
    let job = JobHandle(job);
    let mut limit_flags = JOB_OBJECT_LIMIT(0);
    if limits.kill_on_job_close {
        limit_flags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    }
    if limits.active_process_limit > 0 {
        limit_flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    }
    let mut information =
        windows::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation:
                windows::Win32::System::JobObjects::JOBOBJECT_BASIC_LIMIT_INFORMATION {
                    LimitFlags: limit_flags,
                    ActiveProcessLimit: limits.active_process_limit,
                    ..Default::default()
                },
            ..Default::default()
        };
    unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&mut information
                as *mut windows::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION)
                .cast(),
            std::mem::size_of_val(&information) as u32,
        )
    }
    .map_err(|error| Error::Message(format!("SetInformationJobObject failed: {error}")))?;

    let mut command_line = quote_windows(command);
    for argument in arguments {
        command_line.push(' ');
        command_line.push_str(&quote_windows_argument(argument));
    }
    let mut wide_command = wide_null(&command_line);
    let wide_directory = wide_null(&working_directory.to_string_lossy());
    let standard_input = HANDLE(unsafe { GetStdHandle(STD_INPUT_HANDLE) });
    let standard_input = if standard_input.is_invalid() || standard_input.0.is_null() {
        None
    } else {
        Some(standard_input)
    };
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        // Always use the explicit handles. Leaving `dwFlags` at 0 makes Windows
        // ignore hStdOutput/hStdError entirely, so an unattended start produced a
        // zero-byte log and the reason the server exited was lost.
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: standard_input.unwrap_or_default(),
        hStdOutput: HANDLE(log.as_raw_handle()),
        hStdError: HANDLE(log.as_raw_handle()),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    let environment = environment_block(migrations_dir, shutdown_file);
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(wide_command.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            Some(environment.as_ptr().cast()),
            PCWSTR(wide_directory.as_ptr()),
            &startup,
            &mut process,
        )
    }
    .map_err(|error| Error::Message(format!("CreateProcessW failed: {error}")))?;
    if let Err(error) = unsafe { AssignProcessToJobObject(job.0, process.hProcess) } {
        // The child was created but is NOT in the job yet, so dropping the job
        // would not kill it (KILL_ON_JOB_CLOSE applies to assigned processes
        // only). Leaving it behind also leaks both handles, and the server keeps
        // port 5233 while the manager's process_state says nothing is running —
        // every later start then fails on the busy port. Kill it and close the
        // handles on this path.
        unsafe {
            let _ = TerminateProcess(process.hProcess, 1);
            let _ = CloseHandle(process.hThread);
            let _ = CloseHandle(process.hProcess);
        }
        return Err(Error::Message(format!(
            "AssignProcessToJobObject failed: {error}"
        )));
    }
    let process_id = process.dwProcessId;
    // Threads are not needed once the process exists, and every handle is closed
    // exactly ONCE: a double CloseHandle can release an unrelated handle that
    // Windows already recycled for another thread.
    unsafe {
        let _ = CloseHandle(process.hThread);
        let _ = CloseHandle(process.hProcess);
    }
    let info = inspect_process(process_id);
    if info.is_none() {
        return Err(Error::Message(
            "The server process exited during startup.".into(),
        ));
    }
    Ok(HiddenJob {
        handle: job,
        process: HANDLE::default(),
        process_id,
    })
}

pub struct StartGuard(HANDLE);

impl Drop for StartGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Serialises the whole `start` decision→launch→record window across the UI and
/// the CLI. They are separate processes with separate `busy` flags, so without
/// a machine-wide lock two starts can both read "nothing is running" and launch
/// a server; the second `record_process` then overwrites the first PID and the
/// first server is orphaned on the port. `Local\` is enough: both processes run
/// in the same Windows session, and `Global\` would need a privilege the
/// operator may not hold.
pub fn acquire_start_lock() -> Result<StartGuard> {
    use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject};
    let name = wide_null("Local\\WMS.Manager.ServerStart");
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
        .map_err(|error| Error::Message(format!("CreateMutexW failed: {error}")))?;
    let waited = unsafe { WaitForSingleObject(handle, INFINITE) };
    // WAIT_ABANDONED means the previous holder died without releasing; Windows
    // hands us ownership, which is exactly what a crash recovery needs.
    if waited != WAIT_OBJECT_0 && waited != WAIT_ABANDONED {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err(Error::Message(
            "Could not acquire the server start lock.".into(),
        ));
    }
    Ok(StartGuard(handle))
}

pub fn inspect_process_from_job(job: &HiddenJob) -> Option<ProcessInfo> {
    inspect_process(job.process_id)
}

/// Inspects whether a PID is assigned to the job without retaining process handles.
pub fn process_is_in_job(job: &HiddenJob, pid: u32) -> bool {
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let guard = HandleGuard(handle);
    let mut assigned = windows_core::BOOL(0);
    unsafe {
        windows::Win32::System::JobObjects::IsProcessInJob(
            guard.0,
            Some(job.handle.0),
            &mut assigned,
        )
        .is_ok()
            && assigned.as_bool()
    }
}

pub fn inspect_process(pid: u32) -> Option<ProcessInfo> {
    if pid == 0 || pid == u32::MAX {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        inspect_process_handle(handle)
    }
}

fn inspect_process_handle(handle: HANDLE) -> Option<ProcessInfo> {
    unsafe {
        let guard = HandleGuard(handle);
        let mut exit_code = 0;
        GetExitCodeProcess(guard.0, &mut exit_code).ok()?;
        if exit_code != 259 {
            return None;
        }
        let executable = process_executable(guard.0).ok()?;
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        GetProcessTimes(guard.0, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
        let pid = windows::Win32::System::Threading::GetProcessId(guard.0);
        Some(ProcessInfo {
            pid,
            executable,
            started_at_unix: filetime_unix(created),
        })
    }
}

/// Writes the file the server polls for a graceful stop. An empty file is
/// enough; the path itself is the signal.
pub fn request_shutdown(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, b"")?;
    Ok(())
}

/// Waits until the PID is gone or the deadline passes. A PID that is already
/// gone counts as exited, which makes this safe after `TerminateProcess`.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if inspect_process(pid).is_none() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Termination is performed only after the pure PID ownership guard has passed.
pub fn terminate_owned_process(pid: u32) -> Result<()> {
    let guard = ProcessGuard::open(pid)?;
    unsafe { windows::Win32::System::Threading::TerminateProcess(guard.0, 1) }
        .map_err(|error| Error::Message(format!("TerminateProcess failed: {error}")))?;
    // Wait on the process handle itself. Registering a thread-pool wait on a
    // separate event and closing that event before the wait is released crashes
    // the test process with STATUS_ACCESS_VIOLATION.
    unsafe {
        windows::Win32::System::Threading::WaitForSingleObject(guard.0, 15_000);
    }
    Ok(())
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct ProcessGuard(HANDLE);
impl ProcessGuard {
    fn open(pid: u32) -> Result<Self> {
        unsafe {
            OpenProcess(
                windows::Win32::System::Threading::PROCESS_TERMINATE
                    | windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(SYNCHRONIZE),
                false,
                pid,
            )
        }
        .map(Self)
        .map_err(|error| Error::Message(format!("OpenProcess({pid}) failed: {error}")))
    }
}
impl Drop for ProcessGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn process_executable(handle: HANDLE) -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    unsafe {
        windows::Win32::System::Threading::QueryFullProcessImageNameW(
            handle,
            windows::Win32::System::Threading::PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    }
    .map_err(|error| Error::Message(format!("QueryFullProcessImageNameW failed: {error}")))?;
    Ok(PathBuf::from(String::from_utf16_lossy(
        &buffer[..length as usize],
    )))
}

fn filetime_unix(value: FILETIME) -> i64 {
    let ticks = ((value.dwHighDateTime as i64) << 32) | value.dwLowDateTime as i64;
    (ticks - 11_644_473_600_000_000) / 10_000_000
}

/// The Windows sampler keeps the previous tick reading between refreshes. The
/// first call deliberately answers None: .NET does the same and shows no value
/// until there is a real delta to divide.
fn cpu_sample() -> Option<f64> {
    static LAST: OnceLock<Mutex<Option<CpuSample>>> = OnceLock::new();
    let slot = LAST.get_or_init(|| Mutex::new(None));
    let (idle, kernel, user) = unsafe {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if windows_sys::Win32::System::Threading::GetSystemTimes(
            &mut idle as *mut FILETIME as *mut windows_sys::Win32::Foundation::FILETIME,
            &mut kernel as *mut FILETIME as *mut windows_sys::Win32::Foundation::FILETIME,
            &mut user as *mut FILETIME as *mut windows_sys::Win32::Foundation::FILETIME,
        ) == 0
        {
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
        // Windows kernel time INCLUDES idle time. .NET adds kernel + user and
        // divides the idle delta out at the end; subtracting here would drift.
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
            if GetDriveTypeW(root.as_ptr()) != DRIVE_FIXED {
                continue;
            }
            // A volume that is busy, encrypted or being checked is simply one
            // fewer row; the rest of the dashboard still renders.
            let mut free_bytes = 0u64;
            let mut total_bytes = 0u64;
            if GetDiskFreeSpaceExW(
                root.as_ptr(),
                std::ptr::null_mut(),
                &mut total_bytes,
                &mut free_bytes,
            ) == 0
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

fn memory() -> (Option<u64>, Option<u64>) {
    let status = unsafe {
        let mut status = windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<
                windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX,
            >() as u32,
            ..Default::default()
        };
        if windows_sys::Win32::System::SystemInformation::GlobalMemoryStatusEx(&mut status) == 0 {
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
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) };
    count > 1
}

fn environment_block(migrations_dir: Option<&Path>, shutdown_file: Option<&Path>) -> Vec<u16> {
    let mut entries: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    if let Some(folder) = migrations_dir {
        // Replaces any inherited value: the folder beside THIS server's exe is the
        // only schema that binary was built against.
        entries.retain(|(key, _)| !key.eq_ignore_ascii_case("WMS_MIGRATIONS_DIR"));
        entries.push(("WMS_MIGRATIONS_DIR".into(), folder.as_os_str().to_owned()));
    }
    if let Some(path) = shutdown_file {
        // The manager starts the server without a console, so Ctrl+C is not
        // available; this file is the only in-band stop signal it can deliver.
        // Remove an inherited value first: a stale path from another manager
        // must not make this child watch a file nobody will write.
        entries.retain(|(key, _)| !key.eq_ignore_ascii_case("WMS_SHUTDOWN_FILE"));
        entries.push(("WMS_SHUTDOWN_FILE".into(), path.as_os_str().to_owned()));
    }
    let mut block = entries
        .into_iter()
        .flat_map(|(key, value)| {
            wide_null(&format!(
                "{}={}",
                key.to_string_lossy(),
                value.to_string_lossy()
            ))
        })
        .collect::<Vec<_>>();
    block.push(0);
    block
}

pub fn wide_null(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

fn quote_windows(path: &Path) -> String {
    quote_windows_argument(&path.to_string_lossy())
}

fn quote_windows_argument(argument: &str) -> String {
    if !argument.contains([' ', '\t', '"']) && !argument.is_empty() {
        return argument.to_string();
    }
    let mut output = String::from("\"");
    let mut slashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => slashes += 1,
            '"' => {
                output.push_str(&"\\".repeat(slashes * 2 + 1));
                output.push('"');
                slashes = 0;
            }
            _ => {
                output.push_str(&"\\".repeat(slashes));
                output.push(character);
                slashes = 0;
            }
        }
    }
    output.push_str(&"\\".repeat(slashes * 2));
    output.push('"');
    output
}

pub fn service_status_with(name: &str) -> ServiceSnapshot {
    service_query(name)
}

pub fn service_command_with(name: &str, command: ServiceCommand) -> Result<ServiceControlResult> {
    let current = service_query(name);
    match command {
        ServiceCommand::Start if current.running => Ok(ServiceControlResult {
            service: current,
            message: "The service is already running.".into(),
        }),
        ServiceCommand::Start => {
            service_action(name, true)?;
            Ok(ServiceControlResult {
                service: service_query(name),
                message: "Start request accepted.".into(),
            })
        }
        ServiceCommand::Stop => {
            service_action(name, false)?;
            Ok(ServiceControlResult {
                service: service_query(name),
                message: "Stop request accepted.".into(),
            })
        }
    }
}

fn service_query(name: &str) -> ServiceSnapshot {
    use windows::Win32::System::Services::*;
    match service_open(name, false) {
        Ok(handle) => {
            let mut status = SERVICE_STATUS::default();
            let result = unsafe { QueryServiceStatus(handle, &mut status) };
            let _ = unsafe { CloseServiceHandle(handle) };
            if result.is_ok() {
                let text = service_state_name(status.dwCurrentState.0);
                ServiceSnapshot {
                    name: name.into(),
                    status: text.clone(),
                    exists: true,
                    running: text == "RUNNING",
                    detail: None,
                }
            } else {
                ServiceSnapshot {
                    name: name.into(),
                    status: "ERROR".into(),
                    exists: true,
                    running: false,
                    detail: Some(format!("{result:?}")),
                }
            }
        }
        Err(error) if error.code() == ERROR_ACCESS_DENIED.into() => ServiceSnapshot {
            name: name.into(),
            status: "ACCESS_DENIED".into(),
            exists: true,
            running: false,
            detail: Some("Run the manager as Administrator.".into()),
        },
        Err(_) => ServiceSnapshot {
            name: name.into(),
            status: "NOT_INSTALLED".into(),
            exists: false,
            running: false,
            detail: None,
        },
    }
}

fn service_open(name: &str, change: bool) -> windows::core::Result<SC_HANDLE> {
    use windows::Win32::System::Services::*;
    let name = wide_null(name);
    unsafe {
        let manager = OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?;
        let manager = ServiceHandle(manager);
        OpenServiceW(
            manager.0,
            PCWSTR(name.as_ptr()),
            SERVICE_QUERY_STATUS
                | if change {
                    SERVICE_START | SERVICE_STOP
                } else {
                    0
                },
        )
    }
}

struct ServiceHandle(SC_HANDLE);
impl Drop for ServiceHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Services::CloseServiceHandle(self.0);
        }
    }
}

fn service_action(name: &str, start: bool) -> Result<()> {
    use windows::Win32::System::Services::*;
    let service = service_open(name, true).map_err(|error| {
        if error.code() == ERROR_ACCESS_DENIED.into() {
            Error::Message("Administrator privileges are required to control PostgreSQL.".into())
        } else {
            Error::Message(format!("OpenService failed: {error}"))
        }
    })?;
    let service = ServiceHandle(service);
    let result = unsafe {
        if start {
            StartServiceW(service.0, None)
        } else {
            let mut status = SERVICE_STATUS::default();
            ControlService(service.0, SERVICE_CONTROL_STOP, &mut status)
        }
    };
    result.map_err(|error| Error::Message(format!("Service control failed: {error}")))
}

fn service_state_name(state: u32) -> String {
    match state {
        1 => "STOPPED",
        2 => "START_PENDING",
        3 => "STOP_PENDING",
        4 => "RUNNING",
        5 => "CONTINUE_PENDING",
        6 => "PAUSE_PENDING",
        7 => "PAUSED",
        _ => "UNKNOWN",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_state_decodes_the_panels_shared_row_shape() {
        // The .NET panel keeps its own WMS.Server PID under the SAME
        // admin_state key (`wms.server.process`) with the shape
        // {"pid":..,"startedAt":".."} (WmsServerProcessManager.ProcessState).
        // The manager must read that row without error and keep its own extra
        // fields when it writes; decide_start then safely refuses a row whose
        // executable it cannot verify.
        let panel_row = r#"{"pid":4242,"startedAt":"2026-11-28T02:00:00Z"}"#;
        let state: ProcessState = serde_json::from_str(panel_row).unwrap();
        assert_eq!(state.pid, 4242);
        assert_eq!(state.executable, PathBuf::new());
        assert_eq!(state.started_at_unix, 0);
        assert_eq!(state.started_at.as_deref(), Some("2026-11-28T02:00:00Z"));

        // The manager's own shape still round-trips untouched.
        let manager_row = r#"{"pid":7,"executable":"D:\\w\\WMS.Server.exe","started_at_unix":99}"#;
        let state: ProcessState = serde_json::from_str(manager_row).unwrap();
        assert_eq!(state.pid, 7);
        assert_eq!(state.started_at_unix, 99);

        // Writing manager state must preserve the panel's camelCase contract;
        // extra ownership fields are ignored by System.Text.Json, while a null
        // StartedAt would violate the panel's non-nullable DateTime binding.
        let written = ProcessState {
            pid: 7,
            executable: PathBuf::from(r"D:\w\WMS.Server.exe"),
            started_at_unix: 99,
            started_at: Some(
                chrono::DateTime::from_timestamp(99, 0)
                    .unwrap()
                    .to_rfc3339(),
            ),
        };
        let json = serde_json::to_value(&written).unwrap();
        assert_eq!(json["pid"], 7);
        assert_eq!(json["startedAt"], "1970-01-01T00:01:39+00:00");
        let panel_shape: PanelProcessState = serde_json::from_value(json).unwrap();
        assert_eq!(panel_shape.pid, 7);
        assert_eq!(panel_shape.started_at.timestamp(), 99);
    }

    #[derive(Debug, serde::Deserialize)]
    struct PanelProcessState {
        pid: u32,
        #[serde(rename = "startedAt")]
        started_at: chrono::DateTime<chrono::Utc>,
    }

    #[test]
    fn windows_arguments_preserve_spaces_quotes_and_trailing_slashes() {
        assert_eq!(
            quote_windows_argument(r"C:\Program Files\WMS\server.exe"),
            r#""C:\Program Files\WMS\server.exe""#
        );
        assert_eq!(quote_windows_argument("plain"), "plain");
        assert_eq!(quote_windows_argument("a b\\"), r#""a b\\""#);
        assert_eq!(quote_windows_argument("a\"b"), r#""a\"b""#);
    }

    #[test]
    fn detached_job_is_not_killed_on_close() {
        let directory = tempfile::tempdir().unwrap();
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("ping.exe");
        let job = launch_hidden_detached(
            &ping,
            &[
                "127.0.0.1".into(),
                "-n".into(),
                "8".into(),
                "-w".into(),
                "1000".into(),
            ],
            directory.path(),
            &directory.path().join("detached.log"),
        )
        .unwrap();
        let pid = job.process_id;
        assert!(
            process_is_in_job(&job, pid),
            "the launched PID must be in the manager's job"
        );
        assert!(inspect_process(pid).is_some(), "ping.exe must stay alive");
        drop(job);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            inspect_process(pid).is_some(),
            "the detached process must outlive the manager handle"
        );
        let _ = terminate_owned_process(pid);
    }

    #[test]
    fn wait_for_exit_sees_a_process_leave_after_a_graceful_or_forced_stop() {
        let directory = tempfile::tempdir().unwrap();
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("ping.exe");
        let job = launch_hidden_detached(
            &ping,
            &[
                "127.0.0.1".into(),
                "-n".into(),
                "2".into(),
                "-w".into(),
                "1000".into(),
            ],
            directory.path(),
            &directory.path().join("wait.log"),
        )
        .unwrap();
        let pid = job.process_id;
        assert!(!wait_for_exit(pid, Duration::from_millis(10)));
        terminate_owned_process(pid).unwrap();
        assert!(wait_for_exit(pid, Duration::from_secs(5)));
    }

    #[test]
    fn request_shutdown_creates_the_signal_file_even_when_the_folder_is_missing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("server.shutdown");
        request_shutdown(&path).unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn arguments_are_not_a_shell_command_line() {
        let arguments = ["&", "|", "%PATH%", "$(calc)"]
            .map(quote_windows_argument)
            .join(" ");
        assert_eq!(arguments, "& | %PATH% $(calc)");
    }
}

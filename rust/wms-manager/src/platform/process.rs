use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetExitCodeProcess,
    GetProcessTimes, OpenProcess, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use crate::{Error, Result};

use super::wide_null;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct ProcessState {
    pub pid: u32,
    pub executable: PathBuf,
    pub started_at_unix: i64,
    /// ISO-8601 timestamp stored under the shared `wms.server.process` key.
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
    let standard_input = unsafe { GetStdHandle(STD_INPUT_HANDLE) }
        .ok()
        .filter(|handle| !handle.is_invalid() && !handle.0.is_null());
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        // Always use explicit handles so unattended starts write logs reliably.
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
        // The child is not in the job yet, so dropping the job would not kill
        // it; terminate and release both handles explicitly on this failure path.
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
    // Close each handle exactly once; a double CloseHandle can close a recycled handle.
    unsafe {
        let _ = CloseHandle(process.hThread);
        let _ = CloseHandle(process.hProcess);
    }
    if inspect_process(process_id).is_none() {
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
/// the CLI via a session-scoped named Windows mutex.
pub fn acquire_start_lock() -> Result<StartGuard> {
    use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject};
    let name = wide_null("Local\\WMS.Manager.ServerStart");
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
        .map_err(|error| Error::Message(format!("CreateMutexW failed: {error}")))?;
    let waited = unsafe { WaitForSingleObject(handle, INFINITE) };
    // WAIT_ABANDONED means the previous holder died without releasing; Windows
    // hands us ownership for crash recovery.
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
    let mut assigned = BOOL(0);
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
    unsafe { TerminateProcess(guard.0, 1) }
        .map_err(|error| Error::Message(format!("TerminateProcess failed: {error}")))?;
    // Wait on the process handle itself rather than a separate thread-pool wait.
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
                    | windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(SYNCHRONIZE.0),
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

fn quote_windows(path: &Path) -> String {
    quote_windows_argument(&path.to_string_lossy())
}

pub(super) fn quote_windows_argument(argument: &str) -> String {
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

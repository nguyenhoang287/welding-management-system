use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

mod credentials;
mod health;
mod process;
mod service;

pub use credentials::{delete_credential, read_credential, write_credential};
pub use health::{DiskInfo, MachineHealth, machine_health};
pub use process::{
    HiddenJob, JobLimits, ProcessInfo, ProcessState, StartGuard, acquire_start_lock,
    inspect_process, inspect_process_from_job, launch_hidden, launch_hidden_detached,
    launch_hidden_detached_with_env, launch_hidden_with_env, process_is_in_job, request_shutdown,
    terminate_owned_process, wait_for_exit,
};
pub use service::{service_command_with, service_status_with};

pub fn wide_null(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::process::quote_windows_argument;
    use super::*;

    #[test]
    fn process_state_decodes_the_panels_shared_row_shape() {
        let panel_row = r#"{"pid":4242,"startedAt":"2026-11-28T02:00:00Z"}"#;
        let state: ProcessState = serde_json::from_str(panel_row).unwrap();
        assert_eq!(state.pid, 4242);
        assert_eq!(state.executable, PathBuf::new());
        assert_eq!(state.started_at_unix, 0);
        assert_eq!(state.started_at.as_deref(), Some("2026-11-28T02:00:00Z"));

        let manager_row = r#"{"pid":7,"executable":"D:\\w\\WMS.Server.exe","started_at_unix":99}"#;
        let state: ProcessState = serde_json::from_str(manager_row).unwrap();
        assert_eq!(state.pid, 7);
        assert_eq!(state.started_at_unix, 99);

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
        std::thread::sleep(Duration::from_millis(500));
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

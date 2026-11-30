use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessObservation {
    pub recorded_pid: Option<u32>,
    pub recorded_executable: Option<PathBuf>,
    pub recorded_started_at: Option<i64>,
    pub alive: bool,
    pub observed_executable: Option<PathBuf>,
    pub observed_started_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartStatus {
    Started,
    AlreadyRunning,
    NotRunning,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StartDecision {
    Start,
    AlreadyManaged(StartStatus),
    Reject(String),
}

/// A PID alone is not ownership: Windows recycles PIDs. Both the executable and
/// creation time must still match the record written when this manager started it.
pub fn decide_start(
    observation: &ProcessObservation,
    configured_executable: &Path,
) -> StartDecision {
    if !observation.alive {
        return StartDecision::Start;
    }
    if observation.recorded_pid.is_none() {
        return StartDecision::Reject(
            "A server process is running but is not owned by this manager.".into(),
        );
    }
    if !paths_match(
        observation.observed_executable.as_deref(),
        configured_executable,
    ) || !paths_match(
        observation.recorded_executable.as_deref(),
        configured_executable,
    ) || observation.observed_started_at.is_none()
        || observation.observed_started_at != observation.recorded_started_at
    {
        return StartDecision::Reject(
            "The recorded PID now belongs to a different process; stale state was discarded."
                .into(),
        );
    }
    StartDecision::AlreadyManaged(StartStatus::AlreadyRunning)
}

pub fn decide_stop(
    current_process_id: u32,
    observation: &ProcessObservation,
    configured_executable: &Path,
) -> Result<u32, String> {
    let pid = observation
        .recorded_pid
        .ok_or("No process is owned by this manager.")?;
    if pid == current_process_id || pid <= 4 {
        return Err("Refusing to stop a system process or the manager itself.".into());
    }
    if !observation.alive {
        return Err("The managed process has already exited.".into());
    }
    if !paths_match(
        observation.observed_executable.as_deref(),
        configured_executable,
    ) || !paths_match(
        observation.recorded_executable.as_deref(),
        configured_executable,
    ) || observation.observed_started_at.is_none()
        || observation.observed_started_at != observation.recorded_started_at
    {
        return Err(
            "PID ownership check failed (executable or creation time changed); nothing was stopped."
                .into(),
        );
    }
    Ok(pid)
}

pub fn paths_match(left: Option<&Path>, right: &Path) -> bool {
    let Some(left) = left else { return false };
    normalize(left) == normalize(right)
}

fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    // Windows paths are case-insensitive. Lower-casing is used only for this
    // comparison; the original path is still sent to the operating system.
    PathBuf::from(normalized.to_string_lossy().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(pid: u32) -> ProcessObservation {
        let executable: PathBuf = r"D:\deploy\WMS.Server.exe".into();
        let started = 1_764_600_000;
        ProcessObservation {
            recorded_pid: Some(pid),
            recorded_executable: Some(executable.clone()),
            recorded_started_at: Some(started),
            alive: true,
            observed_executable: Some(executable),
            observed_started_at: Some(started),
        }
    }

    #[test]
    fn an_unrecorded_live_process_is_never_taken_over() {
        let mut observation = owned(100);
        observation.recorded_pid = None;
        assert_eq!(
            decide_start(&observation, Path::new(r"D:\deploy\WMS.Server.exe")),
            StartDecision::Reject(
                "A server process is running but is not owned by this manager.".into()
            )
        );
    }

    #[test]
    fn matching_owned_process_is_already_running_and_can_be_stopped() {
        let observation = owned(100);
        let executable = Path::new(r"D:\deploy\WMS.Server.exe");
        assert_eq!(
            decide_start(&observation, executable),
            StartDecision::AlreadyManaged(StartStatus::AlreadyRunning)
        );
        assert_eq!(decide_stop(200, &observation, executable), Ok(100));
    }

    #[test]
    fn recycled_pid_or_replaced_executable_is_refused() {
        let mut observation = owned(100);
        observation.recorded_started_at = Some(observation.observed_started_at.unwrap() - 1);
        assert!(decide_stop(200, &observation, Path::new(r"D:\deploy\WMS.Server.exe")).is_err());
        observation = owned(100);
        observation.observed_executable = Some(r"D:\deploy\WMS.Other.exe".into());
        assert!(matches!(
            decide_start(&observation, Path::new(r"D:\deploy\WMS.Server.exe")),
            StartDecision::Reject(_)
        ));
    }

    #[test]
    fn system_and_manager_pids_are_never_stopped() {
        let observation = owned(200);
        let executable = Path::new(r"D:\deploy\WMS.Server.exe");
        assert!(decide_stop(200, &observation, executable).is_err());
        let mut observation = owned(4);
        assert!(decide_stop(200, &observation, executable).is_err());
        observation = owned(0);
        assert!(decide_stop(200, &observation, executable).is_err());
    }
}

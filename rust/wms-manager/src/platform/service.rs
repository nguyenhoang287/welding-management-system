use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::System::Services::SC_HANDLE;
use windows::core::PCWSTR;

use crate::core::{ServiceCommand, ServiceControlResult, ServiceSnapshot};
use crate::{Error, Result};

use super::wide_null;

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

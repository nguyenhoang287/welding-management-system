use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_SESSION, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

use crate::{Error, Result};

use super::wide_null;

/// Store a manager session blob in Windows Credential Manager. The blob contains
/// an opaque token, never a password, and is readable only by this Windows user.
pub fn write_credential(target: &str, value: &[u8]) -> Result<()> {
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
    unsafe {
        CredFree(credential.cast());
    }
    Ok(bytes)
}

pub fn delete_credential(target: &str) -> Result<()> {
    let target = wide_null(target);
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, Some(0)) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERROR_NOT_FOUND.into() => Ok(()),
        Err(error) => Err(Error::Message(format!(
            "Could not remove the manager session: {error}"
        ))),
    }
}

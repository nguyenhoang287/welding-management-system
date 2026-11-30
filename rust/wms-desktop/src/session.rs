use serde::{Deserialize, Serialize};
use wms_contract::SessionTokens;

const SERVICE: &str = "WMS.Desktop.Rust";
const SESSION_KEY: &str = "session";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSession {
    pub base_url: String,
    pub tokens: SessionTokens,
}

pub fn save(session: &StoredSession) -> Result<(), String> {
    let entry = keyring::Entry::new(SERVICE, SESSION_KEY).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(session).map_err(|e| e.to_string())?;
    entry
        .set_password(&String::from_utf8_lossy(&bytes))
        .map_err(|e| e.to_string())
}

pub fn load() -> Result<Option<StoredSession>, String> {
    let entry = keyring::Entry::new(SERVICE, SESSION_KEY).map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(value) => serde_json::from_str(&value)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

pub fn clear() -> Result<(), String> {
    let entry = keyring::Entry::new(SERVICE, SESSION_KEY).map_err(|e| e.to_string())?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

//! Immutable launch policy for a disposable, loopback-only QA profile.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use uuid::Uuid;
use wms_api::{ApiFailure, WmsApi};
use wms_storage::SqliteStore;
use wms_sync::StorageFailure;

#[derive(Clone, PartialEq)]
pub(crate) struct QaProfile {
    storage: PathBuf,
    port: u16,
    id: Uuid,
}

impl QaProfile {
    /// Missing profile means normal behavior. A present but invalid profile
    /// must terminate startup before opening any normal user state.
    pub(crate) fn from_env() -> Result<Option<Self>, &'static str> {
        let id = std::env::var_os("WMS_DESKTOP_QA_PROFILE");
        let api = std::env::var_os("WMS_API_URL");
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let webview_override = [
            "WEBVIEW2_USER_DATA_FOLDER",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
            "WEBVIEW2_CHANNEL_SEARCH_KIND",
            "WEBVIEW2_RELEASE_CHANNELS",
            "WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER",
            "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
        ]
        .iter()
        .any(|name| std::env::var_os(name).is_some());
        Self::parse(
            id.as_deref(),
            api.as_deref(),
            local.as_deref(),
            webview_override,
        )
        .and_then(|parsed| verify_policy_if_qa(parsed, webview_policy_override))
    }

    fn parse(
        id: Option<&OsStr>,
        api: Option<&OsStr>,
        local: Option<&Path>,
        webview_override: bool,
    ) -> Result<Option<Self>, &'static str> {
        let Some(id) = id else {
            return Ok(None);
        };
        let id = id
            .to_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .filter(|id| !id.is_nil())
            .ok_or("WMS_DESKTOP_QA_PROFILE must be a non-nil UUID.")?;
        if webview_override {
            return Err("Remove WEBVIEW2_* environment overrides before WMS QA startup.");
        }
        let port_text = api
            .and_then(OsStr::to_str)
            .and_then(|s| s.strip_prefix("http://127.0.0.1:"))
            .ok_or("QA requires WMS_API_URL=http://127.0.0.1:<fixture-port>.")?;
        let port = port_text
            .parse::<u16>()
            .ok()
            .filter(|port| {
                *port > 1024
                    && port_text == port.to_string()
                    && format!("http://127.0.0.1:{port}") != crate::DEFAULT_API
            })
            .ok_or("QA needs an explicit high fixture port, not the default WMS port.")?;
        let local = local
            .filter(|path| path.is_absolute())
            .ok_or("QA requires an absolute LOCALAPPDATA directory.")?;
        let storage = local
            .join("WMS-QA")
            .join(id.to_string())
            .join(port.to_string());
        Ok(Some(Self { storage, port, id }))
    }

    pub(crate) fn client(&self) -> Result<WmsApi, ApiFailure> {
        WmsApi::new_loopback_only(self.port)
    }

    pub(crate) fn window_title(&self, title: String) -> String {
        format!("{title} [QA {} :{}]", &self.id.to_string()[..8], self.port)
    }

    pub(crate) fn webview_directory(&self) -> PathBuf {
        self.storage.join("webview")
    }

    pub(crate) fn log_path(&self) -> PathBuf {
        self.storage.join("logs").join("desktop.log")
    }

    fn user_database(&self, user_id: i64) -> PathBuf {
        self.storage.join("users").join(format!("{user_id}.db"))
    }

    pub(crate) fn open_user(&self, user_id: i64) -> Result<SqliteStore, StorageFailure> {
        let path = self.user_database(user_id);
        std::fs::create_dir_all(self.storage.join("users")).map_err(StorageFailure::Io)?;
        SqliteStore::open(path)
    }
}

/// QA does not try to predict WebView2's app-ID precedence. Any relevant policy
/// key, even an unrelated application's key, requires a clean QA host.
fn verify_policy_if_qa(
    profile: Option<QaProfile>,
    probe: impl FnOnce() -> Result<bool, ()>,
) -> Result<Option<QaProfile>, &'static str> {
    if profile.is_some() {
        match probe() {
            Ok(false) => {}
            Ok(true) => {
                return Err(
                    "WebView2 policy overrides detected. Use a policy-free Windows host for WMS QA.",
                );
            }
            Err(()) => {
                return Err("Unable to verify WebView2 policy. WMS QA startup was stopped.");
            }
        }
    }
    Ok(profile)
}

#[cfg(windows)]
fn webview_policy_override() -> Result<bool, ()> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_32KEY,
        KEY_WOW64_64KEY, RegCloseKey, RegOpenKeyExW,
    };
    use windows::core::PCWSTR;

    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            for leaf in [
                "BrowserExecutableFolder",
                "ChannelSearchKind",
                "ReleaseChannels",
                "AdditionalBrowserArguments",
                "UserDataFolder",
            ] {
                let path: Vec<u16> = format!(r"Software\Policies\Microsoft\Edge\WebView2\{leaf}")
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let mut key = HKEY::default();
                // SAFETY: the NUL-terminated UTF-16 buffer and writable handle out-parameter
                // stay alive for the call. The predefined root handle is not owned here.
                let status = unsafe {
                    RegOpenKeyExW(
                        root,
                        PCWSTR::from_raw(path.as_ptr()),
                        None,
                        KEY_QUERY_VALUE | view,
                        &mut key,
                    )
                };
                match status {
                    ERROR_SUCCESS => {
                        // SAFETY: successful RegOpenKeyExW returned an owned subkey handle.
                        let _ = unsafe { RegCloseKey(key) };
                        return Ok(true);
                    }
                    ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => {}
                    _ => return Err(()),
                }
            }
        }
    }
    Ok(false)
}

#[cfg(not(windows))]
fn webview_policy_override() -> Result<bool, ()> {
    // WebView2 and its Windows registry policy do not exist on these targets.
    Ok(false)
}

/// Wrap for Dioxus context: normal startup intentionally has no QA profile.
#[derive(Clone)]
pub(crate) struct LaunchMode(pub(crate) Option<QaProfile>);

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "00000000-0000-4000-8000-000000000001";
    const TWO: &str = "00000000-0000-4000-8000-000000000002";

    #[test]
    fn qa_absent_leaves_normal_startup_unchanged() {
        let external = Some(OsStr::new("https://wms.example.invalid"));
        assert!(
            QaProfile::parse(None, external, None, true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn qa_requires_an_explicit_canonical_fixture_origin() {
        let local = tempfile::tempdir().unwrap();
        for url in [
            None,
            Some(""),
            Some(crate::DEFAULT_API),
            Some("http://127.0.0.1:0"),
            Some("http://127.0.0.1:08080"),
            Some("http://127.0.0.1:65536"),
            Some("http://127.0.0.1:61234/path"),
            Some("http://127.0.0.1:61234/"),
            Some("http://127.0.0.1:61234?x=1"),
            Some("http://localhost:61234"),
            Some("https://wms.example.invalid:61234"),
        ] {
            assert!(
                QaProfile::parse(
                    Some(OsStr::new(ONE)),
                    url.map(OsStr::new),
                    Some(local.path()),
                    false,
                )
                .is_err(),
                "{url:?}"
            );
        }
        for id in ["", "not-a-uuid", "00000000-0000-0000-0000-000000000000"] {
            assert!(
                QaProfile::parse(
                    Some(OsStr::new(id)),
                    Some(OsStr::new("http://127.0.0.1:61234")),
                    Some(local.path()),
                    false,
                )
                .is_err(),
                "{id:?}"
            );
        }
        assert!(
            QaProfile::parse(
                Some(OsStr::new(ONE)),
                Some(OsStr::new("http://127.0.0.1:61234")),
                Some(local.path()),
                true,
            )
            .is_err()
        );
    }

    #[test]
    fn qa_webview_policy_is_fail_closed_without_affecting_normal_startup() {
        let local = tempfile::tempdir().unwrap();
        let valid = || {
            QaProfile::parse(
                Some(OsStr::new(ONE)),
                Some(OsStr::new("http://127.0.0.1:61234")),
                Some(local.path()),
                false,
            )
            .unwrap()
        };
        assert!(
            verify_policy_if_qa(None, || panic!("normal startup must not probe QA policy"))
                .unwrap()
                .is_none()
        );
        assert!(
            verify_policy_if_qa(valid(), || Ok(false))
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            verify_policy_if_qa(valid(), || Ok(true)),
            Err("WebView2 policy overrides detected. Use a policy-free Windows host for WMS QA.")
        ));
        assert!(matches!(
            verify_policy_if_qa(valid(), || Err(())),
            Err("Unable to verify WebView2 policy. WMS QA startup was stopped.")
        ));
        assert!(!local.path().join("WMS-QA").exists());
        assert!(!local.path().join("WMS").exists());
    }

    #[test]
    fn qa_partitions_users_ports_and_profiles_without_using_normal_state() {
        let local = tempfile::tempdir().unwrap();
        let profile = |id, url| {
            QaProfile::parse(
                Some(OsStr::new(id)),
                Some(OsStr::new(url)),
                Some(local.path()),
                false,
            )
            .unwrap()
            .unwrap()
        };
        let a = profile(ONE, "http://127.0.0.1:61234");
        let b = profile(TWO, "http://127.0.0.1:61234");
        let other_server = profile(ONE, "http://127.0.0.1:61235");
        let first = a.user_database(7);
        let _ = a.open_user(7).unwrap();
        assert!(first.is_file());
        assert_eq!(
            first,
            profile(ONE, "http://127.0.0.1:61234").user_database(7)
        );
        assert_ne!(first, a.user_database(8));
        assert_ne!(first, b.user_database(7));
        assert_ne!(first, other_server.user_database(7));
        assert_ne!(a.webview_directory(), b.webview_directory());
        assert_ne!(a.log_path(), b.log_path());
        assert!(!local.path().join("WMS").exists());
    }
}

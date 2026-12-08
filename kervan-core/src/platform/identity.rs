//! Process identity and home-workspace visibility diagnostics (#940).
//!
//! Surfaces who the daemon is running as (OS principal + whether it is a
//! privileged service account without user credentials) and whether the active
//! workspace directory is present/accessible at startup. Never shells out.

use std::path::Path;

/// Snapshot of daemon execution identity and home workspace visibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupIdentity {
    pub principal: String,
    pub is_system_service: bool,
    pub kervan_home: Option<String>,
    pub workspace_status: &'static str,
}

/// Resolve the OS principal running this daemon process without spawning a
/// subprocess.
pub fn current_principal() -> (String, bool) {
    #[cfg(windows)]
    {
        windows_impl::current_principal()
    }
    #[cfg(unix)]
    {
        let user = std::env::var("USER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        (user, false)
    }
    #[cfg(not(any(windows, unix)))]
    {
        ("unknown".to_string(), false)
    }
}

/// Conservative LocalSystem detection for the environment-only fallback path.
///
/// When the Win32 token lookup fails under LocalSystem, `USERDOMAIN` is not
/// guaranteed to be `NT AUTHORITY` — it can be empty, the machine name, or
/// otherwise non-canonical — so matching the combined name against
/// `NT AUTHORITY\SYSTEM` alone suppresses the credential-scope warning. A
/// `SYSTEM` account name is enough to warn: warning on an unusual account
/// named SYSTEM is harmless, while missing a real service account leaves the
/// operator unaware that Credential Manager / gh auth are unavailable.
#[cfg(any(windows, test))]
fn is_env_system_service(name: &str) -> bool {
    name.eq_ignore_ascii_case("NT AUTHORITY\\SYSTEM")
        || name
            .rsplit('\\')
            .next()
            .is_some_and(|account| account.eq_ignore_ascii_case("SYSTEM"))
}

/// Describe whether `<kervan_home>/workspace` currently exists and can be read
/// by this process.
pub fn workspace_status_for_home(home: Option<&Path>) -> &'static str {
    let Some(root) = home else {
        return "unset";
    };
    let ws = root.join("workspace");
    match ws.try_exists() {
        Ok(false) => "not-created-yet",
        Ok(true) => match std::fs::read_dir(&ws) {
            Ok(_) => "readable",
            Err(_) => "unreadable",
        },
        Err(_) => "unreadable",
    }
}

/// Build the structured identity snapshot for startup logging.
pub fn collect_startup_identity(home: Option<&Path>) -> StartupIdentity {
    let (principal, is_system_service) = current_principal();
    StartupIdentity {
        principal,
        is_system_service,
        kervan_home: home.map(|p| p.display().to_string()),
        workspace_status: workspace_status_for_home(home),
    }
}

/// Format a concise startup identity summary line suitable for daemon logs.
pub fn format_startup_identity(id: &StartupIdentity) -> String {
    let home = id.kervan_home.as_deref().unwrap_or("<unset>");
    let cred_note = if id.is_system_service {
        " credential_scope=machine (operator Windows Credential Manager / gh auth unavailable; prefer -Mode ScheduledTask for interactive user credentials)"
    } else {
        ""
    };
    format!(
        "[startup] identity={} kervan_home={} workspace={}{}",
        id.principal, home, id.workspace_status, cred_note
    )
}

/// Convenience helper for daemon boot logging.
pub fn startup_identity_summary() -> String {
    let home = crate::brand_home::home_opt();
    format_startup_identity(&collect_startup_identity(home.as_deref()))
}

#[cfg(windows)]
mod windows_impl {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, TokenUser, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const SYSTEM_SID: &str = "S-1-5-18";

    pub(super) fn current_principal() -> (String, bool) {
        // Fallback if Win32 token lookup fails. Use the conservative helper so
        // a LocalSystem daemon still reports is_system_service=true even when
        // USERDOMAIN is missing or non-canonical.
        let env_fallback = || {
            let user = std::env::var("USERNAME").unwrap_or_else(|_| "unknown".into());
            let name = match std::env::var("USERDOMAIN") {
                Ok(dom) if !dom.trim().is_empty() => format!("{dom}\\{user}"),
                _ => user,
            };
            let is_sys = super::is_env_system_service(&name);
            (name, is_sys)
        };

        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return env_fallback();
            }
            let result = read_token_user(token).unwrap_or_else(env_fallback);
            CloseHandle(token);
            result
        }
    }

    unsafe fn read_token_user(
        token: windows_sys::Win32::Foundation::HANDLE,
    ) -> Option<(String, bool)> {
        let mut needed: u32 = 0;
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
        if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return None;
        }
        let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
        let sid = user.User.Sid;

        let mut sid_str_ptr: *mut u16 = std::ptr::null_mut();
        let sid_string = if unsafe { ConvertSidToStringSidW(sid, &mut sid_str_ptr) } != 0
            && !sid_str_ptr.is_null()
        {
            let mut len = 0usize;
            while unsafe { *sid_str_ptr.add(len) } != 0 {
                len += 1;
            }
            let s =
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid_str_ptr, len) });
            unsafe { LocalFree(sid_str_ptr as HLOCAL) };
            Some(s)
        } else {
            None
        };

        let mut name_len: u32 = 0;
        let mut dom_len: u32 = 0;
        let mut use_kind: SID_NAME_USE = 0;
        unsafe {
            LookupAccountSidW(
                std::ptr::null(),
                sid,
                std::ptr::null_mut(),
                &mut name_len,
                std::ptr::null_mut(),
                &mut dom_len,
                &mut use_kind,
            )
        };

        let account = if name_len > 0 {
            let mut name_buf = vec![0u16; name_len as usize];
            let mut dom_buf = vec![0u16; dom_len.max(1) as usize];
            if unsafe {
                LookupAccountSidW(
                    std::ptr::null(),
                    sid,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    dom_buf.as_mut_ptr(),
                    &mut dom_len,
                    &mut use_kind,
                )
            } != 0
            {
                let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let dom = String::from_utf16_lossy(&dom_buf[..dom_len as usize]);
                if dom.is_empty() {
                    name
                } else {
                    format!("{dom}\\{name}")
                }
            } else {
                sid_string.clone().unwrap_or_else(|| "unknown".into())
            }
        } else {
            sid_string.clone().unwrap_or_else(|| "unknown".into())
        };

        let is_system = sid_string.as_deref() == Some(SYSTEM_SID);
        let label = match sid_string {
            Some(s) => format!("{account} ({s})"),
            None => account,
        };
        Some((label, is_system))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn format_startup_identity_highlights_system_service_gap() {
        let sys = StartupIdentity {
            principal: "NT AUTHORITY\\SYSTEM (S-1-5-18)".into(),
            is_system_service: true,
            kervan_home: Some("C:\\ProgramData\\kervan\\home\\.kervan".into()),
            workspace_status: "readable",
        };
        let line = format_startup_identity(&sys);
        assert!(line.contains("identity=NT AUTHORITY\\SYSTEM (S-1-5-18)"));
        assert!(line.contains("credential_scope=machine"));
        assert!(line.contains("-Mode ScheduledTask"));

        let user = StartupIdentity {
            principal: "DOMAIN\\alice (S-1-5-21-1-1001)".into(),
            is_system_service: false,
            kervan_home: Some("C:\\Users\\alice\\.kervan".into()),
            workspace_status: "readable",
        };
        let user_line = format_startup_identity(&user);
        assert!(!user_line.contains("credential_scope=machine"));
    }

    #[test]
    fn workspace_status_reports_missing_and_existing_dirs() {
        assert_eq!(workspace_status_for_home(None), "unset");
        let dir = TempDir::new().unwrap();
        assert_eq!(
            workspace_status_for_home(Some(dir.path())),
            "not-created-yet"
        );
        std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
        assert_eq!(workspace_status_for_home(Some(dir.path())), "readable");
    }

    #[test]
    fn current_principal_returns_non_empty() {
        let (name, _) = current_principal();
        assert!(!name.trim().is_empty());
    }

    #[test]
    fn env_only_fallback_flags_local_system_conservatively() {
        // No test needs to run as SYSTEM: this is the pure detection helper
        // used when the Win32 token lookup is unavailable.
        assert!(is_env_system_service("SYSTEM"));
        assert!(is_env_system_service("system"));
        assert!(is_env_system_service("NT AUTHORITY\\SYSTEM"));
        assert!(is_env_system_service("NT AUTHORITY\\system"));
        // USERDOMAIN under LocalSystem may be empty or the machine name.
        assert!(is_env_system_service("MACHINE\\SYSTEM"));
        assert!(!is_env_system_service("alice"));
        assert!(!is_env_system_service("DOMAIN\\alice"));
        assert!(!is_env_system_service("SYSTEMS"));
        assert!(!is_env_system_service("unknown"));
        assert!(!is_env_system_service(""));
    }
}

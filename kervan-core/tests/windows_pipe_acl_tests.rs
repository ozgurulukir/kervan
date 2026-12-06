// #906: the LocalSystem daemon's named pipe must admit the operator's
// standard session when `KERVAN_PIPE_CLIENT_SID` pins that session's SID, and
// must keep denying every other account. The assertion is the kernel's — a
// connect either opens the pipe or fails with a permission error. Hermetic:
// unique pipe names from a temp dir, no real daemon. Windows-only, because the
// ACE is a named-pipe security descriptor.
#![cfg(windows)]

use kervan_core::platform::ipc::{bind, connect};
use kervan_core::platform::ipc_windows::PIPE_CLIENT_SID_ENV;

/// Std env is process-global: serialize the tests that pin different SIDs.
/// A tokio mutex because the guard is deliberately held across awaits (the
/// env must stay pinned until the test's connects are done).
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn unique_pipe_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos() as u32;
    let tag = nanos ^ (std::process::id() << 16);
    let path = dir.path().join(format!("kervan-{tag:08x}.sock"));
    (dir, path)
}

/// This process's user SID, as `ConvertSidToStringSidW` renders it — the same
/// string form the installer pins.
fn own_sid() -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            panic!("OpenProcessToken failed");
        }
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        if GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut _, len, &mut len) == 0 {
            CloseHandle(token);
            panic!("GetTokenInformation failed");
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut str_ptr: windows_sys::core::PWSTR = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut str_ptr) == 0 {
            CloseHandle(token);
            panic!("ConvertSidToStringSidW failed");
        }
        let mut wlen = 0usize;
        while *str_ptr.add(wlen) != 0 {
            wlen += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(str_ptr, wlen));
        LocalFree(str_ptr as _);
        CloseHandle(token);
        assert!(sid.starts_with("S-1-"), "implausible SID: {sid}");
        sid
    }
}

async fn pin_sid(sid: Option<&str>) -> tokio::sync::MutexGuard<'static, ()> {
    let guard = ENV_LOCK.lock().await;
    match sid {
        Some(s) => std::env::set_var(PIPE_CLIENT_SID_ENV, s),
        None => std::env::remove_var(PIPE_CLIENT_SID_ENV),
    }
    guard
}

#[tokio::test]
async fn pinned_own_sid_admits_the_owner_session() {
    let _env = pin_sid(Some(&own_sid())).await;
    let (_dir, path) = unique_pipe_dir();
    let listener = bind(&path).expect("bind with the own-SID ACE");
    let stream = connect(&path)
        .await
        .expect("the pinned SID is this session's own - the kernel must admit it");
    drop(stream);
    drop(listener);
}

#[tokio::test]
async fn pinned_foreign_sid_denies_this_session() {
    // Valid SID shape, deliberately not ours (a machine-local prefix and RID
    // no real account on a normal host carries): the kernel decides, and this
    // session's token matches no ACE in the protected DACL. A false pass is
    // impossible - the test asserts the error; the only theoretical flake is
    // a false alarm on a host whose token really carries this SID.
    let _env = pin_sid(Some("S-1-5-21-3857484303-1004336348-1399274530-4242")).await;
    let (_dir, path) = unique_pipe_dir();
    let listener = bind(&path).expect("bind with a foreign-SID ACE");
    let attempt = connect(&path).await;
    assert!(
        attempt.is_err(),
        "the kernel must deny a session outside the pinned SID"
    );
    drop(listener);
}

#[tokio::test]
async fn malformed_sid_fails_the_bind_loudly() {
    let _env = pin_sid(Some("S-1-5)(A;;GA;;;S-1-1-0")).await;
    let (_dir, path) = unique_pipe_dir();
    let err = bind(&path).expect_err("a SDDL-injecting pinned SID must fail the bind");
    assert!(
        err.to_string().contains("KERVAN_PIPE_CLIENT_SID"),
        "the error must name the env var, got: {err}"
    );
}

#[tokio::test]
async fn unset_env_keeps_the_crate_default_dacl() {
    let _env = pin_sid(None).await;
    let (_dir, path) = unique_pipe_dir();
    let listener = bind(&path).expect("bind without a pinned SID");
    let stream = connect(&path)
        .await
        .expect("self-connect still works on the token-default DACL");
    drop(stream);
    drop(listener);
}

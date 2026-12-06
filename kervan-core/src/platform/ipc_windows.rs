//! Windows named-pipe hardening for the daemon transport (#906).
//!
//! By default a named pipe carries the creating token's **default DACL**
//! (`SYSTEM` + `Administrators`), so a LocalSystem daemon refuses the
//! operator's standard-session CLI with `connect EPERM`. `KERVAN_PIPE_CLIENT_SID`
//! (pinned by the installer in the service Environment hive to the installing
//! user's SID) adds that one account as a full-control ACE: identity stays at
//! the kernel layer, no protocol-level claim can widen it, and any other local
//! account is still denied by the kernel. Unset keeps the crate default, which
//! is byte-for-byte the historical behavior.

use std::io;

use interprocess::local_socket::ListenerOptions;
use interprocess::os::windows::local_socket::ListenerOptionsExt;
use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use widestring::U16CStr;

/// The env var the installer pins in the service Environment hive (or an
/// operator can set for a foreground daemon): the SID that may connect to
/// this daemon's pipe besides `SYSTEM` and `Administrators`.
pub const PIPE_CLIENT_SID_ENV: &str = "KERVAN_PIPE_CLIENT_SID";

const SYSTEM_SID: &str = "S-1-5-18";
const ADMINS_SID: &str = "S-1-5-32-544";

/// Reject a value that could smuggle SDDL syntax into the descriptor string:
/// only `S-1-<digits>` shapes are accepted. A real SID never carries other
/// characters, and a `(` would inject an ACE — that would hand the pipe to an
/// account of the value's choosing, so validation fails the bind loudly.
fn validate_sid(sid: &str) -> io::Result<()> {
    let valid = sid.len() <= 72
        && sid.starts_with("S-1-")
        && sid.chars().skip(2).all(|c| c.is_ascii_digit() || c == '-');
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{PIPE_CLIENT_SID_ENV} must look like S-1-<subauthorities> (SDDL-injection guard), got: {sid}"
            ),
        ));
    }
    Ok(())
}

/// The pipe's security-descriptor string: protected DACL with `SYSTEM` and
/// `Administrators` full control plus the pinned client SID's ACE. The ACE is
/// load-bearing — the kernel grants the pipe's owner nothing beyond the DACL,
/// and it is what lets the operator's standard session reach a LocalSystem
/// daemon at all.
pub(crate) fn pipe_sddl(client_sid: &str) -> io::Result<String> {
    validate_sid(client_sid)?;
    Ok(format!(
        "D:P(A;;GA;;;{SYSTEM_SID})(A;;GA;;;{ADMINS_SID})(A;;GA;;;{client_sid})"
    ))
}

/// Attach the descriptor to the listener options when [`PIPE_CLIENT_SID_ENV`]
/// is set; unset keeps the crate default (the creating token's default DACL,
/// no descriptor attached at all). A malformed pinned SID fails the bind
/// loudly: the value is installer- or operator-controlled, and silently
/// downgrading the DACL would hide it.
pub(crate) fn apply_client_ace<'o>(
    options: ListenerOptions<'o>,
) -> io::Result<ListenerOptions<'o>> {
    let sid = match std::env::var(PIPE_CLIENT_SID_ENV) {
        Ok(v) if !v.trim().is_empty() => Some(v.trim().to_string()),
        _ => None,
    };
    let Some(sid) = sid else {
        tracing::debug!("pipe DACL: {PIPE_CLIENT_SID_ENV} unset - using the token default DACL");
        return Ok(options);
    };
    let sddl = pipe_sddl(&sid)?;
    let mut wide: Vec<u16> = sddl.encode_utf16().collect();
    wide.push(0);
    let u16c = U16CStr::from_slice_truncate(&wide)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let sd = SecurityDescriptor::deserialize(u16c).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("converting pinned pipe SID to a security descriptor failed: {e}"),
        )
    })?;
    let options = options.security_descriptor(sd);
    // Placed after the attach on purpose: every failure-capable step above
    // sits strictly before this line, so the log can never precede the pin
    // it claims.
    tracing::info!("pipe DACL pinned: ACE for {sid} plus SYSTEM/Administrators");
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::pipe_sddl;

    #[test]
    fn pinned_sid_composes_the_protected_dacl_with_one_ace() {
        assert_eq!(
            pipe_sddl("S-1-5-21-3857484303-1004336348-1399274530-1001").unwrap(),
            "D:P(A;;GA;;;S-1-5-18)(A;;GA;;;S-1-5-32-544)(A;;GA;;;S-1-5-21-3857484303-1004336348-1399274530-1001)"
        );
    }

    #[test]
    fn non_sid_values_are_rejected() {
        assert!(pipe_sddl("nonsense").is_err());
        // A value that starts like a SID but smuggles an extra ACE: the
        // charset guard must reject it, because the expansion would otherwise
        // grant Everyone full control.
        assert!(pipe_sddl("S-1-5)(A;;GA;;;S-1-1-0").is_err());
        assert!(pipe_sddl("").is_err());
    }
}

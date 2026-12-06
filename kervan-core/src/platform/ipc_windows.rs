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
/// `Administrators` full control plus, when pinned, the client SID. Full
/// control is intentional for the operator's own account — the kernel grants
/// the owner nothing on the pipe beyond the DACL, and the ACE is what makes
/// their standard session reach the daemon at all.
pub(crate) fn pipe_sddl(client_sid: Option<&str>) -> io::Result<String> {
    match client_sid {
        None => Ok(format!("D:P(A;;GA;;;{SYSTEM_SID})(A;;GA;;;{ADMINS_SID})")),
        Some(sid) => {
            validate_sid(sid)?;
            Ok(format!(
                "D:P(A;;GA;;;{SYSTEM_SID})(A;;GA;;;{ADMINS_SID})(A;;GA;;;{sid})"
            ))
        }
    }
}

/// Attach the descriptor to the listener options when [`PIPE_CLIENT_SID_ENV`]
/// is set; unset keeps the crate default (the creating token's default DACL).
/// A malformed pinned SID fails the bind loudly: the value is installer- or
/// operator-controlled, and silently downgrading the DACL would hide it.
pub(crate) fn apply_client_ace<'o>(
    options: ListenerOptions<'o>,
) -> io::Result<ListenerOptions<'o>> {
    let sid = match std::env::var(PIPE_CLIENT_SID_ENV) {
        Ok(v) if !v.trim().is_empty() => Some(v.trim().to_string()),
        _ => None,
    };
    let Some(sid) = sid else {
        return Ok(options);
    };
    let sddl = pipe_sddl(Some(&sid))?;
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
    Ok(options.security_descriptor(sd))
}

#[cfg(test)]
mod tests {
    use super::pipe_sddl;

    #[test]
    fn unset_sid_keeps_the_token_default_equivalent_protected_dacl() {
        assert_eq!(
            pipe_sddl(None).unwrap(),
            "D:P(A;;GA;;;S-1-5-18)(A;;GA;;;S-1-5-32-544)"
        );
    }

    #[test]
    fn pinned_sid_adds_exactly_one_ace() {
        assert_eq!(
            pipe_sddl(Some("S-1-5-21-3857484303-1004336348-1399274530-1001")).unwrap(),
            "D:P(A;;GA;;;S-1-5-18)(A;;GA;;;S-1-5-32-544)(A;;GA;;;S-1-5-21-3857484303-1004336348-1399274530-1001)"
        );
    }

    #[test]
    fn non_sid_values_are_rejected() {
        assert!(pipe_sddl(Some("nonsense")).is_err());
        // A value that starts like a SID but smuggles an extra ACE: the
        // charset guard must reject it, because the expansion would otherwise
        // grant Everyone full control.
        assert!(pipe_sddl(Some("S-1-5)(A;;GA;;;S-1-1-0")).is_err());
        assert!(pipe_sddl(Some("")).is_err());
    }
}

/// A structured reason a security check refused its input.
///
/// Every variant's `Display` text is byte-identical to the message the previous
/// `String`-returning checks produced, so logging and operator-facing output do
/// not change. Callers can match on the variant to distinguish denial reasons.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecurityError {
    /// Command substitution nesting exceeded the verifiable depth cap.
    #[error("Command blocked for safety: command nesting is too deep to verify")]
    NestingTooDeep,
    /// A fork-bomb literal was detected.
    #[error("Destructive command: fork bomb detected")]
    ForkBomb,
    /// Untrusted content was piped straight into an interpreter.
    #[error("Dangerous command: piping untrusted content directly into {0}")]
    PipedIntoInterpreter(String),
    /// A `mkfs*` command would format a filesystem.
    #[error("Dangerous command: filesystem formatting (mkfs)")]
    FilesystemFormatting,
    /// A command that is destructive by being invoked (shutdown, fdisk, ...).
    #[error("{0}")]
    BlockedCommand(String),
    /// `init`/`telinit` to a shutdown or reboot runlevel.
    #[error("Dangerous command: init to runlevel {0}")]
    InitRunlevel(String),
    /// A write redirect targets a raw block device.
    #[error("Dangerous command: writing directly to block device {0}")]
    BlockDeviceWrite(String),
    /// A write redirect targets a protected system file.
    #[error("Dangerous command: overwriting {0}")]
    ProtectedWrite(String),
    /// `rm -rf` aimed at the filesystem root or home directory.
    #[error("Destructive command: recursive force-delete of {0}")]
    RecursiveForceDelete(String),
    /// `dd` writing to a raw block device.
    #[error("Dangerous command: dd writing directly to block device {0}")]
    DdBlockDeviceWrite(String),
    /// `chmod` making the filesystem root world-writable.
    #[error("Dangerous command: world-writable permissions on /")]
    WorldWritableRoot,
    /// A credential or API-key pattern in memory content.
    #[error("Memory content rejected: potential API key or credential detected")]
    CredentialDetected,
    /// An invisible Unicode code point in memory content.
    #[error("Memory content rejected: invisible Unicode character U+{0:04X} detected")]
    InvisibleUnicode(u32),
    /// A prompt-injection phrase in memory content.
    #[error("Memory content rejected: prompt-injection pattern '{0}' detected")]
    PromptInjection(String),
}

impl SecurityError {
    /// Stable telemetry key for a shell command refusal (#1403).
    ///
    /// Returns `None` for memory-content errors, which are not command
    /// refusals. The key is derived from the variant alone — never from its
    /// payload — so a refused command's path, argument, or secret can never
    /// enter `telemetry.db`.
    pub fn command_refusal_kind(&self) -> Option<&'static str> {
        match self {
            Self::NestingTooDeep => Some("nesting_too_deep"),
            Self::ForkBomb => Some("fork_bomb"),
            Self::PipedIntoInterpreter(_) => Some("piped_into_interpreter"),
            Self::FilesystemFormatting => Some("filesystem_formatting"),
            Self::BlockedCommand(_) => Some("blocked_command"),
            Self::InitRunlevel(_) => Some("init_runlevel"),
            Self::BlockDeviceWrite(_) => Some("block_device_write"),
            Self::ProtectedWrite(_) => Some("protected_write"),
            Self::RecursiveForceDelete(_) => Some("recursive_force_delete"),
            Self::DdBlockDeviceWrite(_) => Some("dd_block_device_write"),
            Self::WorldWritableRoot => Some("world_writable_root"),
            Self::CredentialDetected | Self::InvisibleUnicode(_) | Self::PromptInjection(_) => None,
        }
    }
}

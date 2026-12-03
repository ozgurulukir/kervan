//! Environment allowlist policy and platform-native shell selection for `BashTool`.

use std::ffi::OsString;

/// Environment variables stripped from every spawned child (Bash calls and
/// MCP server processes alike) so daemon credentials cannot leak into
/// subprocess environments. Explicit per-server `env` entries in mcp.json are
/// applied AFTER this removal and win — the list targets accidental leakage.
pub(crate) const SENSITIVE_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "DEEPSEEK_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "BRAVE_API_KEY",
    "BRAVE_SEARCH_API_KEY",
    "TELEGRAM_BOT_TOKEN",
    "FEISHU_APP_SECRET",
    "FEISHU_APP_ID",
    "WHATSAPP_TOKEN",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "KERVAN_API_KEY",
    "SSH_AUTH_SOCK",
    "KUBECONFIG",
    "DOCKER_HOST",
    "DOCKER_CONFIG",
    "NPM_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AZURE_CLIENT_SECRET",
    "SLACK_BOT_TOKEN",
    "DISCORD_TOKEN",
    "HF_TOKEN",
    "VERCEL_TOKEN",
];

/// Environment variables passed through to a Bash child (issue #443-B).
pub(crate) const SAFE_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "COLORTERM",
    "PWD",
    "TMPDIR",
    "TZ",
    "LANG",
    "LANGUAGE",
    "DISPLAY",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "SSH_TTY",
    "XDG_RUNTIME_DIR",
];

/// Variable-name prefixes passed through wholesale.
pub(crate) const SAFE_ENV_PREFIXES: &[&str] = &["LC_", "XDG_"];

/// Additional Windows environment variables required for `pwsh` and native
/// Windows toolchains to start and resolve system paths after `env_clear()`.
#[cfg(windows)]
pub(crate) const WINDOWS_SAFE_ENV_KEYS: &[&str] = &[
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "PROGRAMDATA",
    "PSMODULEPATH",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
];

pub(crate) fn env_key_eq(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn env_key_starts_with(name: &str, prefix: &str) -> bool {
    #[cfg(windows)]
    {
        name.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    }
    #[cfg(not(windows))]
    {
        name.starts_with(prefix)
    }
}

pub(crate) fn default_path_fallback() -> &'static str {
    #[cfg(windows)]
    {
        r"C:\Windows\System32;C:\Windows"
    }
    #[cfg(not(windows))]
    {
        "/usr/local/bin:/usr/bin:/bin"
    }
}

/// Variables never inherited, even when named in `bash_env_allowlist`.
pub(crate) const NEVER_INHERIT_ENV_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_DEBUG",
    "BASH_ENV",
    "ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "PS4",
    "IFS",
    "PROMPT_COMMAND",
];

/// Select the variables a Bash child inherits.
pub(crate) fn allowed_child_env(
    ambient: &[(OsString, OsString)],
    extra: &[String],
) -> Vec<(OsString, OsString)> {
    let mut selected: Vec<(OsString, OsString)> = Vec::new();
    for (key, value) in ambient {
        let name = key.to_string_lossy();
        let allowlisted = SAFE_ENV_KEYS.iter().any(|k| env_key_eq(name.as_ref(), k))
            || SAFE_ENV_PREFIXES
                .iter()
                .any(|prefix| env_key_starts_with(name.as_ref(), prefix))
            || extra
                .iter()
                .any(|configured| env_key_eq(configured, name.as_ref()));
        // Windows-only additions are folded in as a binding, not as a mutation:
        // `allowlisted = allowlisted || ...` needs `mut` on Windows and is an
        // `unused_mut` error under `clippy -D warnings` everywhere else.
        #[cfg(windows)]
        let allowlisted = allowlisted
            || WINDOWS_SAFE_ENV_KEYS
                .iter()
                .any(|k| env_key_eq(name.as_ref(), k));
        if !allowlisted {
            continue;
        }
        if SENSITIVE_ENV_KEYS
            .iter()
            .any(|sensitive| env_key_eq(sensitive, name.as_ref()))
        {
            continue;
        }
        if NEVER_INHERIT_ENV_KEYS
            .iter()
            .any(|blocked| env_key_eq(blocked, name.as_ref()))
        {
            continue;
        }
        selected.push((key.clone(), value.clone()));
    }
    if !selected
        .iter()
        .any(|(key, _)| env_key_eq(&key.to_string_lossy(), "PATH"))
    {
        selected.push((
            OsString::from("PATH"),
            OsString::from(default_path_fallback()),
        ));
    }
    selected
}

/// Environment variables that commonly steer builds and toolchains.
pub const BUILD_ENV_OF_INTEREST: &[&str] = &[
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "CPPFLAGS",
    "LDFLAGS",
    "RUSTFLAGS",
    "PKG_CONFIG_PATH",
    "GOPATH",
    "GOFLAGS",
    "JAVA_HOME",
    "MAVEN_OPTS",
    "GRADLE_OPTS",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "NIX_PATH",
    "NIX_PROFILES",
    "KUBECONFIG",
    "SSH_AUTH_SOCK",
    "DOCKER_HOST",
    "AWS_PROFILE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// The gap between the daemon's environment and what a Bash child inherits.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnvAllowlistGaps {
    /// Set for the daemon, absent from children, and addable via `bash_env_allowlist`.
    pub addable: Vec<String>,
    /// Set for the daemon, absent from children, and never addable.
    pub blocked: Vec<String>,
}

impl EnvAllowlistGaps {
    pub fn is_empty(&self) -> bool {
        self.addable.is_empty() && self.blocked.is_empty()
    }
}

/// Compare `ambient` against the allowlist policy for build variables.
pub fn env_allowlist_gaps(ambient: &[(OsString, OsString)]) -> EnvAllowlistGaps {
    let extra = crate::config::bash_env_allowlist_extra();
    let mut gaps = EnvAllowlistGaps::default();

    for name in BUILD_ENV_OF_INTEREST {
        if !ambient.iter().any(|(key, _)| key.to_str() == Some(*name)) {
            continue;
        }
        let candidate = [(OsString::from(*name), OsString::from(""))];
        let inherited = allowed_child_env(&candidate, &extra)
            .iter()
            .any(|(key, _)| key.to_str() == Some(*name));
        if inherited {
            continue;
        }
        if crate::config::ignored_bash_env_allowlist_names(&[(*name).to_string()]).is_empty() {
            gaps.addable.push((*name).to_string());
        } else {
            gaps.blocked.push((*name).to_string());
        }
    }
    gaps
}

/// Platform-native direct shell program and prefix arguments.
///
/// On Windows, spawns `pwsh -NoProfile -NonInteractive -Command <cmd>`.
/// On Unix, spawns `/bin/bash -c <cmd>`.
pub(crate) fn direct_shell_command(raw_command: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        (
            "pwsh".to_string(),
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                raw_command.to_string(),
            ],
        )
    }
    #[cfg(not(windows))]
    {
        (
            "/bin/bash".to_string(),
            vec!["-c".to_string(), raw_command.to_string()],
        )
    }
}

/// Same as `direct_shell_command`, flattened into a single argv `Vec<String>`.
pub(crate) fn direct_shell_command_args(raw_command: &str) -> Vec<String> {
    let (program, mut args) = direct_shell_command(raw_command);
    let mut full = Vec::with_capacity(1 + args.len());
    full.push(program);
    full.append(&mut args);
    full
}

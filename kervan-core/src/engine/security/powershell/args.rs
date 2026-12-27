//! PowerShell argv splitting and target classification.
//!
//! PowerShell uses `\` as a path separator (`` ` `` is the escape) and its
//! destructive rules depend on Windows drive roots, env vars, and registry
//! hives, so this layer is separate from the POSIX tokenizer in `security.rs`.

const BCDEDIT_DESTRUCTIVE: &[&str] = &[
    "/delete",
    "/deletevalue",
    "/create",
    "/copy",
    "/set",
    "/import",
    "/reorder",
    "/bootsequence",
    "/default",
];
const REGISTRY_HIVES: &[&str] = &[
    "hklm:",
    "hkcu:",
    "hkcr:",
    "hku:",
    "hkcc:",
    "registry::hkey_local_machine",
    "registry::hkey_current_user",
    "registry::hkey_classes_root",
    "registry::hkey_users",
    "registry::hkey_current_config",
];

/// Split PowerShell argv the way PowerShell does: `\` is a path separator, not
/// an escape (`` ` `` is), so `tokenize`'s backslash-stripping would collapse
/// `C:\Users` into `C:Users` and hide the target.
pub(super) fn ps_tokenize(segment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut have_token = false;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == '`' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                have_token = true;
            }
            '`' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    have_token = true;
                }
            }
            c if c.is_whitespace() => {
                if have_token {
                    out.push(std::mem::take(&mut current));
                    have_token = false;
                }
            }
            _ => {
                current.push(c);
                have_token = true;
            }
        }
    }
    if have_token {
        out.push(current);
    }
    out
}

pub(super) fn normalize_exe(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).to_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

/// Program strings carried by `pwsh -Command` / `-c` (case-insensitive).
pub(super) fn powershell_payloads(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let lower = args[i].to_lowercase();
        let flag = lower.trim_start_matches('-');
        if flag == "c" || flag == "command" {
            let value_start = flag.len() + usize::from(lower.starts_with("--")) + 1;
            let attached = args[i].get(value_start..).filter(|s| !s.is_empty());
            let mut payload = attached.unwrap_or("").to_string();
            if attached.is_none() {
                i += 1;
                if i < args.len() {
                    payload = args[i].clone();
                }
            }
            let tail = args.get(i + 1..).unwrap_or_default().join(" ");
            if !tail.trim().is_empty() {
                if !payload.is_empty() {
                    payload.push(' ');
                }
                payload.push_str(&tail);
            }
            if !payload.trim().is_empty() {
                out.push(payload);
            }
            break;
        }
        i += 1;
    }
    out
}

/// Program strings carried by `cmd /c` / `cmd /k`.
pub(super) fn cmd_payloads(args: &[String]) -> Vec<String> {
    for (i, arg) in args.iter().enumerate() {
        let lower = arg.to_lowercase();
        if lower == "/c" || lower == "/k" {
            let payload = args[i + 1..].join(" ").trim().trim_matches('"').to_string();
            if !payload.is_empty() {
                return vec![payload];
            }
        }
    }
    Vec::new()
}

pub(super) fn is_bcdedit_destructive(lower: &str) -> bool {
    BCDEDIT_DESTRUCTIVE.contains(&lower)
}

/// `-Recurse` (including unambiguous prefixes and `-r`), or cmd's `/s`.
pub(super) fn is_recursive_flag(lower: &str) -> bool {
    let Some(rest) = lower.strip_prefix(['-', '/']) else {
        return false;
    };
    if rest == "r" || rest == "s" {
        return true;
    }
    // Bundled POSIX-style short flags (`rm -rf C:\`) also signal recursion.
    if !lower.starts_with("--")
        && rest.len() <= 4
        && rest.contains('r')
        && rest.chars().all(|c| matches!(c, 'r' | 'f' | 'o'))
    {
        return true;
    }
    rest.starts_with("recurs") || (rest.len() >= 3 && "recurse".starts_with(rest))
}

/// Positional and `-Path`/`-LiteralPath` operands of `Remove-Item`.
pub(super) fn remove_item_targets(args: &[String]) -> Vec<String> {
    let mut targets = Vec::new();
    for arg in args {
        let is_flag = arg.starts_with('-')
            || (arg.starts_with('/')
                && arg.len() <= 3
                && arg[1..].chars().all(|c| c.is_ascii_alphabetic()));
        if is_flag {
            if let Some((flag, value)) = arg.split_once(':') {
                let flag = flag.to_lowercase();
                if matches!(flag.as_str(), "-path" | "-literalpath" | "/path") && !value.is_empty()
                {
                    targets.push(value.to_string());
                }
            }
            continue;
        }
        targets.push(arg.clone());
    }
    targets
}

/// Drive roots, user/system roots, and their top-level globs.
pub(super) fn is_dangerous_delete_target(target: &str) -> bool {
    let lower = target.trim().to_lowercase().replace('/', "\\");
    let path = lower
        .strip_prefix("\\\\?\\")
        .or_else(|| lower.strip_prefix("\\\\.\\"))
        .unwrap_or(&lower);
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &path[2..];
        if matches!(rest, "" | "\\" | "\\*" | "\\*.*") {
            return true;
        }
    }
    let bare = path.trim_end_matches(['\\', '*']);
    if matches!(
        bare,
        "$home"
            | "${home}"
            | "$env:home"
            | "$env:userprofile"
            | "$env:systemroot"
            | "$env:windir"
            | "%userprofile%"
            | "%systemroot%"
            | "c:\\windows"
    ) {
        return true;
    }
    let bytes = bare.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive_rest = &bare[2..];
        if matches!(drive_rest, "\\users" | "\\users\\") {
            return true;
        }
        // `<drive>:\Users\<name>` is a user's home directory; deeper paths are not.
        if let Some(after_users) = drive_rest.strip_prefix("\\users\\") {
            return !after_users.trim_end_matches(['\\', '*']).is_empty()
                && !after_users.contains('\\');
        }
    }
    false
}

pub(super) fn is_registry_hive(target: &str) -> bool {
    let lower = target.trim().to_lowercase();
    REGISTRY_HIVES
        .iter()
        .any(|hive| lower == *hive || lower.starts_with(&format!("{hive}\\")))
}

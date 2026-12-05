//! Arithmetic-span stripping for the shell-usage parser (#886).

use super::skip_paren_span;

/// Remove balanced `$(( … ))` arithmetic spans (quote-aware), leaving `$(...)`
/// and quoted text intact. The body never reaches `split_segments`.
pub(super) fn strip_arithmetic(cmd: &str) -> String {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out = String::with_capacity(cmd.len());
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' && q == '"' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                out.push(c);
                i += 1;
            }
            '\\' => {
                out.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '$' if chars.get(i + 1) == Some(&'(') && chars.get(i + 2) == Some(&'(') => {
                out.push(' ');
                i = skip_paren_span(&chars, i);
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

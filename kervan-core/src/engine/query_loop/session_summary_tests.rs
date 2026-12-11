use super::*;

#[test]
fn test_tail_chars_short_input_passthrough() {
    assert_eq!(tail_chars("hello", 100), "hello");
    assert_eq!(tail_chars("", 10), "");
}

#[test]
fn test_tail_chars_keeps_tail_and_marks_omission() {
    let text = "a".repeat(300);
    let out = tail_chars(&text, 100);
    assert!(out.starts_with("[...earlier conversation omitted...]\n"));
    let body = out.lines().nth(1).unwrap();
    assert_eq!(body.len(), 100);
    assert!(text.ends_with(body));
}

#[test]
fn test_tail_chars_cuts_at_char_boundary() {
    // 'é' is two bytes; a naive byte cut would split it.
    let text = "é".repeat(150);
    let out = tail_chars(&text, 100);
    let body = out.lines().nth(1).unwrap();
    assert_eq!(body.chars().count(), 50);
    assert!(text.ends_with(body));
}

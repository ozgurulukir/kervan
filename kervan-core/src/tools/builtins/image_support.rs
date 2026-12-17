//! Shared image-result helpers (#1194): one base64 encoder for both stateless
//! image tools and one honest char budget for inline image results.

/// Effective default result budget: the executor applies
/// `min(tool_cap, config::tool_output_threshold())`, so a 10 MB declaration
/// was inert. Oversize base64 payloads are persisted as pointers instead.
pub const IMAGE_RESULT_MAX_CHARS: usize = 200_000;

pub fn base64_encode_bytes(bytes: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        result.push(CHARS[((triple >> 18) & 0x3F) as usize] as char);
        result.push(CHARS[((triple >> 12) & 0x3F) as usize] as char);
        result.push(if chunk.len() > 1 {
            CHARS[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        result.push(if chunk.len() > 2 {
            CHARS[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_matches_known_vectors_and_cap_is_effective() {
        assert_eq!(base64_encode_bytes(b""), "");
        assert_eq!(base64_encode_bytes(b"f"), "Zg==");
        assert_eq!(base64_encode_bytes(b"fo"), "Zm8=");
        assert_eq!(base64_encode_bytes(b"foo"), "Zm9v");
        assert_eq!(base64_encode_bytes(b"foob"), "Zm9vYg==");
        assert!(IMAGE_RESULT_MAX_CHARS <= crate::config::tool_output_threshold());
    }
}

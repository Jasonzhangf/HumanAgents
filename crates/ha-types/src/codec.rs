//! Canonical zero-dependency RFC 4648 Base64 & Base64URL codec shared across all crates.
//! Eliminates duplicate hand-rolled encoders/decoders across `ha-operators` and `ha-runtime`.

const STD_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with_alphabet(input: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
        out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
        out.push(alphabet[((n >> 6) & 0x3f) as usize] as char);
        out.push(alphabet[(n & 0x3f) as usize] as char);
    }
    match chunks.remainder() {
        [a] => {
            let n = (*a as u32) << 16;
            out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
            if pad {
                out.push('=');
                out.push('=');
            }
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 6) & 0x3f) as usize] as char);
            if pad {
                out.push('=');
            }
        }
        _ => {}
    }
    out
}

/// Standard RFC 4648 Base64 encoder with `=` padding.
pub fn base64_encode(input: &[u8]) -> String {
    encode_with_alphabet(input, STD_ALPHABET, true)
}

/// RFC 4648 URL-safe Base64 encoder without padding.
pub fn base64url_encode(input: &[u8]) -> String {
    encode_with_alphabet(input, URL_ALPHABET, false)
}

/// Unified RFC 4648 Base64 / Base64URL decoder (accepts both `+/` and `-_`, optional `=` padding).
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut val = 0u32;
    let mut bits = 0i32;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let d = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err(format!("invalid base64 byte: {b}")),
        };
        val = (val << 6) | (d as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((val >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

/// Alias for URL-safe Base64 decoding.
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, String> {
    base64_decode(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_std_and_url_base64() {
        for sample in [b"".as_slice(), b"f", b"fo", b"foo", b"foob", &[255u8, 254, 0, 1, 2, 3]] {
            let s = base64_encode(sample);
            assert_eq!(base64_decode(&s).unwrap(), sample);
            let u = base64url_encode(sample);
            assert!(!u.contains('='));
            assert_eq!(base64url_decode(&u).unwrap(), sample);
        }
    }
}

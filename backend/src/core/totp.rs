/// Pure-Rust RFC 6238 TOTP (HMAC-SHA1, 30s period, 6 digits) with zero extra dependencies.

const BASE32_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn generate_totp_secret() -> String {
    let mut bytes = [0u8; 20];
    let u1 = *uuid::Uuid::new_v4().as_bytes();
    let u2 = *uuid::Uuid::new_v4().as_bytes();
    bytes[..16].copy_from_slice(&u1);
    bytes[16..20].copy_from_slice(&u2[..4]);
    base32_encode(&bytes)
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn build_otpauth_uri(username: &str, secret: &str) -> String {
    let encoded_user = percent_encode(username);
    format!("otpauth://totp/Seiryu:{encoded_user}?secret={secret}&issuer=Seiryu&digits=6&period=30")
}

/// Verifies a 6-digit TOTP code within a +/-1 time step window and returns the matched
/// counter step if it is strictly greater than `min_exclusive_step` (replay protection).
pub fn verify_totp_step(
    secret_b32: &str,
    code: &str,
    unix_secs: u64,
    min_exclusive_step: Option<u64>,
) -> Option<u64> {
    let trimmed = code.trim();
    if trimmed.len() != 6 || !trimmed.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let secret = base32_decode(secret_b32)?;
    let step = unix_secs / 30;
    let mut prev_ctr: Option<u64> = None;
    for offset in [-1i64, 0, 1] {
        let ctr = (step as i64 + offset).max(0) as u64;
        if prev_ctr == Some(ctr) {
            continue;
        }
        prev_ctr = Some(ctr);
        if min_exclusive_step.is_some_and(|last| ctr <= last) {
            continue;
        }
        let expected = format!("{:06}", hotp(&secret, ctr));
        if ct_eq_bytes(expected.as_bytes(), trimmed.as_bytes()) {
            return Some(ctr);
        }
    }
    None
}

pub fn verify_totp_code(secret_b32: &str, code: &str, unix_secs: u64) -> bool {
    verify_totp_step(secret_b32, code, unix_secs, None).is_some()
}

pub fn current_totp_code(secret_b32: &str, unix_secs: u64) -> Option<String> {
    let secret = base32_decode(secret_b32)?;
    Some(format!("{:06}", hotp(&secret, unix_secs / 30)))
}

fn hotp(secret: &[u8], counter: u64) -> u32 {
    let msg = counter.to_be_bytes();
    let digest = hmac_sha1(secret, &msg);
    let offset = (digest[19] & 0x0f) as usize;
    let bin_code = ((digest[offset] as u32 & 0x7f) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    bin_code % 1_000_000
}

pub(crate) fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1(key);
        k[..20].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }

    let mut i_pad = [0x36u8; 64];
    let mut o_pad = [0x5cu8; 64];
    for i in 0..64 {
        i_pad[i] ^= k[i];
        o_pad[i] ^= k[i];
    }

    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&i_pad);
    inner.extend_from_slice(data);
    let inner_hash = sha1(&inner);

    let mut outer = Vec::with_capacity(84);
    outer.extend_from_slice(&o_pad);
    outer.extend_from_slice(&inner_hash);
    sha1(&outer)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_ALPHABET[((buffer >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_ALPHABET[((buffer << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

fn base32_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.bytes() {
        if ch == b'=' || ch == b' ' || ch == b'-' {
            continue;
        }
        let val = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => (ch.to_ascii_uppercase() - b'A') as u32,
            b'2'..=b'7' => (ch - b'2' + 26) as u32,
            _ => return None,
        };
        buffer = (buffer << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_verifies_totp_code() {
        let secret = generate_totp_secret();
        let now = 1_700_000_000u64;
        let code = current_totp_code(&secret, now).unwrap();
        assert_eq!(code.len(), 6);
        assert!(verify_totp_code(&secret, &code, now));
        assert!(verify_totp_code(&secret, &code, now + 29));
        assert!(!verify_totp_code(&secret, "000000", now + 300));

        let step = verify_totp_step(&secret, &code, now, None).expect("matched step");
        assert!(verify_totp_step(&secret, &code, now, Some(step)).is_none());
        let next_code = current_totp_code(&secret, now + 30).unwrap();
        let next_step = verify_totp_step(&secret, &next_code, now + 30, Some(step))
            .expect("next step allowed");
        assert_eq!(next_step, step + 1);
    }

    #[test]
    fn encodes_special_characters_in_otpauth_uri() {
        let uri = build_otpauth_uri("alice & bob?x=1", "JBSWY3DPEHPK3PXP");
        assert_eq!(
            uri,
            "otpauth://totp/Seiryu:alice%20%26%20bob%3Fx%3D1?secret=JBSWY3DPEHPK3PXP&issuer=Seiryu&digits=6&period=30"
        );
    }
}

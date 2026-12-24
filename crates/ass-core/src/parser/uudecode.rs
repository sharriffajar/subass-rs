//! ASS `[Fonts]` offset-33 UUdecoder with strict size and byte-range bounds.

/// Maximum decoded size of a single embedded font (64 MiB).
pub const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum cumulative decoded font bytes per track (256 MiB).
pub const MAX_TRACK_FONT_BYTES: usize = 256 * 1024 * 1024;

/// Decode an ASS offset-33 UUencoded font block into raw bytes.
///
/// Validates every non-whitespace byte is in ASCII `33..=96` and enforces `MAX_FONT_BYTES`.
pub fn decode_ass_font(lines: &[&str]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut group = [0u8; 4];
    let mut g_len = 0usize;

    for raw in lines {
        let line = raw.trim_end_matches(['\r', '\n']);
        for &b in line.as_bytes() {
            if !(33..=96).contains(&b) {
                tracing::warn!(byte = b, "invalid byte in ASS [Fonts] UUencode block");
                return None;
            }
            group[g_len] = b - 33;
            g_len += 1;
            if g_len == 4 {
                if out.len().saturating_add(3) > MAX_FONT_BYTES {
                    tracing::warn!("embedded font exceeds 64 MiB cap");
                    return None;
                }
                out.push((group[0] << 2) | (group[1] >> 4));
                out.push(((group[1] & 0x0F) << 4) | (group[2] >> 2));
                out.push(((group[2] & 0x03) << 6) | group[3]);
                g_len = 0;
            }
        }
    }

    match g_len {
        0 => {}
        2 => {
            if out.len().saturating_add(1) > MAX_FONT_BYTES {
                return None;
            }
            out.push((group[0] << 2) | (group[1] >> 4));
        }
        3 => {
            if out.len().saturating_add(2) > MAX_FONT_BYTES {
                return None;
            }
            out.push((group[0] << 2) | (group[1] >> 4));
            out.push(((group[1] & 0x0F) << 4) | (group[2] >> 2));
        }
        _ => {
            // Single trailing character cannot encode a full byte.
            return None;
        }
    }

    Some(out)
}

/// Encode bytes into ASS offset-33 UUencoded lines (80 chars/line). Useful for fixtures/tests.
pub fn encode_ass_font(data: &[u8]) -> String {
    let mut chars = Vec::with_capacity((data.len() * 4).div_ceil(3));
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        chars.push((b0 >> 2) + 33);
        chars.push((((b0 & 0x03) << 4) | (b1 >> 4)) + 33);
        if chunk.len() >= 2 {
            chars.push((((b1 & 0x0F) << 2) | (b2 >> 6)) + 33);
        }
        if chunk.len() == 3 {
            chars.push((b2 & 0x3F) + 33);
        }
    }
    let mut out = String::with_capacity(chars.len() + chars.len() / 80 + 2);
    for line in chars.chunks(80) {
        out.push_str(std::str::from_utf8(line).unwrap_or(""));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_invalid_bytes() {
        for sample in [
            b"A".as_slice(),
            b"AB".as_slice(),
            b"ABC".as_slice(),
            b"Hello, ASS font!".as_slice(),
        ] {
            let enc = encode_ass_font(sample);
            let lines: Vec<&str> = enc.lines().collect();
            assert_eq!(decode_ass_font(&lines).as_deref(), Some(sample));
        }
        assert!(decode_ass_font(&["\x7f\x7f\x7f\x7f"]).is_none());
        assert!(decode_ass_font(&["!"]).is_none());
    }
}

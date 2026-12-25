#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let payload = &data[1..];
    match data[0] % 6 {
        0 => {
            let _ = subrs_core::parser::parse_script(payload);
        }
        1 => {
            let s = String::from_utf8_lossy(payload);
            let _ = subrs_core::parser::parse_text_runs(&s);
        }
        2 => {
            let s = String::from_utf8_lossy(payload);
            let lines: Vec<&str> = s.lines().collect();
            let _ = subrs_core::parser::decode_ass_font(&lines);
        }
        3 => {
            let mut priv_state = subrs_core::parser::TrackPriv::new();
            let _ = subrs_core::parser::parse_chunk(&mut priv_state, payload, 0, 1000, &[], 0);
        }
        4 => {
            let _ = subrs_core::parser::parse_data(payload, &[], &[]);
        }
        _ => {
            let s = String::from_utf8_lossy(payload);
            let _ = subrs_core::parser::strip_override_blocks(&s);
            let mut priv_state = subrs_core::parser::TrackPriv::new();
            if payload.len() >= 8 {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(&payload[..8]);
                let _ = priv_state.record_read_order(i64::from_le_bytes(buf));
            }
        }
    }
});

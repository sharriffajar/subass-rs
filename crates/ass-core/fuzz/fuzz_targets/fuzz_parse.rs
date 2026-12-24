#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    match data[0] % 3 {
        0 => {
            let _ = ass_core::parser::parse_script(&data[1..]);
        }
        1 => {
            let s = String::from_utf8_lossy(&data[1..]);
            let _ = ass_core::parser::strip_override_blocks(&s);
        }
        _ => {
            let mut priv_state = ass_core::parser::TrackPriv::new();
            if data.len() >= 9 {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(&data[1..9]);
                let _ = priv_state.record_read_order(i64::from_le_bytes(buf));
            }
        }
    }
});

//! Streaming Matroska chunk and `ass_process_data` parsers.

use super::{
    parse_dialogue_line, strip_prefix_ci, EventData, StyleData, TrackPriv, MAX_LINE_BYTES,
    MAX_TRACK_EVENTS,
};

/// Parse a Matroska streaming subtitle chunk (`ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text`).
///
/// Rejects out-of-range/duplicate `ReadOrder`, `duration_ms <= 0`, lines `> 1 MiB`, and tracks at `MAX_TRACK_EVENTS`.
pub fn parse_chunk(
    priv_state: &mut TrackPriv,
    data: &[u8],
    timecode_ms: i64,
    duration_ms: i64,
    styles: &[StyleData],
    current_event_count: usize,
) -> Option<EventData> {
    if data.is_empty() || data.len() > MAX_LINE_BYTES || duration_ms <= 0 {
        return None;
    }
    if current_event_count >= MAX_TRACK_EVENTS {
        tracing::warn!("track event limit reached; rejecting streaming chunk");
        return None;
    }
    let line = String::from_utf8_lossy(data);
    let line = line.trim_end_matches(['\r', '\n']);
    let parts: Vec<&str> = line.splitn(9, ',').collect();
    if parts.len() < 9 {
        return None;
    }
    let read_order = parts[0].trim().parse::<i64>().ok()?;
    if !priv_state.record_read_order(read_order) {
        return None;
    }
    let style_name = parts[2].trim();
    let style_idx = styles
        .iter()
        .position(|s| s.name.eq_ignore_ascii_case(style_name))
        .unwrap_or(0);

    Some(EventData {
        read_order,
        layer: parts[1].trim().parse().unwrap_or(0),
        start_ms: timecode_ms,
        duration_ms,
        style_idx,
        name: parts[3].trim().to_string(),
        margin_l: parts[4].trim().parse().unwrap_or(0),
        margin_r: parts[5].trim().parse().unwrap_or(0),
        margin_v: parts[6].trim().parse().unwrap_or(0),
        effect: parts[7].trim().to_string(),
        text: parts[8].to_string(),
    })
}

/// Parse timestamped `Dialogue:` lines from `ass_process_data`.
pub fn parse_data(data: &[u8], styles: &[StyleData], event_format: &[String]) -> Vec<EventData> {
    let input = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    let text = String::from_utf8_lossy(input);
    let mut out = Vec::new();
    let mut ro = 0i64;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw).trim();
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        if let Some(rest) = strip_prefix_ci(line, "dialogue:")
            && let Some(ev) = parse_dialogue_line(rest, event_format, styles, ro)
        {
            ro += 1;
            out.push(ev);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chunk_and_rejects_bad_readorder() {
        let mut p = TrackPriv::new();
        let styles = vec![StyleData::default(), StyleData { name: "Alt".into(), ..Default::default() }];
        let ev = parse_chunk(&mut p, b"5,1,Alt,Spk,10,20,30,,Hello, world!", 1000, 2000, &styles, 0).unwrap();
        assert_eq!(ev.read_order, 5);
        assert_eq!(ev.layer, 1);
        assert_eq!(ev.style_idx, 1);
        assert_eq!(ev.text, "Hello, world!");
        // Duplicate rejected
        assert!(parse_chunk(&mut p, b"5,1,Alt,,0,0,0,,Dup", 1000, 2000, &styles, 1).is_none());
        // Negative rejected
        assert!(parse_chunk(&mut p, b"-3,0,Default,,0,0,0,,Bad", 1000, 2000, &styles, 1).is_none());
    }
}

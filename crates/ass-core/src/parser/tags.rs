//! Forgiving ASS override tag parser (`{...}`) and text run tokenizer.

/// Maximum nesting depth permitted for `\t(...)`.
pub const MAX_TRANSFORM_DEPTH: u8 = 4;

/// Parsed override tag inside `{...}`.
#[derive(Debug, Clone, PartialEq)]
pub enum OverrideTag {
    // Event-level first-wins (preserved across \r)
    Alignment(i32), // normalized 1..=9
    Pos(f64, f64),
    Move {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        t1: Option<i64>,
        t2: Option<i64>,
    },
    Org(f64, f64),
    FadeSimple(i64, i64),
    FadeComplex {
        a1: u8,
        a2: u8,
        a3: u8,
        t1: i64,
        t2: i64,
        t3: i64,
        t4: i64,
    },
    // Sequential last-wins (reset by \r)
    FontName(String),
    FontSize(f64),
    FontSizeRel(f64),
    ScaleX(f64),
    ScaleY(f64),
    Spacing(f64),
    Border(f64),
    BorderX(f64),
    BorderY(f64),
    Shadow(f64),
    ShadowX(f64),
    ShadowY(f64),
    Colour {
        index: u8, // 1..=4
        bgr: u32,  // 0x00BBGGRR
    },
    Alpha {
        index: u8, // 0 = all (1..=4), else 1..=4
        alpha: u8, // inverted: 0x00 opaque, 0xFF transparent
    },
    Bold(i32),
    Italic(bool),
    Underline(bool),
    StrikeOut(bool),
    Encoding(i32),
    RotX(f64),
    RotY(f64),
    RotZ(f64),
    ShearX(f64),
    ShearY(f64),
    BlurEdges(i32),
    Blur(f64),
    WrapStyle(i32),
    DrawingMode(i32),
    BaselineOffset(f64),
    Reset(Option<String>),
    Karaoke {
        kind: KaraokeKind,
        duration_cs: i64,
    },
    KaraokeStart(i64), // \kt (centiseconds)
    Clip {
        inverse: bool,
        shape: ClipShape,
    },
    Transform {
        t1: Option<i64>,
        t2: Option<i64>,
        accel: Option<f64>,
        tags: Vec<OverrideTag>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KaraokeKind {
    Hard,    // \k
    Sweep,   // \kf / \K
    Outline, // \ko
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClipShape {
    Rect(f64, f64, f64, f64),
    Vector { scale: i32, commands: String },
}

/// Tokenized segment of an ASS dialogue line.
#[derive(Debug, Clone, PartialEq)]
pub enum TextSegment {
    Text(String),
    HardBreak, // \N
    SoftBreak, // \n (hard break only when WrapStyle == 2; else space)
    HardSpace, // \h (U+00A0, never stripped during line alignment)
    Tags(Vec<OverrideTag>),
}

/// Convert libass/SSA bit-packed alignment (`h | v`, where `v` is 0 bottom, 4 top,
/// 8 middle) into ASS numpad `1..9`.
fn legacy_internal_to_numpad(a: i32) -> Option<i32> {
    let h = a & 3;
    if !(1..=3).contains(&h) {
        return None;
    }
    let row_off = match a & 12 {
        0 => 0,  // bottom
        4 => 6,  // top row -> numpad 7..9
        8 => 3,  // middle row -> numpad 4..6
        _ => return None,
    };
    Some(row_off + h)
}

/// Map legacy SSA `\a` override alignment to ASS numpad `\an1..9`.
/// Matches libass: out-of-range values are ignored, and illegal `\a4`/`\a8`
/// follow the VSFilter quirk of acting as `\a5` (top-left).
pub fn legacy_a_to_an(a: i32) -> i32 {
    if !(1..=11).contains(&a) {
        return 2;
    }
    let v = if (a & 3) == 0 { 5 } else { a };
    legacy_internal_to_numpad(v).unwrap_or(2)
}

/// Map legacy SSA `[V4 Styles]` `Alignment` to ASS numpad `1..9`.
/// libass keeps SSA values bit-packed except for its VSFilter quirks
/// (`8 -> 3`, `4 -> 11`).
pub fn legacy_style_a_to_an(a: i32) -> i32 {
    let v = match a {
        8 => 3,
        4 => 11,
        _ => a,
    };
    legacy_internal_to_numpad(v).unwrap_or(2)
}

/// Parse an ASS event `Text` string into override blocks, escapes, and literal text.
pub fn parse_text_runs(text: &str) -> Vec<TextSegment> {
    let mut segments = Vec::new();
    let mut literal = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'{' {
            flush_literal(&mut literal, &mut segments);
            // Forgiving: unclosed `{` runs to end of line.
            let start = i + 1;
            let mut depth = 1usize;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == b'{' {
                    depth += 1;
                } else if bytes[j] == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if depth != 0 {
                // Unclosed `{`: emit remaining slice as literal text.
                literal.push_str(&text[i..]);
                break;
            }
            let block = &text[start..j.min(bytes.len())];
            let tags = parse_tag_block(block, 0);
            if !tags.is_empty() {
                segments.push(TextSegment::Tags(tags));
            }
            i = if j < bytes.len() { j + 1 } else { bytes.len() };
            continue;
        }

        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'N' => {
                    flush_literal(&mut literal, &mut segments);
                    segments.push(TextSegment::HardBreak);
                    i += 2;
                    continue;
                }
                b'n' => {
                    flush_literal(&mut literal, &mut segments);
                    segments.push(TextSegment::SoftBreak);
                    i += 2;
                    continue;
                }
                b'h' => {
                    flush_literal(&mut literal, &mut segments);
                    segments.push(TextSegment::HardSpace);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        let ch = text[i..].chars().next().unwrap();
        literal.push(ch);
        i += ch.len_utf8();
    }

    flush_literal(&mut literal, &mut segments);
    segments
}

fn flush_literal(buf: &mut String, out: &mut Vec<TextSegment>) {
    if !buf.is_empty() {
        out.push(TextSegment::Text(std::mem::take(buf)));
    }
}

fn parse_tag_block(block: &str, depth: u8) -> Vec<OverrideTag> {
    let mut tags = Vec::new();
    let mut rest = block;
    while let Some(slash) = rest.find('\\') {
        rest = &rest[slash + 1..];
        // Consume tag name up to next `\`, `(`, or whitespace/delimiter depending on tag.
        let (tag_opt, after) = parse_one_tag(rest, depth);
        if let Some(tag) = tag_opt {
            tags.push(tag);
        }
        rest = after;
    }
    tags
}

fn parse_one_tag(s: &str, depth: u8) -> (Option<OverrideTag>, &str) {
    // `\fn<name>` and `\r[Style]` take arbitrary alphabetic names immediately with no delimiter.
    if let Some(val_s) = s.strip_prefix("fn") {
        let end = find_tag_end(val_s);
        let arg = val_s[..end].trim();
        return (Some(OverrideTag::FontName(arg.to_string())), &val_s[end..]);
    }
    if let Some(val_s) = s.strip_prefix('r') {
        let end = find_tag_end(val_s);
        let arg = val_s[..end].trim();
        let tag = if arg.is_empty() {
            OverrideTag::Reset(None)
        } else {
            OverrideTag::Reset(Some(arg.to_string()))
        };
        return (Some(tag), &val_s[end..]);
    }

    // Handle parenthesized tags first when name matches followed by `(`.
    let name_len = s
        .bytes()
        .take_while(|b| b.is_ascii_alphabetic())
        .count();
    let name = &s[..name_len];
    let after_name = &s[name_len..];

    // Special case: `\1c`, `\2c`, `\3c`, `\4c`, `\1a`, `\2a`, `\3a`, `\4a`.
    if name_len == 0
        && s.len() >= 2
        && (b'1'..=b'4').contains(&s.as_bytes()[0])
        && matches!(s.as_bytes()[1], b'c' | b'a')
    {
        let idx = s.as_bytes()[0] - b'0';
        let kind = s.as_bytes()[1];
        let val_s = &s[2..];
        let end = find_tag_end(val_s);
        let arg = val_s[..end].trim();
        let rest = &val_s[end..];
        return match kind {
            b'c' => (
                parse_bgr(arg).map(|bgr| OverrideTag::Colour { index: idx, bgr }),
                rest,
            ),
            b'a' => (
                parse_alpha_byte(arg).map(|alpha| OverrideTag::Alpha { index: idx, alpha }),
                rest,
            ),
            _ => (None, rest),
        };
    }

    if let Some(paren_rest) = after_name.strip_prefix('(')
        && let Some((inside, after_paren)) = split_balanced_paren(paren_rest)
    {
        let tag = match name {
            "pos" => {
                let args = split_args(inside);
                if args.len() >= 2 {
                    parse_f64(args[0])
                        .zip(parse_f64(args[1]))
                        .map(|(x, y)| OverrideTag::Pos(x, y))
                } else {
                    None
                }
            }
            "move" => {
                let args = split_args(inside);
                if args.len() >= 4 {
                    if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                        parse_f64(args[0]),
                        parse_f64(args[1]),
                        parse_f64(args[2]),
                        parse_f64(args[3]),
                    ) {
                        let t1 = args.get(4).and_then(|v| v.trim().parse::<i64>().ok());
                        let t2 = args.get(5).and_then(|v| v.trim().parse::<i64>().ok());
                        Some(OverrideTag::Move {
                            x1,
                            y1,
                            x2,
                            y2,
                            t1,
                            t2,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "org" => {
                let args = split_args(inside);
                if args.len() >= 2 {
                    parse_f64(args[0])
                        .zip(parse_f64(args[1]))
                        .map(|(x, y)| OverrideTag::Org(x, y))
                } else {
                    None
                }
            }
            "fad" => {
                let args = split_args(inside);
                if args.len() >= 2 {
                    args[0]
                        .trim()
                        .parse::<i64>()
                        .ok()
                        .zip(args[1].trim().parse::<i64>().ok())
                        .map(|(t1, t2)| OverrideTag::FadeSimple(t1.max(0), t2.max(0)))
                } else {
                    None
                }
            }
            "fade" => {
                let args = split_args(inside);
                if args.len() >= 7 {
                    let a1 = args[0].trim().parse::<i32>().ok().map(|v| v.clamp(0, 255) as u8);
                    let a2 = args[1].trim().parse::<i32>().ok().map(|v| v.clamp(0, 255) as u8);
                    let a3 = args[2].trim().parse::<i32>().ok().map(|v| v.clamp(0, 255) as u8);
                    let t1 = args[3].trim().parse::<i64>().ok();
                    let t2 = args[4].trim().parse::<i64>().ok();
                    let t3 = args[5].trim().parse::<i64>().ok();
                    let t4 = args[6].trim().parse::<i64>().ok();
                    if let (Some(a1), Some(a2), Some(a3), Some(t1), Some(t2), Some(t3), Some(t4)) =
                        (a1, a2, a3, t1, t2, t3, t4)
                    {
                        Some(OverrideTag::FadeComplex {
                            a1,
                            a2,
                            a3,
                            t1,
                            t2,
                            t3,
                            t4,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "clip" | "iclip" => {
                let inverse = name == "iclip";
                let args = split_args(inside);
                if args.len() == 4 {
                    if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                        parse_f64(args[0]),
                        parse_f64(args[1]),
                        parse_f64(args[2]),
                        parse_f64(args[3]),
                    ) {
                        Some(OverrideTag::Clip {
                            inverse,
                            shape: ClipShape::Rect(x1, y1, x2, y2),
                        })
                    } else {
                        None
                    }
                } else if args.len() == 2 {
                    let scale = args[0].trim().parse::<i32>().unwrap_or(1).clamp(1, 16);
                    Some(OverrideTag::Clip {
                        inverse,
                        shape: ClipShape::Vector {
                            scale,
                            commands: args[1].trim().to_string(),
                        },
                    })
                } else if args.len() == 1 && !args[0].trim().is_empty() {
                    Some(OverrideTag::Clip {
                        inverse,
                        shape: ClipShape::Vector {
                            scale: 1,
                            commands: args[0].trim().to_string(),
                        },
                    })
                } else {
                    None
                }
            }
            "t" => {
                if depth >= MAX_TRANSFORM_DEPTH {
                    tracing::warn!("nested \\t depth > 4 ignored");
                    None
                } else {
                    parse_transform(inside, depth + 1)
                }
            }
            _ => None,
        };
        return (tag, after_paren);
    }

    // Non-parenthesized tags: split out value until next backslash.
    let end = find_tag_end(after_name);
    let raw_arg = after_name[..end].trim();
    let rest = &after_name[end..];

    // Longest-prefix match for tags whose name and value concatenate directly without space (e.g. `\bord2`, `\c&HFF&`, `\an8`, `\fnArial`).
    let tag = match name {
        "fn" => Some(OverrideTag::FontName(raw_arg.to_string())),
        "r" => {
            if raw_arg.is_empty() {
                Some(OverrideTag::Reset(None))
            } else {
                Some(OverrideTag::Reset(Some(raw_arg.to_string())))
            }
        }
        "c" => parse_bgr(raw_arg).map(|bgr| OverrideTag::Colour { index: 1, bgr }),
        "alpha" => parse_alpha_byte(raw_arg).map(|alpha| OverrideTag::Alpha { index: 0, alpha }),
        "an" => raw_arg
            .parse::<i32>()
            .ok()
            .filter(|v| (1..=9).contains(v))
            .map(OverrideTag::Alignment),
        "a" => raw_arg
            .parse::<i32>()
            .ok()
            .filter(|v| (1..=11).contains(v))
            .map(|v| OverrideTag::Alignment(legacy_a_to_an(v))),
        "fs" => parse_f64(raw_arg).map(|v| {
            if raw_arg.starts_with('+') || raw_arg.starts_with('-') {
                OverrideTag::FontSizeRel(v)
            } else {
                OverrideTag::FontSize(v.clamp(0.0, 4096.0))
            }
        }),
        "fscx" => parse_f64(raw_arg).map(|v| OverrideTag::ScaleX(v.clamp(0.0, 2000.0))),
        "fscy" => parse_f64(raw_arg).map(|v| OverrideTag::ScaleY(v.clamp(0.0, 2000.0))),
        "fsp" => parse_f64(raw_arg).map(OverrideTag::Spacing),
        "bord" => parse_f64(raw_arg).map(|v| OverrideTag::Border(v.clamp(0.0, 256.0))),
        "xbord" => parse_f64(raw_arg).map(|v| OverrideTag::BorderX(v.clamp(0.0, 256.0))),
        "ybord" => parse_f64(raw_arg).map(|v| OverrideTag::BorderY(v.clamp(0.0, 256.0))),
        "shad" => parse_f64(raw_arg).map(|v| OverrideTag::Shadow(v.clamp(0.0, 256.0))),
        "xshad" => parse_f64(raw_arg).map(|v| OverrideTag::ShadowX(v.clamp(-256.0, 256.0))),
        "yshad" => parse_f64(raw_arg).map(|v| OverrideTag::ShadowY(v.clamp(-256.0, 256.0))),
        "frx" => parse_f64(raw_arg).map(OverrideTag::RotX),
        "fry" => parse_f64(raw_arg).map(OverrideTag::RotY),
        "frz" | "fr" => parse_f64(raw_arg).map(OverrideTag::RotZ),
        "fax" => parse_f64(raw_arg).map(OverrideTag::ShearX),
        "fay" => parse_f64(raw_arg).map(OverrideTag::ShearY),
        "be" => raw_arg
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| OverrideTag::BlurEdges((v.round() as i32).clamp(0, 16))),
        "blur" => parse_f64(raw_arg).map(|v| OverrideTag::Blur(v.clamp(0.0, 32.0))),
        "b" => raw_arg.parse::<i32>().ok().map(OverrideTag::Bold),
        "i" => raw_arg.parse::<i32>().ok().map(|v| OverrideTag::Italic(v != 0)),
        "u" => raw_arg
            .parse::<i32>()
            .ok()
            .map(|v| OverrideTag::Underline(v != 0)),
        "s" => raw_arg
            .parse::<i32>()
            .ok()
            .map(|v| OverrideTag::StrikeOut(v != 0)),
        "fe" => raw_arg.parse::<i32>().ok().map(OverrideTag::Encoding),
        "q" => raw_arg
            .parse::<i32>()
            .ok()
            .filter(|v| (0..=3).contains(v))
            .map(OverrideTag::WrapStyle),
        "p" => raw_arg
            .parse::<i32>()
            .ok()
            .map(|v| OverrideTag::DrawingMode(v.clamp(0, 16))),
        "pbo" => parse_f64(raw_arg).map(OverrideTag::BaselineOffset),
        "k" => raw_arg.parse::<i64>().ok().map(|cs| OverrideTag::Karaoke {
            kind: KaraokeKind::Hard,
            duration_cs: cs.max(0),
        }),
        "kf" | "K" => raw_arg.parse::<i64>().ok().map(|cs| OverrideTag::Karaoke {
            kind: KaraokeKind::Sweep,
            duration_cs: cs.max(0),
        }),
        "ko" => raw_arg.parse::<i64>().ok().map(|cs| OverrideTag::Karaoke {
            kind: KaraokeKind::Outline,
            duration_cs: cs.max(0),
        }),
        "kt" => raw_arg
            .parse::<i64>()
            .ok()
            .map(|cs| OverrideTag::KaraokeStart(cs.max(0))),
        _ => None,
    };

    (tag, rest)
}

fn find_tag_end(s: &str) -> usize {
    s.find('\\').unwrap_or(s.len())
}

fn split_balanced_paren(s: &str) -> Option<(&str, &str)> {
    let mut depth = 1usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[..i], &s[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn split_args(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_transform(inside: &str, depth: u8) -> Option<OverrideTag> {
    let args = split_args(inside);
    match args.len() {
        1 => Some(OverrideTag::Transform {
            t1: None,
            t2: None,
            accel: None,
            tags: parse_tag_block(args[0], depth),
        }),
        2 => Some(OverrideTag::Transform {
            t1: None,
            t2: None,
            accel: parse_f64(args[0]),
            tags: parse_tag_block(args[1], depth),
        }),
        3 => Some(OverrideTag::Transform {
            t1: args[0].trim().parse::<i64>().ok(),
            t2: args[1].trim().parse::<i64>().ok(),
            accel: None,
            tags: parse_tag_block(args[2], depth),
        }),
        n if n >= 4 => Some(OverrideTag::Transform {
            t1: args[0].trim().parse::<i64>().ok(),
            t2: args[1].trim().parse::<i64>().ok(),
            accel: parse_f64(args[2]),
            tags: parse_tag_block(args[3], depth),
        }),
        _ => None,
    }
}

fn parse_f64(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_bgr(s: &str) -> Option<u32> {
    let cleaned = s.trim().trim_end_matches('&');
    let hex = if cleaned
        .get(..2)
        .is_some_and(|p| p.eq_ignore_ascii_case("&h"))
    {
        &cleaned[2..]
    } else if let Some(h) = cleaned.strip_prefix("0x") {
        h
    } else {
        cleaned
    };
    u32::from_str_radix(hex, 16).ok().map(|v| v & 0x00FF_FFFF)
}

fn parse_alpha_byte(s: &str) -> Option<u8> {
    let cleaned = s.trim().trim_end_matches('&');
    let hex = if cleaned
        .get(..2)
        .is_some_and(|p| p.eq_ignore_ascii_case("&h"))
    {
        &cleaned[2..]
    } else {
        cleaned
    };
    u32::from_str_radix(hex, 16)
        .ok()
        .map(|v| v.clamp(0, 255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags_escapes_and_clamps() {
        let segs = parse_text_runs(r"{\an8\pos(100,200)\bord999\c&H0000FF&\1a&H80&}Hi\NThere\nYo\h!");
        assert_eq!(segs.len(), 8);
        if let TextSegment::Tags(tags) = &segs[0] {
            assert_eq!(tags[0], OverrideTag::Alignment(8));
            assert_eq!(tags[1], OverrideTag::Pos(100.0, 200.0));
            assert_eq!(tags[2], OverrideTag::Border(256.0));
            assert_eq!(tags[3], OverrideTag::Colour { index: 1, bgr: 0x0000FF });
            assert_eq!(tags[4], OverrideTag::Alpha { index: 1, alpha: 0x80 });
        } else {
            panic!("expected tags segment");
        }
        assert_eq!(segs[2], TextSegment::HardBreak);
        assert_eq!(segs[4], TextSegment::SoftBreak);
        assert_eq!(segs[6], TextSegment::HardSpace);
    }

    #[test]
    fn forgiving_unclosed_brace_and_nested_transform_limit() {
        let segs = parse_text_runs(r"{\t(\t(\t(\t(\t(\fs10)))))}");
        assert!(!segs.is_empty());
        let segs2 = parse_text_runs(r"{\fs40Hello");
        assert_eq!(segs2, vec![TextSegment::Text(r"{\fs40Hello".to_string())]);
        let segs3 = parse_text_runs(r"{\fnLiberation Sans\rRich\c&H00FF00&}Green");
        assert_eq!(
            segs3[0],
            TextSegment::Tags(vec![
                OverrideTag::FontName("Liberation Sans".to_string()),
                OverrideTag::Reset(Some("Rich".to_string())),
                OverrideTag::Colour {
                    index: 1,
                    bgr: 0x00FF00
                },
            ])
        );
    }

    #[test]
    fn legacy_a_mapping() {
        assert_eq!(legacy_a_to_an(5), 7);
        assert_eq!(legacy_a_to_an(6), 8);
        assert_eq!(legacy_a_to_an(10), 5);
        assert_eq!(legacy_a_to_an(4), 7); // VSFilter quirk: \a4 acts as \a5
        assert_eq!(legacy_a_to_an(8), 7); // VSFilter quirk: \a8 acts as \a5
        assert_eq!(legacy_style_a_to_an(8), 3); // style quirk: 8 -> bottom-right
        assert_eq!(legacy_style_a_to_an(4), 6); // style quirk: 4 -> middle-right
        assert_eq!(legacy_style_a_to_an(5), 7);
        assert_eq!(legacy_style_a_to_an(6), 8);
        assert_eq!(legacy_style_a_to_an(10), 5);

        let runs = parse_text_runs(r"{\a4}A{\a8}B{\a12}C");
        assert_eq!(
            runs[0],
            TextSegment::Tags(vec![OverrideTag::Alignment(7)])
        );
        assert_eq!(
            runs[2],
            TextSegment::Tags(vec![OverrideTag::Alignment(7)])
        );
        assert_eq!(runs[4], TextSegment::Text("C".to_string())); // out-of-range \a ignored
    }
}

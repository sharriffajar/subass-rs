//! Byte-for-byte ABI layout verification against the installed system `libass` C headers.

use std::mem::{offset_of, size_of};
use std::process::Command;

use subrs_capi::types::{ASS_Event, ASS_Image, ASS_Style, ASS_Track};

const C_PROBE: &str = r#"
#include <stddef.h>
#include <stdio.h>
#include <ass/ass.h>
#include <ass/ass_types.h>

int main(void) {
    printf("ASS_Image=%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu\n",
        sizeof(ASS_Image),
        offsetof(ASS_Image, w), offsetof(ASS_Image, h), offsetof(ASS_Image, stride),
        offsetof(ASS_Image, bitmap), offsetof(ASS_Image, color),
        offsetof(ASS_Image, dst_x), offsetof(ASS_Image, dst_y),
        offsetof(ASS_Image, next), offsetof(ASS_Image, type));
    printf("ASS_Style=%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu\n",
        sizeof(ASS_Style),
        offsetof(ASS_Style, Name), offsetof(ASS_Style, FontSize),
        offsetof(ASS_Style, Bold), offsetof(ASS_Style, ScaleX),
        offsetof(ASS_Style, Alignment), offsetof(ASS_Style, Blur),
        offsetof(ASS_Style, Justify));
    printf("ASS_Event=%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu\n",
        sizeof(ASS_Event),
        offsetof(ASS_Event, Start), offsetof(ASS_Event, Duration),
        offsetof(ASS_Event, ReadOrder), offsetof(ASS_Event, Style),
        offsetof(ASS_Event, Name), offsetof(ASS_Event, Text),
        offsetof(ASS_Event, render_priv));
    printf("ASS_Track=%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu\n",
        sizeof(ASS_Track),
        offsetof(ASS_Track, n_styles), offsetof(ASS_Track, styles),
        offsetof(ASS_Track, events), offsetof(ASS_Track, PlayResX),
        offsetof(ASS_Track, WrapStyle), offsetof(ASS_Track, YCbCrMatrix),
        offsetof(ASS_Track, parser_priv), offsetof(ASS_Track, LayoutResX),
        offsetof(ASS_Track, LayoutResY));
    return 0;
}
"#;

#[test]
fn abi_structs_match_system_libass_headers() {
    let dir = std::env::temp_dir().join("subass_abi_layout_check");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("probe.c");
    let bin = dir.join("probe");
    std::fs::write(&src, C_PROBE).unwrap();

    let status = Command::new("gcc")
        .args([src.to_str().unwrap(), "-o", bin.to_str().unwrap()])
        .status()
        .expect("gcc required for abi_layout test");
    assert!(status.success(), "failed to compile ABI probe");

    let out = Command::new(&bin).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();

    let expected_image = format!(
        "ASS_Image={},{},{},{},{},{},{},{},{},{}",
        size_of::<ASS_Image>(),
        offset_of!(ASS_Image, w),
        offset_of!(ASS_Image, h),
        offset_of!(ASS_Image, stride),
        offset_of!(ASS_Image, bitmap),
        offset_of!(ASS_Image, color),
        offset_of!(ASS_Image, dst_x),
        offset_of!(ASS_Image, dst_y),
        offset_of!(ASS_Image, next),
        offset_of!(ASS_Image, type_),
    );
    let expected_style = format!(
        "ASS_Style={},{},{},{},{},{},{},{}",
        size_of::<ASS_Style>(),
        offset_of!(ASS_Style, Name),
        offset_of!(ASS_Style, FontSize),
        offset_of!(ASS_Style, Bold),
        offset_of!(ASS_Style, ScaleX),
        offset_of!(ASS_Style, Alignment),
        offset_of!(ASS_Style, Blur),
        offset_of!(ASS_Style, Justify),
    );
    let expected_event = format!(
        "ASS_Event={},{},{},{},{},{},{},{}",
        size_of::<ASS_Event>(),
        offset_of!(ASS_Event, Start),
        offset_of!(ASS_Event, Duration),
        offset_of!(ASS_Event, ReadOrder),
        offset_of!(ASS_Event, Style),
        offset_of!(ASS_Event, Name),
        offset_of!(ASS_Event, Text),
        offset_of!(ASS_Event, render_priv),
    );
    let expected_track = format!(
        "ASS_Track={},{},{},{},{},{},{},{},{},{}",
        size_of::<ASS_Track>(),
        offset_of!(ASS_Track, n_styles),
        offset_of!(ASS_Track, styles),
        offset_of!(ASS_Track, events),
        offset_of!(ASS_Track, PlayResX),
        offset_of!(ASS_Track, WrapStyle),
        offset_of!(ASS_Track, YCbCrMatrix),
        offset_of!(ASS_Track, parser_priv),
        offset_of!(ASS_Track, LayoutResX),
        offset_of!(ASS_Track, LayoutResY),
    );

    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], expected_image);
    assert_eq!(lines[1], expected_style);
    assert_eq!(lines[2], expected_event);
    assert_eq!(lines[3], expected_track);
}

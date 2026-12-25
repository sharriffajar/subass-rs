# Pure-Rust ASS Subtitle Renderer (v1.0 Architecture & Roadmap)

*   **Author:** Project Author
*   **Status:** Finalized (Post-Goldfish Review v3); post-`v0.1.0` roadmap #4–#9 applied (100 fixture / 139 baris parity, fuzzing layout/raster/C ABI, profiling + optimasi blur) plus crate opsional `subrs-gpu` untuk compositing/ekspor tekstur `wgpu` dan pipeline efek blur/shadow/line-box/karaoke GPU dengan resource pooling; workspace version tetap `0.1.0`.
*   **Date:** 2026-12-24

--------------------------------------------------------------------------------

## Overview

Dokumen ini menetapkan arsitektur, kontrak API, batas ruang lingkup (*scope*), dan rencana implementasi untuk membangun engine render subtitle ASS (*Advanced SubStation Alpha*) **pure Rust** sebagai target pengganti *drop-in* `libass.so.9` yang dimuat melalui `LD_PRELOAD` pada `mpv` dan FFmpeg. Dalam dokumen ini, *pure Rust* berarti artefak rilis tidak melakukan *link* (`DT_NEEDED` maupun statis) atau `dlopen` terhadap library teks/grafis C (`FreeType`, `HarfBuzz`, `FriBidi`, `Fontconfig`); hanya runtime OS standar (`libc`, `libm`, `libgcc_s`, `libpthread`, `libdl` bila diperlukan Rust `std`) dan `unsafe` terbatas di lapisan C ABI (`subrs-capi`) yang diizinkan.

Untuk menjaga penyelesaian v1.0 dalam **12–16 minggu**, rancangan ini menggunakan **3 crate inti** (`subrs-core`, `subrs-capi`, `subrs-diff-test`), ditambah crate opsional `subrs-gpu` pasca-`v0.1.0` untuk compositing/ekspor tekstur dan efek blur/shadow/line-box/karaoke GPU, urutan kerja *vertical slice* (satu dialog tampil end-to-end lebih dulu sebelum efek lanjut), crate ekosistem pure Rust yang sudah ada, dan pengukuran performa sebelum membangun cache kompleks (optimasi GPU `wgpu`/`vello`, custom scanline rasterizer, SIMD manual AVX2/NEON, dan *boolean path union* stroker ditunda ke v1.1+).

> **Post-`v0.1.0` (#4) update:** versi workspace tetap `0.1.0`. Legacy `[V4 Styles]`, drawing `\p2..\p4`, karaoke `\ko`/`\kt`, `Collisions: Reverse` (kompatibel dengan perilaku libass 0.17.x), pemetaan lengkap metadata `YCbCr Matrix`, validasi path font macOS/Windows + scanner case-insensitive, dan perluasan corpus menjadi **22 fixture / 25 baris parity** sudah diimplementasikan dan diverifikasi.

> **Post-`v0.1.0` (#5–#9) update:** versi workspace tetap `0.1.0`. #5 melengkapi perilaku C ABI (`ass_set_style_overrides`/`ass_process_force_style`, selective style override + default bits `1 << 1`, `ass_read_styles`, `ass_step_sub`, `ass_track_set_feature`, ekstraksi embedded font, default font/family). #6 menambahkan decoding codepage eksplisit berbasis `encoding_rs` (`parse_script_with_codepage`/`parse_styles_with_codepage`, fixture 23–24) serta perluasan alias/fallback font. #7 memperluas corpus deterministik (`scripts/gen_corpus.py`) menjadi **100 fixture / 139 baris parity** dan menyelaraskan parser/layout drawing dengan semantik libass 0.17.1. #8 menambahkan target `fuzz_render` (layout/raster terbatas) dan `fuzz_capi` (siklus hidup/konfigurasi/streaming/mutasi track C ABI) di samping `fuzz_parse`. #9 memprofilkan jalur cached (blur raster ~19%, fill/scan/sort tiny-skia ~50%, layout <2%) dan menerapkan fusi konversi u8→f32 pada pass horizontal pertama box blur dengan output identik. Verifikasi akhir: 139/139 baris parity lulus (dialogue min SSIM `0.9738`, bbox <= 1; typesetting min SSIM `0.9573`, bbox <= 2), seluruh benchmark cached median+p95 memenuhi target 1080p/4K, kampanye fuzz berbatas 180 s untuk `fuzz_render`/`fuzz_capi` dan 60 s untuk `fuzz_parse` selesai tanpa crash/OOM.

> **Post-`v0.1.0` GPU update:** versi workspace tetap `0.1.0`. Crate opsional `crates/subrs-gpu` (di luar dependency graph `subrs-capi`/`libass.so.9`) mengimplementasikan compositing layer `RenderedImage` dengan `wgpu` 31 ke `wgpu::TextureView`/`wgpu::Texture` (`Rgba8Unorm`/`Bgra8Unorm`, premultiplied alpha) memakai atlas alpha `R8Unorm` multi-page. Rasterisasi vektor dan efek berat tetap di CPU. Terverifikasi di Vulkan Tesla T4 (Colab) dan GL llvmpipe lokal: parity max delta ≤ 2 byte terhadap referensi CPU; baseline T4 release (median composite + wait) dialogue 1080p `0.157 ms`, heavy 1080p `0.320 ms`, dialogue 4K `0.354 ms`, heavy 4K `0.860 ms`.

> **Post-`v0.1.0` GPU milestone 2 update:** versi workspace tetap `0.1.0`. `subrs-core` kini menerbitkan `GpuLayer::{Image,Effect}` dengan mask mentah CPU dan metadata `GpuEffectLayer` melalui `Renderer::render_gpu_frame`; `collect_event_geometry` dan jalur cached glyph dipakai bersama agar fill/stroke/anti-aliasing tetap setara CPU. `subrs-gpu` memindahkan `\be`/`\blur` (Gaussian/box), shadow shift, cutout outline, clip, dan opacity ke render pass `blur.wgsl`/`finalize.wgsl` dengan intermediate `Rgba16Float` ping-pong, lalu mengomposit hasilnya secara premultiplied. Fill/stroke/geometri dan split karaoke tetap di CPU; line box (`BorderStyle = 3`) dan karaoke sweep sebagian dengan blur masih difinalisasi CPU. Terverifikasi di Vulkan Tesla T4 dan GL llvmpipe: 7 fixture efek max delta ≤ 2 byte (blur-only/shadow max 1), test sintetis blur/shadow/cutout/clip/opacity lulus. Benchmark `effect_bench` T4 release (uncached end-to-end, median total CPU vs GPU): blur 1080p `9.43 → 5.60 ms`, shadow 1080p `14.02 → 8.46 ms`, heavy 1080p `16.55 → 5.48 ms`, layered 1080p `26.30 → 11.42 ms`, heavy 4K `57.63 → 9.35 ms`.

> **Post-`v0.1.0` GPU milestone 3 update:** versi workspace tetap `0.1.0`. `BorderStyle = 3` line box (box dan shadow) kini diterbitkan sebagai `GpuEffectLayer` mask persegi mentah dengan blur/shadow offset/clip/opacity dijalankan di GPU, dan split karaoke sebagian (`\kf`/`\K`) dipindah ke `finalize.wgsl` melalui metadata `GpuSweep` setelah blur (LTR/RTL, primary/secondary) baik di jalur cached maupun umum. `EffectEngine` memakai slot resource per efek yang dipakai ulang lintas frame dan ukuran: tekstur source/aux/ping-pong/final, uniform buffer, bind group blur/finalize/composite, dan scratch upload. Terverifikasi di Vulkan Tesla T4 dan GL llvmpipe: 6 unit + 14 integration test GPU + 1 doctest lulus dengan max delta ≤ 2 byte, termasuk fixture line box `03`/`59`/`98`, line box sintetis ber-blur/shadow offset/clip, 7 timestamp karaoke `16`/`100`/`14`/`55`/`79` cached+uncached, sweep sintetis, dan pooling lintas bentuk/ops/dua frame terantre. Benchmark `effect_bench` T4 release (uncached end-to-end, median total CPU vs GPU): blur 1080p `9.19 → 5.04 ms`, shadow 1080p `13.00 → 8.33 ms`, heavy 1080p `16.70 → 4.90 ms`, layered 1080p `24.71 → 10.71 ms`, heavy 4K `57.83 → 8.88 ms`; GPU total membaik dibanding milestone 2.

## The Problem

1. **Ketergantungan Stack C dan Risiko Memori:** Implementasi produksi (`libass 0.17.x`) bergantung pada 4 library C (`FreeType`, `HarfBuzz`, `FriBidi`, `Fontconfig`/DirectWrite) untuk memproses input tidak tepercaya (file `.ass`, stream Matroska, dan font tertanam berformat UUencode). Cacat memori pada jalur parsing streaming pernah muncul di hulu, misalnya segfault akibat `ReadOrder` negatif di `ass_process_chunk` ([libass#937](https://github.com/libass/libass/issues/937)).
2. **Risiko Berhenti di Tengah Jalan pada Rewrite Penuh:** Rencana rewrite penuh tanpa pemangkasan scope (custom scanline rasterizer, SIMD manual, GPU backend, 4-tier LRU cache, corpus 100+ sampel, legacy `[V4 Styles]`, target SSIM > 0.98 di seluruh kasus ekstrem, durasi ~32 minggu) menunda pemutaran end-to-end terlalu lama dan mengulang komponen yang sudah tersedia di ekosistem Rust.
3. **Dependensi C Terselubung & Tabrakan Nama:** Crate enumerasi font [fontique](https://crates.io/crates/fontique) pada konfigurasi default Linux (`system` / `fontconfig-dlopen`) memuat `libfontconfig` saat runtime. Proyek ASS Rust lain ([altqx/rassa](https://github.com/altqx/rassa), [mlm-games/reassarus](https://github.com/mlm-games/reassarus), [wiedymi/ass-rs](https://github.com/wiedymi/ass-rs)) belum berstatus drop-in produksi `libass.so.9`, dan nama crate `ass-rs` di crates.io sudah digunakan proyek *Aptoma Smooth Storage*.

## Goals

*   **G1 — Nol Dependensi Library Teks/Grafis C:** Artefak rilis `libass.so.9` (di-stage dari `libsubrs_capi.so`) tidak menautkan maupun memanggil `dlopen` terhadap `libfreetype`, `libharfbuzz`, `libfribidi`, atau `libfontconfig`. Diverifikasi melalui `readelf -d`, `nm` (dinamis + statis termasuk prefiks `FT_`, `hb_`, `Fc`, `fribidi_`), dan probe C `dlopen` mandiri yang memeriksa `/proc/self/maps`.
*   **G2 — Kompatibilitas ABI Subset `libass.so.9` untuk `mpv` & FFmpeg:** `subrs-capi` mengekspos simbol dan layout `#[repr(C)]` ber-field publik (non-opaque) `ASS_Track`, `ASS_Style`, `ASS_Event`, dan `ASS_Image` sesuai header hulu `libass/ass_types.h`, termasuk stream Matroska (`ass_process_codec_private`, `ass_process_chunk`), diverifikasi terhadap daftar impor simbol aktual (`nm -D -u`) binary `mpv`/`ffmpeg` target pada Linux `x86_64`.
*   **G3 — Paritas Visual Terukur pada Suite 100 Fixture Deterministik (139 baris parity):** Terhadap `libass` C versi yang dipatok di CI (eksklusif lewat `subrs-diff-test` dengan font berlisensi terbuka di `fixtures/fonts/` dan fallback OS dimatikan):
    *   Fixture kategori `dialogue` (Latin, CJK, BiDi Arab berbasis OpenType, `\pos`, `\an`, `\bord`, `\shad`, `WrapStyle 0..3`): `bbox_delta_px <= 2` dan `SSIM_RGB >= 0.96`.
    *   Fixture kategori `typesetting` (`\p1`, 3D `\frx`/`\fry`/`\frz`/`\org`, `\t`, `\move`, `\fad`/`\fade`, `\blur`/`\be`, `\clip`/`\iclip`, `\k`/`\kf`, `Collisions: Normal`): `SSIM_RGB >= 0.95`.
*   **G4 — Memory Safety & Ketahanan Input:** Crate `subrs-core` memasang `#![forbid(unsafe_code)]`; seluruh blok `unsafe` terbatas pada `subrs-capi`. Untuk input tidak valid atau melampaui batas eksplisit pada bagian Non-Functional Requirements (`ReadOrder` negatif/`>= 1_000_000_000`, UUencode rusak, `\blur > 32.0`, `\p1 > 16_384` perintah, `\fs > 4096.0`), engine tidak mengalami panic melewati batas ABI, UB, maupun alokasi tanpa batas.
*   **G5 — Penyelesaian End-to-End 12–16 Minggu via Vertical Slice:** Fase 0 langsung merender satu dialog end-to-end; Fase 1 sudah dapat memutar dialog di `mpv` dan FFmpeg; setiap fase meninggalkan workspace dalam kondisi ter-build dan teruji.
*   **G6 — Target Latensi CPU 1080p:** Pada release build single-thread (`x86_64 >= 3.0 GHz`, `1920×1080`, tanpa GPU), setelah caching terarah diaktifkan di Fase 3: dialog standar `<= 2 ms/frame`, heavy typesetting `<= 10 ms/frame`, dan frame statis (`detect_change == 0`) `< 0.1 ms/frame`.

## Non-Goals

Item berikut sengaja berada di luar cakupan v1.0 dan ditunda ke v1.1+:

*   Backend GPU penuh (`vello`/`vello_cpu` atau rasterizer GPU) — pasca-`v0.1.0`, `crates/subrs-gpu` sudah menyediakan compositing layer `RenderedImage`, ekspor `wgpu::Texture`, dan pipeline efek GPU untuk `\be`/`\blur`/shadow/cutout/clip/opacity/line-box/karaoke sweep; rasterisasi vektor/fill/stroke/geometri dan mask mentah glyph/drawing masih CPU dan tetap ditunda.
*   Custom CPU scanline rasterizer dan intrinsik SIMD manual (AVX2 / NEON).
*   4-tier LRU cache dan *composite frame cache* multi-frame (hanya menyimpan hasil 1 frame sebelumnya untuk `detect_change == 0`).
*   Transformasi warna berbasis `YCbCr Matrix` di dalam renderer — `libass` sendiri mengeluarkan `ASS_Image.color` RGB dan mengekspos matriks sebagai metadata; `subrs` memparse seluruh nilai `YCbCr Matrix` (Default/Unknown/None/TV-PC 601/709/240M/FCC) ke `ASS_Track.YCbCrMatrix` tanpa mengubah warna RGB.
*   *Boolean path union* analitik untuk kontur stroke.
*   Paritas piksel identik *faux bold* / *faux italic* terhadap FreeType.
*   HTML heatmap interaktif dan kampanye fuzzing 10 juta iterasi sebagai syarat rilis (corpus 100+ fixture dan kampanye fuzz berbatas sudah dijalankan pasca-`v0.1.0`).
*   Publikasi ke crates.io (`publish = false` sampai nama publik dipilih).
*   Encoding non-UTF-8 tanpa argumen `codepage` eksplisit — input dikonversi *lossy* ke UTF-8 (`U+FFFD`); pasca-rilis #6, codepage eksplisit (mis. Shift-JIS, Windows-1252) didekode via `encoding_rs` (`parse_script_with_codepage`/`parse_styles_with_codepage`).
*   Dukungan *Graphite*, *WebAssembly shaper*, font warna `COLR`/bitmap emoji.
*   *Arabic fallback lookup synthesis* untuk font Arab tanpa tabel OpenType `GSUB` (keterbatasan hulu [harfbuzz/harfrust](https://github.com/harfbuzz/harfrust)).
*   Validasi end-to-end pada mesin fisik macOS/Windows (logika daftar direktori font dan scanner ekstensi/nama case-insensitive diuji unit lintas platform di CI Linux).

## Critical User Journeys (CUJs)

### CUJ 1: Pemutaran Anime MKV via `mpv`

*   **Given**: File `.mkv` berisi trek ASS (*CodecPrivate* header, paket streaming *ReadOrder*, dan attachment font), serta `target/release/libass.so.9` yang di-stage lewat `scripts/stage_libass.sh`.
*   **When**: Pengguna menjalankan `LD_PRELOAD=./target/release/libass.so.9 mpv video.mkv`.
*   **Then**: `mpv` memuat `libass.so.9` tanpa `symbol lookup error` atau crash, menampilkan dialog sesuai timestamp presentasi, font attachment, posisi `\pos`/`\an`, dan animasi `\t`/`\move`/`\fad`. Probe `dlopen` terpisah memastikan `libass.so.9` sendiri tidak memuat `libfreetype`, `libharfbuzz`, `libfribidi`, atau `libfontconfig` di `/proc/self/maps`.

### CUJ 2: Hardsub File `.ass` via FFmpeg

*   **Given**: Video `input.mp4`, file `sub.ass` (`[Script Info]`, `[V4+ Styles]`, `[Events]`, opsional `[Fonts]` UUencoded), dan `target/release/libass.so.9`.
*   **When**: Pengguna menjalankan `LD_PRELOAD=./target/release/libass.so.9 ffmpeg -i input.mp4 -vf ass=sub.ass out.mp4` (dengan FFmpeg ber-build `--enable-libass`).
*   **Then**: FFmpeg memuat `libass.so.9` (dikonfirmasi lewat `LD_DEBUG=libs`), memanggil `ass_read_file` dan `ass_render_frame` tanpa error ABI, serta menghasilkan `out.mp4` berisi frame bersubtitle sesuai urutan layer dan `PlayRes`.

### CUJ 3: Pengujian Regresi Visual Otomatis (`subrs-diff-test`)

*   **Given**: Lingkungan Linux dengan `libass` C referensi terpasang (dev-only) dan 100 fixture deterministik di `fixtures/` beserta font terbuka di `fixtures/fonts/`.
*   **When**: Pengembang menjalankan `cargo run -p subrs-diff-test --release -- --fixtures fixtures/ --out target/diff/`.
*   **Then**: Harness mengomposit kedua output ke latar `#808080`, menghitung `SSIM_RGB` pada *padded union bounding box* dan `bbox_delta_px`, menulis `report.json` beserta PNG `ref | rust | diff` khusus fixture yang gagal, dan keluar dengan kode non-zero bila ada fixture di bawah ambang G3.

### CUJ 4: Penanganan Input Malformed & Streaming Rusak

*   **Given**: Skrip dengan `{` tak tertutup, `ReadOrder` negatif atau `>= 1_000_000_000`, UUencode `[Fonts]` terpotong, `\blur 9999`, `\fs 99999`, `\p1` berisi `100_000` perintah, atau `\clip` vektor masif.
*   **When**: Input diproses via `ass_read_memory` atau `ass_process_chunk` lalu `ass_render_frame`.
*   **Then**: Tidak terjadi panic melewati batas C ABI, abort, UB, maupun pertumbuhan memori di luar batas NFR. Tag rusak dilewati secara *forgiving*, chunk dengan `ReadOrder` di luar rentang ditolak (`None`), parameter di-clamp, dan blok drawing melebihi batas dilewati seluruhnya dengan peringatan log.

## Technical Plan (Architecture)

### 1. Istilah Domain Ringkas

*   **`PlayResX`/`PlayResY` & `LayoutResX`/`LayoutResY`**: Dimensi kanvas virtual skrip ASS (`PlayRes`) dan resolusi tata letak acuan (`LayoutRes`) sebelum diskalakan ke resolusi frame video.
*   **`VSFilter`**: Renderer Windows historis yang menjadi acuan perilaku tidak tertulis ASS; metrik baris mengacu pada Windows GDI (`OS/2` `usWinAscent`/`usWinDescent`).
*   **`UnitsPerEm`**: Satuan koordinat internal font OpenType sebelum diskalakan ke piksel.
*   **`CodecPrivate` & `ReadOrder`**: Pada kontainer Matroska (MKV), `CodecPrivate` memuat header/style ASS awal trek, sedangkan tiap paket subtitle dikirim tanpa timestamp dengan ID urut/deduplikasi `ReadOrder`.
*   **`ASS_Image`**: Node linked-list output `libass` berisi alpha-mask **1 byte per piksel** (bukan 1 bit per piksel), bounding box, posisi layar, dan `color` dalam format `0xRRGGBBAA` ber-alpha terbalik (`0x00` opak, `0xFF` transparan; lihat [libass#740](https://github.com/libass/libass/issues/740)).
*   **`OpenType GSUB`/`OS/2`/`hhea`/`cmap`/`name`**: Tabel standar font untuk substitusi glyph kontekstual, metrik baris & gaya, pemetaan codepoint ke glyph, dan metadata nama font.

### 2. Arsitektur Workspace (3 Crate)

Satu crate inti (`subrs-core`) menampung seluruh modul pure Rust di bawah `#![forbid(unsafe_code)]`. Hanya dua batas yang dipisah menjadi crate tersendiri: isolasi `unsafe` FFI (`subrs-capi`) dan isolasi dependensi `libass` C dev-only (`subrs-diff-test`, termasuk uji layout `bindgen`).

```text
Input (.ass UTF-8 / MKV CodecPrivate + chunks / OS & embedded font bytes)
                         │
                         ▼
   ┌──────────────────────────────────────────────────────────────┐
   │  subrs-core  (#![forbid(unsafe_code)], owned data, pure Rust)  │
   │                                                              │
   │  parser ──► TrackData ──► layout (UAX #9 levels -> harfrust  │
   │                            shape -> logical wrap -> per-line │
   │                            BiDi reorder -> anim / collision) │
   │                                │                             │
   │             fonts ◄────────────┴──► raster (outline, \p1,    │
   │      (dir scan, alias,              3D clip, shadow/border/  │
   │       lazy cmap, byte stores)       fill merge, blur, clip)  │
   └────────────────────────────┬─────────────────────────────────┘
                                │ RenderedImage slices (8-bit alpha)
            ┌───────────────────┴───────────────────┐
            ▼                                       ▼
   [subrs-capi] (cdylib+rlib -> libass.so.9) [subrs-diff-test] (dev-only CLI)
   • single source of truth: ASS_Track     • membandingkan subrs-core vs
   • Box<TrackPriv> in parser_priv           libass C via FFI dev-only
   • libc malloc/free for C-visible ptrs   • abi_layout + dlopen_probe
   • ASS_Image headers -> slice subrs-core   • fixtures/ + fonts/ lokal
```

### 3. Pemilihan Crate Pure-Rust

*   **Font Parsing & Outline:** [googlefonts/fontations](https://github.com/googlefonts/fontations) (`read-fonts`, `skrifa`), dikunci pada satu versi `read-fonts` *lockstep* bersama `harfrust` di Fase 0.
*   **Text Shaping:** [harfbuzz/harfrust](https://github.com/harfbuzz/harfrust) — selalu membentuk glyph pada `UnitsPerEm`; `layout` menskalakan `advance`/`offset` secara manual ke fixed-point 26.6.
*   **BiDi & Unicode Properties:** [unicode-bidi](https://crates.io/crates/unicode-bidi) dan [icu_properties](https://crates.io/crates/icu_properties) (data terkompilasi untuk kelas `LineBreak` CJK).
*   **Geometri & Rasterisasi:** [linebender/kurbo](https://github.com/linebender/kurbo) dan [linebender/tiny-skia](https://github.com/linebender/tiny-skia) (CPU-only, `default-features = false`).

Seluruh pin versi kandidat, feature flags, serta mitigasi supply-chain (insiden `arrayref 0.3.10` / `proc-macro1`, 20 Agustus 2026 — [Safeguard.sh](https://safeguard.sh/resources/blog/arrayref-internment-crates-io-proc-macro1-build-script)) ditetapkan terpusat pada `Detailed Implementation Plan`.

### 4. Kontrak Tingkat Tinggi per Subsistem

*   **Single Source of Truth (`ASS_Track` vs `TrackPriv`):** Struktur C `ASS_Track` (non-opaque, `#[repr(C)]`) adalah satu-satunya sumber kebenaran untuk `styles`, `events`, dan field header (`PlayResX/Y`, `LayoutResX/Y`, `WrapStyle`, dll.). Pointer `ASS_Track.parser_priv` menyimpan `Box<TrackPriv>` yang hanya memuat metadata internal Rust (`ReadOrder` FIFO ring dedup, flag `check_readorder`, byte font `[Fonts]`, indeks interval aktif terurut menurut `Start`). Seluruh string dan array yang terlihat C dialokasikan dengan `libc::malloc`/`calloc`/`realloc`/`free` agar aman saat pemanggil C mengubah atau mengganti pointer.
*   **Parser & Override Tags:** Toleran terhadap file rusak (`{` tak tertutup, nilai invalid diabaikan). Aturan konflik: *event-level first-wins* (`\pos`, `\move`, `\org`, `\fad`/`\fade`, `\an`, `\a` — bertahan melewati `\r`), *sequential last-wins* (tag gaya/transformasi — direset oleh `\r[Style]`), dan `\clip`/`\iclip` (*last-wins* di luar `\t`, tidak direset `\r`, urutan sekuensial saat berada di dalam `\t`). `\N` selalu hard newline; `\n` adalah hard newline hanya saat `WrapStyle == 2`, selain itu spasi `' '`; `\h` (`U+00A0`) tidak dipangkas sebagai trailing space. `[V4 Styles]` legacy dipetakan dengan quirk libass/VSFilter: `TertiaryColour` diabaikan, `BackColour` dipakai untuk outline+shadow, `AlphaLevel` mengatur alpha front dan alpha back dikunci `0x80`, serta mapping alignment/`\a` mengikuti quirk `4`/`8`. `YCbCr Matrix` diparse ke enum ABI lengkap (`Default`, `Unknown`, `None`, `TV/PC 601/709/240M/FCC`) dan diekspos lewat `ASS_Track.YCbCrMatrix`.
*   **Fonts (Tanpa `libfontconfig`):** Memindai direktori font standar platform — Linux (`/usr/share/fonts`, `/usr/local/share/fonts`, `$XDG_DATA_HOME/fonts` atau `$HOME/.local/share/fonts` + `$HOME/.fonts`), macOS (`/System/Library/Fonts`, `/Library/Fonts`, `$HOME/Library/Fonts`), Windows (`%WINDIR%\Fonts`, fallback `C:\Windows\Fonts`) — + `ass_set_fonts_dir` (dapat dimatikan untuk `subrs-diff-test` dan `ASS_FONTPROVIDER_NONE`), hanya membaca tabel `name` dan `OS/2` saat pemindaian awal, memparse `cmap` secara *lazy* pada *glyph miss*, serta memakai tabel alias statis Windows/generic → font terbuka Linux. Penyimpanan dibagi menjadi 3 ruang terhitung jelas: cache font OS yang dapat dimuat ulang (plain `HashMap` di Fase 1; LRU `64 MiB` bila diperlukan di Fase 3), memory fonts library (`ass_add_font`), dan embedded fonts per track (`[Fonts]`).
*   **Layout (Urutan Benar UAX #9 & Shaping):**
    1. Pecah hard newline (`\N`, serta `\n` jika `WrapStyle == 2`).
    2. Jalankan analisis level embedding **UAX #9** (`unicode-bidi`) pada paragraf logis untuk menentukan arah `LTR`/`RTL` tiap karakter.
    3. Pecah run shaping hanya pada perubahan `(font_id, font_size_px, direction_level)` (tidak memutus sambungan huruf Arab/Indic akibat perubahan warna/alpha).
    4. Jalankan `harfrust::shape` per run dan skalakan hasil ke fixed-point 26.6.
    5. Lakukan **line wrapping logis** (`WrapStyle 0..3` / `\q`) memakai lebar *advance* hasil shaping dan aturan `LineBreak` CJK. Buang trailing ASCII `0x20` hanya dari perhitungan lebar alignment.
    6. Jalankan **reordering visual UAX #9** per baris visual hasil wrap.
    *   Karaoke mendukung `\k`/`\kf`/`\K` serta `\ko` (outline reveal) / `\kt` (offset mulai); drawing mendukung `\p1..\p4` dengan skala `1/2^(p-1)`; `\a` legacy dinormalisasi ke `\an1..9` dengan quirk VSFilter (`\a4`/`\a8` → `\a5`).
    *   *Collision `Collisions: Normal`:* mengelompokkan event non-`\pos`/`\move` per `(Layer, vertical_group)` dan mengunci posisi vertikal saat `start_ms` agar teks tidak meloncat di tengah tampilan. `Collisions: Reverse` diparse, tetapi libass 0.17.x memperlakukannya identik dengan `Normal` sehingga perilaku render disamakan.
*   **Raster Pipeline (Termasuk Shadow & Blur Dinamis):**
    *   Skala `\fs` dipetakan ke `OS/2 (usWinAscent + usWinDescent)` (bukan `UnitsPerEm`); skala `X` memakai `scale_x = scale_y / par` agar video anamorfik proporsional.
    *   Urutan per event: ekstraksi outline (`skrifa` Y-up → flip Y-down → faux bold/italic) → penggabungan drawing `\p1..\p4` → transformasi 3D + homogeneous near-plane clipping → perluasan bounding box `blur_pad = ceil(3 * sigma)` dan interseksi ke area layar (+ margin blur) **sebelum alokasi** → rasterisasi via `tiny-skia::Mask` → komposit coverage tak berwarna per grup warna layer memakai `max(dst, src)` (menghilangkan penumpukan alpha antar-glyph) + pengurangan fill dari outline (`out_a = out_a.saturating_sub(fill_a)`) → pembentukan layer **Shadow** (dari mask outline jika `\bord > 0` atau `BorderStyle == 3`, else fill, digeser `(xshad, yshad)`) → blur `\be` (binomial 3×3) lalu `\blur` (Gaussian 1D untuk `sigma <= 2.0`, 3-pass sliding-window box blur `O(1)` untuk `sigma > 2.0`) → karaoke split (`\2c`/`\2a` vs `\1c`/`\1a` pada `clip_x`) → `\clip`/`\iclip` → potong ke `[0, frame_w) × [0, frame_h)` → kalikan opasitas `\fad`/`\fade` → emit `RenderedImage` berurutan: **Shadow (`2`) → Outline (`1`) → Character (`0`)**.
*   **Pre-Layout Change Detection & Caching (Fase 3, Measure-First):**
    *   Di Fase 1–2, font OS memakai `HashMap` biasa tanpa LRU kompleks. Pada Fase 3, baseline *uncached* diukur terlebih dahulu lewat `--no-cache`, baru kemudian cache diaktifkan sesuai kebutuhan G6 (`OutlineCache`, `GlyphBitmapCache` khusus glyph 2D tanpa `be`/`blur`, `LayoutCache` hasil shape/wrap/reorder per state geometri, serta pre-layout change check berbasis interval terurut yang mengembalikan `0` bila identik atau `2` bila berubah).
*   **C ABI Safety & Concurrency (`subrs-capi`):**
    *   `AssLibrary` memakai `Arc<RwLock<LibraryState>>` (`Send + Sync`, tanpa field `message_cb` yang tidak terpakai); `AssRenderer` bersifat `!Sync` (satu thread per renderer); header `ASS_Image` menunjuk langsung ke slice `alpha` milik `subrs-core::Renderer` (zero-copy).
    *   Setiap fungsi `extern "C"` memakai `#[unsafe(no_mangle)]` (edisi Rust 2024) dan dibungkus `std::panic::catch_unwind` dengan nilai fallback terdefinisi.
    *   Daftar ekspor simbol akhir diselaraskan dengan dump `nm -D -u` binary `mpv`/`ffmpeg` di Fase 0 sebelum implementasi fungsi tambahan.

## Alternatives Considered

### Alternative A: Rencana Penuh ~32 Minggu (Custom Rasterizer, SIMD Manual, GPU `wgpu`, 4-Tier Cache)

*   **Pros**: Kendali penuh atas scanline rasterization dan ruang optimasi 4K lebih tinggi.
*   **Cons**: Durasi berlipat ganda (~32 minggu vs 12–16 minggu) dan menunda pemutaran end-to-end terlalu lama. Jalur GPU hybrid berpotensi menambah overhead upload/readback tekstur untuk bitmap subtitle kecil.
*   **Reason for Rejection**: Rejected by author: tujuan v1.0 adalah engine pure Rust yang selesai dijalankan di `mpv` dan FFmpeg; optimasi rasterizer kustom, SIMD manual, dan GPU backend ditunda setelah v1.0 terukur.

### Alternative B: Hybrid Rust + Binding C (`freetype-sys`, `harfbuzz-sys`, `fribidi-sys`, `fontconfig-sys`)

*   **Pros**: Deviasi rasterisasi/shaping paling rendah dan waktu pengembangan jauh lebih singkat.
*   **Cons**: Melanggar G1 (nol dependensi library teks/grafis C) dan mempertahankan risiko keamanan memori pada keempat library C tersebut.
*   **Reason for Rejection**: Rejected by author: proyek mewajibkan arsitektur pure Rust tanpa link atau `dlopen` ke keempat library C tersebut.

### Alternative C: Pemisahan 5 Crate Internal (`ass-parser`, `ass-layout`, `ass-raster`, `subrs-capi`, `subrs-diff-test`)

*   **Pros**: Isolasi kompilasi terpisah antar-tahap sejak awal.
*   **Cons**: Selama seluruh crate berstatus `publish = false`, pemisahan 3 crate internal memicu duplikasi kepemilikan font, pemecahan parser `\p1`/`\clip`, dan konversi DTO lintas-crate.
*   **Reason for Rejection**: Rejected by author: menggabungkannya ke satu crate `subrs-core` (`#![forbid(unsafe_code)]`) menjaga keamanan memori yang sama dengan kompleksitas lebih rendah.

### Alternative D: `fontique` Default vs. Pemindai Direktori OS Pure Rust

*   **Pros**: `fontique` default menyediakan enumerasi OS lintas platform.
*   **Cons**: Di Linux, fitur `system`/`fontconfig-dlopen` memuat `libfontconfig` saat runtime (melanggar G1). Mematikan `system` tetap mewajibkan penulisan pemindai direktori dan loader sendiri.
*   **Reason for Rejection**: Rejected by author: `subrs-core::fonts` memindai direktori OS langsung dengan `read-fonts` dan tabel alias statis agar *lazy `cmap`* dan byte-accounting cache menyatu tanpa lapisan tambahan.

### Alternative E: Memakai / Fork `altqx/rassa`, `mlm-games/reassarus`, atau `wiedymi/ass-rs`

*   **Pros**: Menghemat sebagian boilerplate parser awal.
*   **Cons**: `altqx/rassa` memosisikan `librassa.so` sebagai ABI utama (`libass.so` hanya target kompatibilitas eksperimental); `wiedymi/ass-rs` berfokus pada editor modular dengan `ass-renderer` masih WIP; `mlm-games/reassarus` berfokus pada plugin dan `no_std`. Menyelaraskan internalnya ke `ASS_Track` transparan memakan biaya adaptasi tinggi.
*   **Reason for Rejection**: Rejected by author: workspace 3-crate baru menjaga fokus langsung pada kontrak `libass.so.9`, sementara repo-repo tersebut dijadikan referensi bacaan.

### Alternative F: `harfrust` vs. `rustybuzz`, dan Gaussian Penuh vs. Box Blur

*   **Pros**: `rustybuzz` lebih lama hadir; Gaussian eksak menghasilkan kurva frekuensi mulus untuk semua `sigma`.
*   **Cons**: `rustybuzz` bergantung pada `ttf-parser` sehingga menduplikasi parser font di samping `skrifa`/`read-fonts`. Gaussian eksak pada `sigma = 32.0` (`radius = 96`, 386 multiply-add/px) mengancam target `<= 10 ms/frame`.
*   **Reason for Rejection**: Rejected by author: `harfrust` menyatu dengan `read-fonts`, dan 3-pass sliding-window box blur (`O(1)` per piksel) digunakan di atas `sigma = 2.0`.

### Alternative G: Boolean Path-Union Stroker untuk `\bord`

*   **Pros**: Menghasilkan kontur offset tergabung tanpa overlap pada level geometri.
*   **Cons**: Algoritma *offset curve* + *boolean union* rawan bug presisi numerik dan berisiko memperpanjang jadwal di luar 16 minggu.
*   **Reason for Rejection**: Rejected by author: komposit coverage `max(dst, src)` + `saturating_sub` fill dari outline menyelesaikan penumpukan alpha dan tembus fill tanpa boolean union analitik.

## Risks & Mitigations

| Risiko | Dampak | Mitigasi |
|---|---|---|
| Ketidakcocokan layout `#[repr(C)]` `ASS_Track`/`Style`/`Event` atau simbol hilang | Segfault / `symbol lookup error` di `mpv`/FFmpeg | Audit `nm -D -u` binary target + uji `bindgen` layout (`subrs-diff-test/tests/abi_layout.rs`) terhadap `ass_types.h` di Fase 0. |
| Duplikasi minor version `read-fonts` antara `skrifa` & `harfrust` | Gagal kompilasi atau tipe tidak kompatibel | Kunci keduanya pada satu versi `read-fonts` di Fase 0; gagal CI bila `cargo tree -d` menampilkan lebih dari satu `read-fonts`. |
| Mutasi langsung struct `ASS_Track` oleh pemanggil C | Cache basi atau allocator mismatch (UB) | `ASS_Track` menjadi single source of truth; alokasi via `libc::malloc`/`free`; change digest dihitung dari field aktif `ASS_Track`. |
| Gap alias font Linux tanpa `fontconfig` | Nama Windows (`Arial`, `MS Gothic`) jatuh ke font tak cocok | Tabel alias statis ke font terbuka Linux + dukungan attachment MKV/`[Fonts]`. |
| Keterbatasan `harfrust` (*Arabic fallback synthesis*) | Shaping keliru pada font Arab tanpa tabel `GSUB` | Tercatat di Non-Goals; fixture Arab memakai `Noto Sans Arabic` OpenType penuh. |
| Residual deviasi border semi-transparan (`\3a` parsial) | Artefak kecil dibanding stroker `libass` | Coverage merge `max(dst, src)` + `saturating_sub`; dievaluasi pada fixture `21_v11_semi_border_alpha` (SSIM `0.9914`, bbox delta `0`), boolean stroker ditunda. |
| Supply-chain crate transitif (mis. `arrayref 0.3.10` / `proc-macro1`) | Eksekusi kode saat build | `Cargo.lock` committed, `[patch.crates-io]`/`deny.toml` deny list, dan `cargo audit` di CI. |
| Drift versi `libass` C pada CI | Regresi palsu SSIM | Patok image/versi `libass-dev` di CI (dikonfirmasi pada Fase 0) dan matikan fallback OS pada parity test. |

## Non-Functional Requirements

*   **Pure-Rust & Supply-Chain Security:**
    *   `subrs-core` memakai `#![forbid(unsafe_code)]`; seluruh `unsafe` hanya di `subrs-capi`.
    *   `libass.so.9` bebas link maupun `dlopen` ke `FreeType`, `HarfBuzz`, `FriBidi`, `Fontconfig` (diverifikasi `readelf -d`, `nm`, dan probe C `dlopen` `/proc/self/maps`).
    *   `deny.toml` dan `cargo audit` memblokir insiden `arrayref 0.3.10` / `proc-macro1` serta mendeteksi advisory RustSec yang dipublikasikan (bukan jaminan mutlak terhadap seluruh ancaman transitif masa depan).
*   **Batas Memori & Input Tidak Tepercaya (G4):**
    *   Decode `[Fonts]` UUencode: maks `64 MiB` per font, `256 MiB` total per track.
    *   `ass_add_font`: maks `64 MiB` per attachment, `256 MiB` total per library.
    *   `TrackPriv`: maks `100_000` event; dedup `ReadOrder` FIFO ring `65_536` entri; `ReadOrder < 0` atau `>= 1_000_000_000` ditolak (`None`).
    *   Panjang satu baris teks event: maks `1 MiB`; kedalaman nesting `\t`: maks `4`.
    *   Geometri & efek: `\fs <= 4096.0`, `\bord`/`\xbord`/`\ybord <= 256.0`, `\fscx`/`\fscy <= 2000.0`, perintah `\p1` dan vector `\clip` maks `16_384` perintah/blok (blok melebihi batas dilewati seluruhnya dengan peringatan log), `\clip(scale, ...)` clamped `1..=16`, `\blur <= 32.0`, `\be <= 16`, `MAX_FLATTENED_VERTICES = 65_536`.
    *   Alokasi buffer piksel/mask memakai pemeriksaan overflow dan `try_reserve`.
    *   `[profile.release]` wajib menetapkan `panic = "unwind"` agar `catch_unwind` di `subrs-capi` aktif.
*   **Performance & Latency (Single-Thread CPU, Release Build, `1920×1080`, `x86_64 >= 3.0 GHz`):**
    *   Dialog standar (2 baris, `<= 80` glyph, `\bord 2`, `\shad 1`): `<= 2 ms/frame`.
    *   Heavy typesetting (5 event aktif, `150` glyph, 1 shape `\p1` `<= 200` perintah, 3D, `\blur 8.0`): `<= 10 ms/frame`.
    *   Frame statis (`detect_change == 0`): `< 0.1 ms/frame`.
    *   Batas cache default Fase 3: OS font store `<= 64 MiB`, `OutlineCache` `<= 16 MiB`, budget glyph `<= 32 MiB` (dibagi `LayoutCache` 4 MiB, mask glyph per-karakter 14 MiB, dan layer event 14 MiB). `ass_set_cache_limits(renderer, glyph_max, bitmap_max_size)` memetakan `glyph_max > 0` ke batas jumlah entri `GlyphBitmapCache` (0 = default/tanpa batas entri) dan `bitmap_max_size > 0` (MiB) ke total budget layout+glyph+event (`<= 0` mengembalikan default `32 MiB`).
*   **Lisensi:** Lisensi ganda `MIT OR Apache-2.0` (kompatibel dengan seluruh crate Rust yang digunakan; tidak menautkan `libass` ISC ke artefak rilis).
*   **Rollout & Rollback:** Integrasi memakai `LD_PRELOAD=./target/release/libass.so.9` tanpa menimpa `/usr/lib/libass.so.9`; rollback dilakukan dengan menghapus variabel lingkungan `LD_PRELOAD`.

## Open Questions (Non-Blocking / Post-v1.0)

*   **Q1 — Nama Publik crates.io:** `ass-rs` sudah terpakai (*Aptoma Smooth Storage*); nama final ditentukan sebelum publikasi.
*   **Q2 — Evaluasi Residual Border Semi-Transparan:** Tervalidasi pada fixture `21_v11_semi_border_alpha` (`SSIM_RGB 0.9914`, `bbox_delta_px 0`): residual kecil dan terlokalisasi, sehingga boolean-union stroker belum diperlukan.
*   **Q3 — Validasi Direktori Font macOS/Windows:** Logika path `/System/Library/Fonts`, `/Library/Fonts`, `$HOME/Library/Fonts`, `%WINDIR%\Fonts`, fallback `C:\Windows\Fonts`, serta scanner ekstensi/nama case-insensitive sudah ditutup unit test lintas platform; validasi runtime pada mesin fisik tetap opsional.
*   **Q4 — *Arabic Fallback* di `harfrust`:** Menunggu dukungan hulu atau mewajibkan font OpenType `GSUB`.

## Additional Resources

*   Referensi hulu `libass`: [libass/libass](https://github.com/libass/libass), [libass#937 (ReadOrder negatif)](https://github.com/libass/libass/issues/937), [libass#740 (format warna `ASS_Image`)](https://github.com/libass/libass/issues/740).
*   Crate pure Rust: [googlefonts/fontations](https://github.com/googlefonts/fontations), [harfbuzz/harfrust](https://github.com/harfbuzz/harfrust), [linebender/kurbo](https://github.com/linebender/kurbo), [linebender/tiny-skia](https://github.com/linebender/tiny-skia), [unicode-bidi](https://crates.io/crates/unicode-bidi), [icu_properties](https://crates.io/crates/icu_properties), [fontique](https://crates.io/crates/fontique).
*   Advisories & proyek serupa: [Insiden `arrayref 0.3.10` / `proc-macro1`](https://safeguard.sh/resources/blog/arrayref-internment-crates-io-proc-macro1-build-script), [altqx/rassa](https://github.com/altqx/rassa), [mlm-games/reassarus](https://github.com/mlm-games/reassarus), [wiedymi/ass-rs](https://github.com/wiedymi/ass-rs).

## Future Improvements

*   Boolean-union stroker hanya bila perluasan corpus berikutnya menemukan deviasi bermakna di atas coverage-buffer compositing (Q2 saat ini tervalidasi baik).
*   SIMD manual atau paralelisasi `rayon` opsional bila profiling 4K 60fps memerlukannya.
*   Ekspor tekstur GPU `wgpu` + compositing layer + pipeline efek blur/shadow/line-box/karaoke dengan resource pooling (`crates/subrs-gpu`) sudah tersedia pasca-`v0.1.0`; rasterisasi vektor/fill/stroke GPU penuh (`vello`/compute) tetap opsional.
*   Perluasan corpus ke 100+ skrip typesetting anime sudah dilakukan pasca-`v0.1.0` (100 fixture / 139 baris parity, 139/139 lulus); fuzzing jangka panjang/berkelanjutan dan optimasi lanjutan (mis. SIMD manual atau paralelisasi) tetap opsional.
*   Transformasi/ekspor warna `YCbCr Matrix` di sisi konsumen bila diperlukan (metadata ABI sudah lengkap, mengikuti model RGB `libass`).

--------------------------------------------------------------------------------

## Detailed Implementation Plan

Seluruh path relatif terhadap root repository baru (`ass-engine/`). Seluruh kontrak arsitektur, rumus, konstanta tuning awal, dan daftar file dikunci di sini; item yang memerlukan verifikasi lingkungan (exact lockstep `read-fonts` di `Cargo.lock`, versi image `libass-dev` CI, dan hasil `nm -D -u` binary `mpv`/`ffmpeg` lokal) diselesaikan pada **Fase 0**.

### Prasyarat Toolchain

*   Rust stable `>= 1.88` (edisi `2024`; `rust-version` dikunci di `Cargo.toml` setelah `cargo update` Fase 0).
*   Dev/CI only: `pkg-config`, `libass-dev` (versi dipatok di CI image, target referensi `0.17.4` sesuai `ass_library_version = 0x1704000`), `libclang-dev` + `bindgen-cli` (untuk `abi_layout`), `gcc` (untuk `dlopen_probe.c`), `binutils` (`readelf`, `nm`), `cargo-audit`, `cargo-deny`, `mpv`, `ffmpeg` (dengan `--enable-libass`), serta nightly + `cargo-fuzz` untuk target fuzzing.

### Urutan Fase Vertical Slice (12–16 Minggu)

*   **Fase 0 (Minggu 1–2) — Skeleton, Audit ABI & Vertical Slice Pertama:**
    *   Scaffold 3 crate (`subrs-core`, `subrs-capi`, `subrs-diff-test`), kunci `Cargo.lock` dengan satu versi `read-fonts`, buat `scripts/stage_libass.sh`, jalankan audit `nm -D -u` pada `mpv` & `ffmpeg` target (simpan di `docs/abi_symbols_lock.txt`), dan jalankan `abi_layout` + `dlopen_probe` pada stub `subrs-capi`.
    *   Render 1 fixture dialog Latin statis (`fixtures/01_dialogue_latin.ass`) end-to-end melalui `subrs-core` → PNG perbandingan dan `report.json` di `subrs-diff-test`.
    *   *Checkpoint:* `cargo build --workspace --exclude subrs-diff-test --release` berhasil, `scripts/stage_libass.sh` + cek `readelf`/`nm`/`dlopen_probe` lulus, `report.json` tercatat.
*   **Fase 1 (Minggu 3–6) — Pemutaran Dialog di `mpv` & FFmpeg:**
    *   Implementasi `parser` untuk seluruh tag/escape v1.0 (tag Fase 2 diparse ke AST dan dicatat peringatan no-op di layout/raster sampai Fase 2 selesai), `[Fonts]` UUencode, `parse_chunk` berbatas `ReadOrder`, dan `parse_data`.
    *   Implementasi `fonts` (plain `HashMap<FontId, Arc<[u8]>>` untuk font OS tanpa LRU dulu, memory fonts, alias table, lazy `cmap`), `layout` (metrik `OS/2`, scaling `PlayRes`/`LayoutRes`/`PAR`, UAX #9 levels → `harfrust::shape` → wrapping logis `WrapStyle 0..3` + CJK + trailing `0x20` vs `\h` → per-line BiDi reorder), dan `raster` dasar (outline, faux bold/italic, border coverage `max` + `saturating_sub`, `BorderStyle = 3`, shadow).
    *   Hubungkan simbol `subrs-capi` sesuai daftar wajib + hasil `docs/abi_symbols_lock.txt`.
    *   Buat dan jalankan `fuzz_parse` (`300s`, `-rss_limit_mb=512`).
    *   *Checkpoint:* seluruh fixture kategori `dialogue` lulus `bbox_delta_px <= 2` & `SSIM_RGB >= 0.96`; pemutaran MKV `mpv` (`--vo=image`) dan hardsub FFmpeg lulus exit 0 dengan subtitle ter-render; 0 crash/OOM diamati pada fuzz 300s.
*   **Fase 2 (Minggu 7–11) — Vector & Effects:**
    *   Implementasi `\p1` (`m, n, l, b, s, p, c`, `\pbo`), transformasi 3D + homogeneous near-plane clipping (kalibrasi konstanta `z_cam` terhadap `subrs-diff-test`), `\t`/`\move`/`\fad`/`\fade`, `\be` + blur dinamis (`sigma <= 2.0` Gaussian, `> 2.0` 3-pass sliding-window box blur), rect & vector `\clip`/`\iclip`, karaoke `\k`/`\kf`/`\K` dual-layer, dan `Collisions: Normal`.
    *   *Checkpoint:* seluruh 19 fixture (`dialogue` dan `typesetting`) lulus ambang G3.
*   **Fase 3 (Minggu 12–16) — Benchmark, Targeted Caching & Hardening:**
    *   Ukur baseline *uncached* terlebih dahulu (`cargo run -p subrs-diff-test --release -- --bench --no-cache`).
    *   Aktifkan `cache.rs` (pre-layout change check `0`/`2` dengan indeks interval terurut, LRU `64 MiB` OS font store, `OutlineCache` `16 MiB`, `GlyphBitmapCache` `32 MiB` khusus 2D tanpa `be`/`blur`).
    *   Jalankan `fuzz_parse` ulang (`300s`, `-rss_limit_mb=512`), `cargo audit`, `cargo deny check`, dan smoke test penuh `mpv`/FFmpeg + `dlopen_probe`.
    *   *Checkpoint:* G1–G6 lulus seluruhnya.

### Target Files to Create/Modify

#### 1. `Cargo.toml`, `Cargo.lock`, dan `deny.toml` (Create)

*   **Type / Scope**: Konfigurasi Workspace & Supply-Chain Policy.
*   **Proposed Changes**:
    *   Members: `crates/subrs-core`, `crates/subrs-capi`, `crates/subrs-diff-test` (exclude `crates/subrs-core/fuzz`).
    *   `[workspace.package]`: `edition = "2024"`, `rust-version = "1.88"`, `license = "MIT OR Apache-2.0"`, `publish = false`.
    *   `[workspace.dependencies]` (kandidat awal untuk lockstep Fase 0):
        *   Inti: `read-fonts = "0.47.0"`, `skrifa = "0.50.0"`, `harfrust = "0.15.0"`, `kurbo = "0.13.0"`, `tiny-skia = { version = "0.12.0", default-features = false }`, `unicode-bidi = "0.3.18"`, `icu_properties = { version = "2.4.0", features = ["compiled_data"] }`, `arrayref = "=0.3.9"`, `tracing = "0.1"`.
        *   Khusus `subrs-capi`: `libc = "0.2"`.
        *   Khusus `subrs-diff-test`: `png = "0.18.0"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `toml = "0.8"`, `pkg-config = "0.3"` (build-dep).
    *   `[profile.release]`: `lto = "thin"`, `codegen-units = 1`, `panic = "unwind"`.
    *   `deny.toml`: `[advisories]` default RustSec fail; `[licenses]` allowlist `["MIT", "Apache-2.0", "Unicode-3.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib"]`; `[bans]` `multiple-versions = "deny"` untuk `read-fonts`, `deny = [{ name = "arrayref", version = "=0.3.10" }, { name = "proc-macro1" }]`; `[sources]` hanya `crates.io`.
    *   `Cargo.lock`: di-commit sejak Fase 0 dan terkunci pada satu versi `read-fonts` dan `arrayref = "0.3.9"`.

#### 2. `scripts/stage_libass.sh`, `docs/abi_symbols_lock.txt`, dan `.github/workflows/ci.yml` (Create)

*   **Type / Scope**: Skrip staging artifact, lock daftar simbol target, dan CI.
*   **Proposed Changes**:
    *   `scripts/stage_libass.sh`: `set -euo pipefail`, membuat symlink relatif `ln -sf libsubrs_capi.so target/release/libass.so.9` dan `ln -sf libsubrs_capi.so target/release/libass.so`.
    *   `docs/abi_symbols_lock.txt`: daftar simbol `ass_*` hasil `nm -D -u` pada binary `mpv`/`ffmpeg` referensi di Fase 0.
    *   `ci.yml`:
        *   Job 1 (`pure-rust`): `cargo build --workspace --exclude subrs-diff-test --release`, `cargo test --workspace --exclude subrs-diff-test`, `cargo clippy --workspace --exclude subrs-diff-test --all-targets -- -D warnings`, cek satu versi `read-fonts` (`test -z "$(cargo tree --workspace --exclude subrs-diff-test -d | grep '^read-fonts ' || true)"`), `cargo audit`, `cargo deny check`, jalankan `bash scripts/stage_libass.sh`, upload `target/release/libass.so.9` sebagai artifact, lalu jalankan cek negated `! readelf -d` + `! nm` (cek `freetype|harfbuzz|fribidi|fontconfig` dan prefiks `FT_|hb_|Fc|fribidi_`).
        *   Job 2 (`parity-and-smoke`): container Linux dengan versi `libass-dev`, `libclang-dev`, `bindgen-cli`, `mpv`, `ffmpeg` dipatok (digest dikunci di Fase 0); download artifact `libass.so.9`; kompilasi & jalankan `dlopen_probe.c`; jalankan `cargo clippy -p subrs-diff-test --all-targets -- -D warnings`, `cargo test -p subrs-diff-test --test abi_layout`, `cargo run -p subrs-diff-test --release -- --fixtures fixtures/ --out target/diff/`, `--bench`, serta smoke test `mpv --vo=image` dan `ffmpeg` dengan `LD_DEBUG=libs`.

#### 3. `crates/subrs-core/Cargo.toml` dan `crates/subrs-core/src/lib.rs` (Create)

*   **Type / Scope**: Crate pure Rust tunggal (`#![forbid(unsafe_code)]`, `[lints.rust] unsafe_code = "forbid"`).
*   **Proposed Changes**: Mengekspor:
    *   `pub struct Library`: membungkus `FontIndex`, `FontByteStore`, `font_generation: u64`, dan konfigurasi cache (`LibraryConfig { scan_system_fonts: bool, extra_font_dirs: Vec<PathBuf>, max_os_font_bytes: usize, max_mem_font_bytes: usize }`).
    *   `pub struct RenderConfig`: `frame_w: u32`, `frame_h: u32`, `storage_w: u32`, `storage_h: u32`, `par: f32`, `dar: f32`, `sar: f32`, `aspect_mode: AspectMode` (`PixelAspect` | `Ratio` | `Default`), `font_scale: f32` (default `1.0`), `line_spacing: f32` (`0.0`), `line_position: f64` (`0.0`), `margins: Margins { top, bottom, left, right: i32 }`, `use_margins: bool`, `hinting: HintingMode` (`None` — v1.0 no-op), `cache_enabled: bool` (default `true`; `false` untuk `--no-cache`), `glyph_cache_bytes: usize` (`32 MiB`), `outline_cache_bytes: usize` (`16 MiB`).
    *   `pub struct RenderedImage`: `x: i32`, `y: i32`, `w: u32`, `h: u32`, `stride: usize`, `alpha: Vec<u8>` (1 byte/px), `color: u32` (`0xRRGGBBAA`, `0x00` opak / `0xFF` transparan), `kind: ImageKind` (`Character = 0`, `Outline = 1`, `Shadow = 2`).
    *   `pub enum ChangeKind`: `Unchanged = 0`, `Content = 2`.
    *   `pub struct Renderer`: `new(cfg: RenderConfig) -> Self`, `set_config(&mut self, cfg: RenderConfig)`, `render_frame(&mut self, lib: &Library, track: &TrackView<'_>, now_ms: i64) -> (&[RenderedImage], ChangeKind)`.
    *   Diagnostik peringatan memakai `tracing::warn!` (tidak ada panic untuk input malformed).

#### 4. `crates/subrs-core/src/parser/{mod.rs, script.rs, tags.rs, chunk.rs, uudecode.rs}` (Create)

*   **Type / Scope**: Submodul parser dan metadata `TrackPriv` (`#![forbid(unsafe_code)]`).
*   **Proposed Changes**:
    *   `ScriptInfo`, `StyleData` (23 kolom `[V4+ Styles]` termasuk `Bold: i32` `-1`/`0`/`100..=900`), `EventData` (`read_order`, `layer`, `start_ms`, `duration_ms`, `style_idx`, `name`, `margin_l/r/v`, `effect`, `text`), `EmbeddedFont { name: String, data: Arc<[u8]> }`, dan `TrackPriv` (FIFO ring dedup `VecDeque<i64>` + `HashSet<i64>` kapasitas `65_536` entri, `check_readorder: bool` default `true`, `fonts: Vec<EmbeddedFont>`, `total_font_bytes: usize`, indeks interval aktif terurut menurut `start_ms`).
    *   `parse_script(input: &[u8]) -> ParsedTrack` & `parse_codec_private(data: &[u8]) -> ParsedTrack`: strip UTF-8 BOM, decode lossy ke UTF-8 (`U+FFFD`), dukung remapping header `Format:`, abaikan baris `> 1 MiB` (log peringatan), parser waktu `H:MM:SS.cc` ke `ms`.
    *   `parse_data(data: &[u8]) -> Vec<EventData>` (baris `Dialogue:`/`Comment:` ber-timestamp).
    *   `parse_chunk(priv_state: &mut TrackPriv, data: &[u8], timecode_ms: i64, duration_ms: i64) -> Option<EventData>`: decode lossy UTF-8, batas `1 MiB`, `splitn(9, ',')` (kurang dari 9 kolom diabaikan); `read_order` harus `0 <= ro < 1_000_000_000` (selain itu return `None`); `duration_ms <= 0` mengembalikan `None`; `timecode_ms` negatif di-clamp `0` atau disimpan apa adanya dengan `saturating_add` saat menghitung `end_ms`; tolak bila `total_events >= 100_000`.
    *   `tags.rs`: enum `OverrideTag` (mencakup `\pos`, `\move`, `\org`, `\fad`/`\fade`, `\an`, `\a`→`\an`, `\fn`, `\fs`, `\fscx/y`, `\fsp`, `\bord`/`\xbord`/`\ybord`, `\shad`/`\xshad`/`\yshad`, `\c`/`\1c..\4c`, `\alpha`/`\1a..\4a`, `\frx/y/z`, `\fax/y`, `\be`, `\blur`, `\q`, `\p`, `\pbo`, `\b`, `\i`, `\u`, `\s`, `\fe`, `\r[Style]`, `\k`/`\kf`/`\K`, `\clip`/`\iclip` rect 4-arg vs vector 1/2-arg, `\t` 1/2/3/4-arg), fungsi `parse_text_runs(text: &str) -> Vec<TextSegment>` (`Text`, `HardBreak` `\N`, `SoftBreak` `\n`, `HardSpace` `\h`, `Tags`). Nested `\t > 4` diabaikan; angka negatif/NaN pada `\fs`/`\bord`/`\blur`/`\be`/`\fscx`/`\fscy` di-clamp (`\fs <= 4096.0`, `\bord <= 256.0`, `\fscx/y <= 2000.0`, `\blur <= 32.0`, `\be <= 16`).
    *   `uudecode.rs`: `pub fn decode_ass_font(lines: &[&str]) -> Option<Vec<u8>>`: header `fontname:` case-insensitive, validasi tiap byte `33..=96` (byte invalid → batalkan font tersebut dengan peringatan), konversi 4→3 byte `(b - 33)` dengan penanganan sisa 2/3 karakter di baris akhir, batas `64 MiB`/font dan `256 MiB`/track.

#### 5. `crates/subrs-core/src/fonts.rs` (Create)

*   **Type / Scope**: Pure-Rust `FontIndex`, alias statis, lazy `cmap`, dan penyimpanan byte font.
*   **Proposed Changes**:
    *   Tipe: `FontId(u32)`, `FontFace { id, path: Option<PathBuf>, face_index: u32, names: Vec<String>, weight: u16, italic: bool, cmap: OnceCell<CmapSet> }`.
    *   Penyimpanan terpisah & jelas: (1) OS fonts: plain `HashMap<FontId, Arc<[u8]>>` di Fase 1, ditingkatkan ke LRU `64 MiB` di Fase 3 (file OS tunggal `> 64 MiB` tidak disimpan di LRU, dibaca langsung sekali pakai); (2) Library memory fonts (`ass_add_font`): maks `64 MiB`/file, `256 MiB` total, tidak di-evict oleh LRU OS; (3) Track embedded fonts (`TrackPriv.fonts`): maks `64 MiB`/file, `256 MiB` total.
    *   `scan_dirs`: rekursif untuk ekstensi `.ttf`, `.otf`, `.ttc`, `.otc` pada `/usr/share/fonts`, `/usr/local/share/fonts`, `$XDG_DATA_HOME/fonts` (fallback `$HOME/.local/share/fonts`), `$HOME/.fonts`, dan `extra_font_dirs`; guard siklus symlink memakai `HashSet<PathBuf>` hasil `std::fs::canonicalize`.
    *   Prioritas tabel `name` (`nameID` `1`, `2`, `4`, `16`, `6` — case-insensitive): Windows Unicode `(3, 10)` / `(3, 1)` lalu Mac Roman `(1, 0)`; `weight`/`italic` dari `OS/2` (fallback `head.macStyle`). `cmap` diparse lazy (prioritas format 12 lalu format 4, platform 3 lalu 0).
    *   Tabel alias statis awal: `sans-serif`/`arial`/`helvetica` → `Liberation Sans` / `DejaVu Sans` / `Noto Sans`; `serif`/`times new roman` → `Liberation Serif` / `DejaVu Serif`; `monospace`/`courier new` → `Liberation Mono` / `DejaVu Sans Mono`; `ms gothic`/`meiryo`/`yu gothic` → `Noto Sans CJK JP`.
    *   Scoring kecocokan: exact memory font → exact OS font → alias → `|weight_diff| + (italic_mismatch ? 500 : 0)`. `clear_fonts()` mengosongkan memory fonts dan menaikkan `font_generation`.

#### 6. `crates/subrs-core/src/layout/{mod.rs, metrics.rs, bidi_wrap.rs, anim.rs, collision.rs}` (Create)

*   **Type / Scope**: Metrik, UAX #9 + shaping + wrapping logis, animasi, dan collision.
*   **Proposed Changes**:
    *   `metrics.rs`: `Fixed26_6(i32)` (`saturating` konversi, pembulatan `round`). Fallback `PlayRes`: jika `X == 0 || Y == 0`, gunakan `384×288` (kecuali satu sisi diset, hitung rasio `4:3`). `LayoutRes` default = `PlayRes`.
        *   `scale_y = frame_h / layout_res_y` (guard `frame_h == 0` → return kosong).
        *   `par` dari `AspectMode`: `PixelAspect` (`cfg.par > 0.0`), `Ratio` (`dar / sar` dengan guard `sar > 0.0`), default `1.0`.
        *   **`scale_x = scale_y / par`**.
        *   Skala `\fs`: `font_scale_px = (fs * scale_y * cfg.font_scale) / (win_ascent + win_descent)` (dari `OS/2`; fallback `hhea.ascender - hhea.descender`, lalu `units_per_em`).
        *   **`ScaledBorderAndShadow`**: jika `yes`, `\bord`/`\xbord`/`\xshad` dikalikan `scale_x`, `\ybord`/`\yshad`/`\blur` dikalikan `scale_y`, dan `\shad` seragam menjadi `(shad * scale_x, shad * scale_y)`; jika `no`, faktor border/shadow/`\blur` = `1.0`. `\be` tidak pernah diskalakan.
        *   Terapkan `line_spacing` sebagai tambahan antar-baris (px), `line_position` menggeser Y anchor event non-`\pos` (persentase tinggi frame), dan `margins` saat `use_margins == true`.
    *   `bidi_wrap.rs`: (1) pecah `\N` dan `\n` (`WrapStyle == 2`, selain itu `\n → ' '`), (2) `unicode_bidi::BidiInfo::new` per paragraf logis untuk level embedding, (3) pecah run pada `(font_id, font_size_px, level)`, (4) `harfrust::shape` (`UnitsPerEm → Fixed26_6`, tambah `\fsp`), (5) wrap logis `WrapStyle`: `0` (smart wrap atas >= bawah), `1` (greedy EOL), `2` (no wrap), `3` (smart wrap bawah >= atas), memakai peluang break `icu_properties::props::LineBreak` (`ID`, larang sebelum `CL`/`NS`/`EX` dan sesudah `OP`); pangkas trailing ASCII `0x20` dari lebar align (pertahankan `\h`), (6) `BidiInfo::reorder_line` per baris visual.
    *   `anim.rs`: `\t`: bila `t1`/`t2` tidak ada atau `(0, 0)` gunakan `[0, event_duration_ms]`; bila `t1 == t2` (dan `> 0`) terapkan state akhir saat `t >= t1`; bila `t1 > t2`, tukar atau abaikan durasi nol; `accel <= 0.0` → `1.0`; `p = ((t - t1) / (t2 - t1)).clamp(0.0, 1.0).powf(accel)`. `\fad(in_ms, out_ms)` / `\fade(...)` mengalikan **opasitas** `(255 - alpha)` (clamp bila `t1 + t2 > duration`). Karaoke `\k` (*hard step* per `10 * cs` ms) dan `\kf`/`\K` (interpolasi linear `clip_x` LTR/RTL).
    *   `collision.rs`: `Collisions: Normal` mengelompokkan berdasarkan `(Layer, group)` di mana `group = Bottom (1..3) | Middle (4..6) | Top (7..9)`; sort `(start_ms, event_index)`; cek tumpang tindih 2D bbox pada interval setengah-terbuka `[start_ms, end_ms)`; geser `Bottom` & `Middle` ke atas, `Top` ke bawah, di-clamp pada margin efektif (`event.margin > 0 ? event.margin : style.margin`), posisi dikunci pada `start_ms`.

#### 7. `crates/subrs-core/src/raster/{mod.rs, outline.rs, drawing.rs, transform3d.rs, blur.rs, clip.rs}` dan `crates/subrs-core/src/cache.rs` (Create)

*   **Type / Scope**: Rasterisasi CPU `tiny-skia`, efek 3D/blur/clip, shadow, dan cache Fase 3.
*   **Proposed Changes**:
    *   `outline.rs`: `skrifa::outline::OutlinePen` (koordinat **Y-up**!) → flip Y-down (`Affine::scale_non_uniform(1.0, -1.0)`) terlebih dahulu → faux bold (stroke `0.025 * font_size_px` bila style meminta bold dan `face.weight < 600`) → faux italic (`Affine::skew(-0.21, 0.0)` dengan pivot baseline `y = 0`, sehingga bagian atas miring ke kanan!). `HintingMode` diabaikan di v1.0.
    *   `drawing.rs`: `\p1` (`m, n, l, b, s, p, c`, konversi cubic B-spline ke cubic Bezier, `FillRule::Winding`, tutup kontur implisit pada `m` dan akhir drawing, `\pbo` menggeser Y dalam satuan `LayoutRes`), batas `16_384` perintah per blok (cull seluruh blok + `tracing::warn!`).
    *   `transform3d.rs`: seluruh perhitungan dalam satuan **FrameSize piksel** (`z_cam = 2000.0 * scale_y`, `near_plane = 100.0 * scale_y`, dikalibrasi terhadap `subrs-diff-test` di Fase 2); estimasi `est_scale = max(|scale_x * fscx/100|, |scale_y * fscy/100|)`; callback `kurbo::flatten(path.iter(), tol, |el| ...)` dengan `tol = (0.25 / est_scale).clamp(0.05, 2.0)` dan cap `MAX_FLATTENED_VERTICES = 65_536` (skip primitif + peringatan bila melampaui); shear `\fax`/`\fay` → skala `\fscx`/`\fscy` → rotasi Euler kanan-tangan `Z (-frz) → Y (fry) → X (frx)` terhadap pivot `\org` (default: anchor `\pos`/`\move(t)` atau margin `\an1..9`) → clipping Sutherland-Hodgman `z_cam + z >= near_plane` → proyeksi perspektif `(x * z_cam / (z_cam + z), y * z_cam / (z_cam + z))`.
    *   `blur.rs`: `\be` binomial 3×3 (`[1, 2, 1]` separabel, clamp `passes <= 16`); `\blur` (`sigma <= 32.0`, `<= 0` atau `NaN` → no-op): Gaussian 1D separabel (`sigma <= 2.0`) dan 3-pass sliding-window box blur (`sigma > 2.0`, lebar ideal `sqrt(4 * sigma^2 + 1)` dibagi 3 lebar ganjil terdekat), zero-pad di luar buffer hasil ekspansi `blur_pad = ceil(3 * sigma)`.
    *   `clip.rs`: rect `\clip(x1,y1,x2,y2)` (tukar bila terbalik) dan vector `\clip([scale,] drawing)` / `\iclip` (`scale` default `1`, clamped `1..=16`, faktor koordinat `1 / 2^(scale - 1)`, `FillRule::Winding`, cap `16_384` perintah).
    *   `mod.rs`: ekspansi bbox `blur_pad` → interseksi ke `[-blur_pad, frame_w + blur_pad) × [-blur_pad, frame_h + blur_pad)` → cek overflow & `try_reserve` → `tiny-skia::Mask::new(w, h)` (`BorderStyle = 1`: stroke `LineJoin::Round`, `LineCap::Round`, lebar `2 * bord_px`, untuk `\xbord != \ybord` skala path dengan `(ybord/xbord, 1.0)` → stroke `2 * ybord` → skala balik; `BorderStyle = 3`: kotak per baris dengan padding `(xbord, ybord)` warna `\3c`/`\3a`) → gabung coverage per `(event, color_key)` dengan `max(dst, src)` + kurangi combined fill `out_a.saturating_sub(fill_a)` → shadow (dari mask outline jika `\bord > 0` atau `BorderStyle == 3`, else fill, geser `(xshad_px, yshad_px)`) → blur `\be` lalu `\blur` → karaoke split (`\2c`/`\2a` vs `\1c`/`\1a`) → `\clip`/`\iclip` → crop output ke `[0, frame_w) × [0, frame_h)` → kalikan opasitas `\fad`/`\fade` → emit `RenderedImage` (lewatkan node `w == 0 || h == 0 || opacity == 0`) urutan `Shadow (2) → Outline (1) → Character (0)`.
    *   `crates/subrs-core/src/cache.rs` (Fase 3): pre-layout change key struktural `(render_cfg, font_generation, active_event_digest)` menggunakan indeks interval terurut di `TrackPriv` (`ChangeKind::Unchanged = 0` atau `Content = 2`); `OutlineCache` (`16 MiB` LRU); budget glyph `32 MiB` LRU dibagi `LayoutCache` (4 MiB), mask glyph per-karakter (14 MiB), dan layer event 2D (14 MiB); `LayoutCache` menyimpan hasil shape/wrap/reorder per state geometri event (font/metrics/scale/spacing/wrap/kerning; warna, alpha, opacity, dan progres karaoke tidak masuk key sehingga animasi `\fad`, `\t(\c)`, dan `\kf`/`\ko` memakai ulang geometri lalu menyegarkan metadata karaoke per glyph); `GlyphBitmapCache` **khusus glyph 2D tanpa `frx`/`fry`/`frz`/`fax`/`fay`, `be`/`blur`, `border_style != 1`, underline/strike, drawing, atau line box**, key: `font_generation, font_id, glyph_id, size_26_6, scale_x_q, scale_y_q, faux_flags, bord_x_q, bord_y_q, subpx_x_q, subpx_y_q, is_outline`; `*_q` = `i32` dikuantisasi 1/64, `subpx_*_q` = `u8` dikuantisasi 1/256, translasi integer diterapkan saat compositing).

#### 8. `crates/subrs-capi/{Cargo.toml, build.rs, src/lib.rs, src/types.rs, src/exports.rs}` (Create)

*   **Type / Scope**: `crate-type = ["cdylib", "rlib"]` (`libsubrs_capi.so` → `libass.so.9`), satu-satunya crate dengan `unsafe`.
*   **Proposed Changes**:
    *   `build.rs`: pada `CARGO_CFG_TARGET_OS == "linux"`, cetak `println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libass.so.9");`.
    *   `types.rs` (`#[allow(non_camel_case_types)]`): struct `#[repr(C)]` ber-field publik (non-opaque) `ASS_Track`, `ASS_Style`, `ASS_Event`, `ASS_Image` (`bitmap: *mut c_uchar` 1 byte/px, `color: u32` `0xRRGGBBAA` inverted alpha, konstanta `IMAGE_TYPE_CHARACTER = 0`, `IMAGE_TYPE_OUTLINE = 1`, `IMAGE_TYPE_SHADOW = 2`), enum `ASS_DefaultFontProvider`, `ASS_Hinting`, `ASS_ShapingLevel`, plus opaque handle `ASS_Library` dan `ASS_Renderer`. Pointer `ASS_Track.parser_priv` menunjuk ke `Box<TrackPriv>`; string/array C memakai `libc::malloc`/`calloc`/`realloc`/`free`.
    *   `exports.rs` (`#[unsafe(no_mangle)] pub unsafe extern "C" fn ...`):
        *   *Library:* `ass_library_version` (`0x1704000`), `ass_library_init` (fallback `null_mut()`), `ass_library_done` (`()`), `ass_set_fonts_dir` (`()`), `ass_set_extract_fonts` (no-op `()`), `ass_set_style_overrides` (no-op `()`), `ass_set_message_cb` (no-op `()`, menghindari `va_list` tidak stabil), `ass_add_font` (`()`), `ass_clear_fonts` (`()`), `ass_get_available_font_providers` (mengembalikan `ASS_FONTPROVIDER_NONE` saja bila diperlukan).
        *   *Renderer:* `ass_renderer_init` (`null_mut()`), `ass_renderer_done` (`()`), `ass_set_frame_size`, `ass_set_storage_size`, `ass_set_shaper` (no-op), `ass_set_margins`, `ass_set_use_margins`, `ass_set_aspect_ratio`, `ass_set_pixel_aspect`, `ass_set_font_scale`, `ass_set_hinting` (no-op), `ass_set_line_spacing`, `ass_set_line_position`, `ass_set_cache_limits`, `ass_set_fonts`, `ass_fonts_update` (return `1`/`0`), `ass_render_frame` (return `*mut ASS_Image` head linked-list dari internal `Vec<ASS_Image>` yang menunjuk langsung ke `RenderedImage.alpha`, `null_mut()` bila kosong/panic, tulis `*detect_change` hanya bila non-null).
        *   *Track & Streaming:* `ass_new_track` (`null_mut()`), `ass_free_track` (`()`), `ass_alloc_style` (`-1`), `ass_alloc_event` (`-1`), `ass_free_style` (`()`), `ass_free_event` (`()`), `ass_process_codec_private` (`()`), `ass_process_data` (`()`), `ass_process_chunk` (memotong via `std::slice::from_raw_parts` memakai `size`, bukan `CStr`), `ass_flush_events` (`()`), `ass_set_check_readorder` (`()`), `ass_read_memory` (`null_mut()`), `ass_read_file` (`null_mut()`, menolak file `> 256 MiB`).
        *   *Tambahan hasil audit `docs/abi_symbols_lock.txt` Fase 0:* simbol seperti `ass_set_selective_style_override`, `ass_set_selective_style_override_enabled`, `ass_track_set_feature`, `ass_process_force_style`, `ass_step_sub`, dan `ass_read_styles` hanya ditambahkan sebagai implementasi/no-op aman bila muncul di `nm -D -u` binary target.

#### 9. `crates/subrs-diff-test/{Cargo.toml, build.rs, src/main.rs, src/ref_libass.rs, src/metrics.rs, src/bench.rs}`, `crates/subrs-diff-test/tests/{abi_layout.rs, dlopen_probe.c}`, `fixtures/manifest.toml`, 100 fixture `.ass` (fixture 01–24 awal + 25–100 hasil generator), dan font terbuka (Create)

*   **Type / Scope**: Crate dev-only (satu-satunya tempat `libass-dev`, `bindgen`, dan `dlopen_probe.c` hidup).
*   **Proposed Changes**:
    *   `build.rs`: mencari `libass` via `pkg_config::probe_library("libass")`.
    *   `ref_libass.rs`: `unsafe extern "C"` minimal mencakup `ass_library_init`, `ass_set_fonts_dir`, `ass_set_extract_fonts`, `ass_renderer_init`, `ass_set_frame_size`, `ass_set_storage_size`, `ass_set_fonts(r, null(), sans_ptr, ASS_FONTPROVIDER_NONE, null(), 1)`, `ass_new_track`/`ass_read_file`, `ass_render_frame`, plus teardown (`ass_free_track`, `ass_renderer_done`, `ass_library_done`).
    *   `metrics.rs`: alpha-over premultiplied di atas latar `#808080`, **`SSIM_RGB` (hanya kanal R, G, B — bukan A!)** window seragam 8×8 (`C1 = (0.01*255)^2`, `C2 = (0.03*255)^2`) pada *padded union bounding box* (`+8 px`, `alpha > 0`; bila kosong keduanya = `1.0`, bila hanya satu kosong = `0.0`), `bbox_delta_px` = selisih koordinat tepi maksimum `max(|dx1|, |dy1|, |dx2|, |dy2|)` pada `alpha > 8`, `report.json` (`{ fixture, category, t_ms, ssim_rgb, bbox_delta_px, passed }`), dan PNG `ref | rust | diff` (`|ref - rust| * 4`) khusus fixture gagal.
    *   `bench.rs`: CLI flag `--bench` (default `--fixtures fixtures/`), opsi `--no-cache`, `--category dialogue|typesetting|static` (grup `dialogue` mencakup 1080p/4K statis dan dinamis); warmup 20 iterasi, ukur median & p95 dari 100 iterasi single-thread release, dan anggap gagal bila salah satunya melewati target.
    *   `tests/abi_layout.rs`: membandingkan `size_of` & `offset_of!` tipe `subrs_capi::types` terhadap output `bindgen-cli` atas `/usr/include/ass/ass_types.h`.
    *   `tests/dlopen_probe.c`: dikompilasi `gcc -ldl`, memanggil `dlopen("./target/release/libass.so.9", RTLD_NOW)`, `ass_library_init` → `ass_renderer_init` → `ass_render_frame`, lalu memeriksa `/proc/self/maps` bersih dari `freetype|harfbuzz|fribidi|fontconfig`.
    *   `fixtures/manifest.toml` (`[[fixture]] { name, file, category, width, height, timestamps_ms }`):
        *   *`dialogue` (11 fixture / 13 baris):* `01_dialogue_latin.ass`, `02_pos_an1_9.ass`, `03_bord_shad_box3.ass`, `04_wrap_styles_0_3.ass`, `05_trailing_space_vs_h.ass`, `06_cjk_latin_fallback.ass`, `07_bidi_arabic_ot.ass`, `08_embedded_fonts_uu.ass`, `19_dialogue_dynamic.ass` (`\fad` + `\t(\c)` + `\kf`, 3 timestamp), `20_v4_styles_legacy.ass` (legacy `[V4 Styles]`, `AlphaLevel`, alignment quirk), `22_v11_legacy_a_alignment.ass` (`\a` legacy quirk).
        *   *`typesetting` (11 fixture / 12 baris):* `09_drawing_p1_spline.ass`, `10_transform_3d_org.ass`, `11_anim_t_move_fad.ass`, `12_blur_be_large_sigma.ass`, `13_clip_rect_vector.ass`, `14_karaoke_k_kf_rtl.ass`, `15_collisions_normal.ass`, `16_heavy_typeset_combo.ass`, `17_v11_p2_ko_kt.ass` (`\p2`/`\p3`/`\p4` + `\ko`/`\kt`, 2 timestamp), `18_v11_collisions_reverse.ass`, `21_v11_semi_border_alpha.ass` (Q2 semi-transparent `\3a`).
        *   Font terbuka (`fixtures/fonts/`): `NotoSans-Regular.ttf`, `NotoSans-Bold.ttf`, `NotoSans-Italic.ttf`, `NotoSansCJKjp-Regular.otf`, `NotoSansArabic-Regular.ttf`, `LiberationSans-Regular.ttf`, beserta `OFL.txt`/`LICENSE`.
        *   Skrip pembuat media smoke test `fixtures/sample.mkv` (trek ASS + attachment font) & `fixtures/sample.mp4` (3s `1920×1080` testsrc via `ffmpeg -f lavfi`).

#### 10. `crates/subrs-core/fuzz/Cargo.toml`, `fuzz_targets/{fuzz_parse,fuzz_render,fuzz_capi}.rs` (Create)

*   **Type / Scope**: Workspace fuzz terpisah (`[workspace]`, `[package.metadata] cargo-fuzz = true`, dependensi `libfuzzer-sys`, `subrs-core`, `subrs-capi`).
*   **Proposed Changes**: `fuzz_parse` memakai byte pertama sebagai selector cabang (`parse_script`, `parse_codec_private`, `parse_chunk` dengan `ReadOrder` acak, `parse_text_runs`, `decode_ass_font`). `fuzz_render` menjalankan layout/raster berbatas dengan font fixture dan konfigurasi frame/storage/PAR/PAR ratio/cache/margin acak. `fuzz_capi` menjalankan siklus hidup library/renderer, setters, `ass_read_memory`/`ass_process_chunk`, mutasi field publik track/style/event, rendering, dan jalur null/edge.

### Verification Plan

*   **Compilation, ABI & Supply-Chain:**
    *   `cargo build --workspace --exclude subrs-diff-test --release`
    *   `bash scripts/stage_libass.sh`
    *   `readelf -d target/release/libass.so.9 | grep -q 'SONAME.*libass\.so\.9'`
    *   `! readelf -d target/release/libass.so.9 | grep -qiE 'freetype|harfbuzz|fribidi|fontconfig'`
    *   `! nm target/release/libass.so.9 | grep -qE ' (FT_|hb_|Fc|fribidi_)'`
    *   `test -z "$(cargo tree --workspace --exclude subrs-diff-test -d | grep '^read-fonts ' || true)"`
    *   `cargo audit && cargo deny check`
*   **Unit, ABI Layout, Probe & Fuzz Tests:**
    *   `cargo test --workspace --exclude subrs-diff-test` — mencakup: konflik tag (*first-wins* vs *last-wins*, `\r`, `\clip` di dalam/luar `\t`), `\N`/`\n`/`\h`, UUencode bounds (`64 MiB`/`256 MiB`, byte invalid), `ReadOrder` negatif/`>= 1_000_000_000`/FIFO ring `65_536`, cap `100_000` event & `1 MiB` baris, `\t` nesting `<= 4`, `scale_x = scale_y / par`, `ScaledBorderAndShadow` yes/no + `\be` non-scaling, `WrapStyle 0..3` + CJK + trailing `0x20` vs `\h`, UAX #9 → shaping → wrap → reorder, `\fad`/`\fade` `(255 - alpha)`, `Collisions: Normal` termasuk `\an4..6`, `\p1` B-spline + cull `> 16_384`, 3D near-plane clipping + faux italic Y-up flip, blur Gaussian vs 3-pass box + expand-before-blur, border `max` + `saturating_sub`, `BorderStyle = 3`, karaoke `\kf` RTL, `font_generation` invalidation, `NULL` `detect_change`, `ass_process_chunk` non-NUL-terminated, `catch_unwind` fallback, `[V4 Styles]` + `AlphaLevel`/alignment quirk, `\p2..\p4`, `\ko`/`\kt`, `YCbCr Matrix` enum/ABI round-trip, path font Linux/macOS/Windows + scanner case-insensitive.
    *   `cargo test -p subrs-diff-test --test abi_layout`
    *   `gcc crates/subrs-diff-test/tests/dlopen_probe.c -ldl -o target/dlopen_probe && ./target/dlopen_probe`
    *   `cargo +nightly fuzz run --fuzz-dir crates/subrs-core/fuzz fuzz_parse -- -max_total_time=300 -rss_limit_mb=512` (Fase 1 & Fase 3; 0 crash/OOM diamati dalam 300 detik).
    *   `cargo +nightly fuzz run --fuzz-dir crates/subrs-core/fuzz fuzz_render -- -max_total_time=180 -rss_limit_mb=512` dan `... fuzz_capi -- -max_total_time=180 -rss_limit_mb=512` (pasca-rilis #8; 5.095 dan 3.761 eksekusi, 0 crash/OOM).
*   **Parity, Benchmark & E2E Smoke Tests:**
    *   `cargo run -p subrs-diff-test --release -- --fixtures fixtures/ --out target/diff/` (exit 0; seluruh `dialogue` `bbox_delta_px <= 2` & `SSIM_RGB >= 0.96`; seluruh `typesetting` `SSIM_RGB >= 0.95`).
    *   `cargo run -p subrs-diff-test --release -- --bench` (memenuhi G6 termasuk median+p95: dialog statis & dinamis `<= 2 ms/frame`, heavy typesetting `<= 10 ms/frame`, static `< 0.1 ms/frame`; target 4K `<= 4 ms` / `<= 40 ms`).
    *   `LD_PRELOAD=./target/release/libass.so.9 LD_DEBUG=libs mpv --vo=image --vo-image-outdir=target/mpv_frames --ao=null --frames=30 fixtures/sample.mkv 2>&1 | grep -q 'libass\.so\.9'` (exit 0 dan frame output berisi subtitle).
    *   `LD_PRELOAD=./target/release/libass.so.9 LD_DEBUG=libs ffmpeg -y -i fixtures/sample.mp4 -vf ass=fixtures/01_dialogue_latin.ass target/out.mp4 2>&1 | grep -q 'libass\.so\.9'` (exit 0).

--------------------------------------------------------------------------------

<!-- Provenance: Indicates initial structural drafting via EGM. -->

*Drafted with EGM*

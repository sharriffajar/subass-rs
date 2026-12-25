//! `libass.so.9` C ABI compatibility layer for `subrs-core`.
//!
//! All `unsafe` FFI code is isolated in this crate. Every exported `extern "C"`
//! entry point wraps execution in `std::panic::catch_unwind`.

pub mod exports;
pub mod types;

//! Example `VillageSQL` extension: BINARY arguments and results.
//!
//! A STRING argument arrives as utf8mb4 text, converted from whatever character
//! set the caller used. A BINARY argument arrives as the caller's bytes, never
//! converted, and a BINARY result is labelled `binary`, so it can be stored in a
//! `VARBINARY` or `BLOB` column even when it isn't valid text.
//!
//! `str_hex` and `bin_hex` return, in hex, the bytes the function received, so
//! the test can show the difference. `bin_echo` returns its argument unchanged.
//! These mirror the server's own BINARY test extension (`vdf_string_binary.cc`).
//!
//! BINARY needs VEF protocol 5 (`VillageSQL` 0.0.8 or later).

use std::fmt::Write;

use villagesql::{InValue, Type, VdfReturn};

/// Longest result `bin_echo` declares, in bytes.
const MAX_ECHO: usize = 64;

/// The bytes as uppercase hex, the form SQL's `HEX()` prints.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02X}");
        out
    })
}

/// SQL: `str_hex(s STRING) -> STRING`: the utf8mb4 bytes of `s`, in hex.
fn str_hex_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::String(s)) => VdfReturn::string(hex(s.as_bytes())),
        _ => VdfReturn::null(),
    }
}

/// SQL: `bin_hex(b BINARY) -> STRING`: the bytes of `b`, unconverted, in hex.
fn bin_hex_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::Binary(b)) => VdfReturn::string(hex(b)),
        _ => VdfReturn::null(),
    }
}

/// SQL: `bin_echo(b BINARY) -> BINARY`: `b`, unchanged. An argument over
/// `MAX_ECHO` bytes returns NULL with a warning, so the result always fits the
/// declared `max_result_length`.
fn bin_echo_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::Binary(b)) if b.len() > MAX_ECHO => {
            VdfReturn::warning(format!("argument must be at most {MAX_ECHO} bytes"))
        }
        Some(InValue::Binary(b)) => VdfReturn::binary(b.to_vec()),
        _ => VdfReturn::null(),
    }
}

villagesql::extension! {
    funcs: [
        villagesql::func!(str_hex_impl, "str_hex", [Type::String] -> Type::String,
            deterministic: true),
        villagesql::func!(bin_hex_impl, "bin_hex", [Type::Binary] -> Type::String,
            deterministic: true),
        villagesql::func!(bin_echo_impl, "bin_echo", [Type::Binary] -> Type::Binary,
            deterministic: true,
            max_result_length: MAX_ECHO),
    ]
}

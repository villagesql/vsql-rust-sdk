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
//! The `ipv4` type has a binary form as well as a text form. A hex literal such
//! as `x'C0A80001'` goes to its `from_binary`, and any other value, `_binary`
//! strings included, is text and goes to its `from_string`. `ipv4::to_binary`
//! gives a value back in its binary form. On `VillageSQL` 0.0.8 `_binary` strings
//! go to `from_binary` too.
//!
//! BINARY needs VEF protocol 5 (`VillageSQL` 0.0.8 or later).

use std::cmp::Ordering;
use std::fmt::Write;
use std::net::Ipv4Addr;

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

/// `ipv4` from its text form, such as `192.168.0.1`.
fn ipv4_encode(s: &str) -> Result<Vec<u8>, String> {
    let addr: Ipv4Addr = s.parse().map_err(|e| format!("ipv4: {e}"))?;
    Ok(addr.octets().to_vec())
}

/// `ipv4` from its binary form: 4 bytes, most significant first, as in
/// `x'C0A80001'`. The binary form is also how the type is stored.
fn ipv4_from_binary(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.len() != 4 {
        return Err(format!("ipv4: expected 4 bytes, got {}", b.len()));
    }
    Ok(b.to_vec())
}

/// `ipv4` to its binary form, the inverse of `ipv4_from_binary`.
fn ipv4_to_binary(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.len() != 4 {
        return Err(format!("ipv4: expected 4 bytes, got {}", b.len()));
    }
    Ok(b.to_vec())
}

/// `ipv4` to its text form.
fn ipv4_decode(b: &[u8]) -> Result<String, String> {
    let octets: [u8; 4] = b
        .try_into()
        .map_err(|_| format!("ipv4: expected 4 bytes, got {}", b.len()))?;
    Ok(Ipv4Addr::from(octets).to_string())
}

/// Stored most significant byte first, so byte order is address order.
#[must_use]
fn ipv4_compare(a: &[u8], b: &[u8]) -> Ordering {
    a.cmp(b)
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
    ],
    types: [
        villagesql::custom_type!(
            type_name: "ipv4",
            persisted_length: 4,
            max_decode_buffer_length: 15,
            encode: ipv4_encode,
            decode: ipv4_decode,
            compare: ipv4_compare,
            from_binary: ipv4_from_binary,
            to_binary: ipv4_to_binary,
            default: "0.0.0.0",
        ),
    ]
}

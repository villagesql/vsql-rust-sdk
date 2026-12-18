//! SDK test: a type with `binary_primary: true`, which needs the dev protocol.
//!
//! A separate crate because the key needs the `dev-abi` feature, which registers
//! the whole extension at the dev protocol, and only a development server accepts
//! that. It is not a default workspace member, so a plain `cargo build` or
//! `cargo test` does not turn the feature on for the other crates.
//!
//! `le_u32` is a `u32`. It is stored big-endian, but its binary form is
//! little-endian, so a test can tell the two apart.

use std::cmp::Ordering;

/// The 4 bytes of a value, or an error naming the length given.
fn four_bytes(b: &[u8]) -> Result<[u8; 4], String> {
    b.try_into()
        .map_err(|_| format!("le_u32: expected 4 bytes, got {}", b.len()))
}

fn le_u32_encode(s: &str) -> Result<Vec<u8>, String> {
    let n: u32 = s.parse().map_err(|e| format!("le_u32: {e}"))?;
    Ok(n.to_be_bytes().to_vec())
}

fn le_u32_decode(b: &[u8]) -> Result<String, String> {
    Ok(u32::from_be_bytes(four_bytes(b)?).to_string())
}

fn le_u32_from_binary(b: &[u8]) -> Result<Vec<u8>, String> {
    let n = u32::from_le_bytes(four_bytes(b)?);
    Ok(n.to_be_bytes().to_vec())
}

fn le_u32_to_binary(b: &[u8]) -> Result<Vec<u8>, String> {
    let n = u32::from_be_bytes(four_bytes(b)?);
    Ok(n.to_le_bytes().to_vec())
}

/// Stored most significant byte first, so byte order is numeric order.
fn le_u32_compare(a: &[u8], b: &[u8]) -> Ordering {
    a.cmp(b)
}

villagesql::extension! {
    funcs: [],
    types: [
        villagesql::custom_type!(
            type_name: "le_u32",
            persisted_length: 4,
            max_decode_buffer_length: 10,
            encode: le_u32_encode,
            decode: le_u32_decode,
            compare: le_u32_compare,
            from_binary: le_u32_from_binary,
            to_binary: le_u32_to_binary,
            binary_primary: true,
            default: "0",
        ),
    ]
}

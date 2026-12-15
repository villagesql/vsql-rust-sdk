//! Example `VillageSQL` extension exercising the `vsql::preview::keyring` capability.
//!
//! Exposes two SQL functions backed by the Rust keyring accessors:
//! * `keyring_store(data_id, auth_id, value)` — write a secret via `KEYRING.write`
//! * `keyring_read(data_id, auth_id)` — read it back via `KEYRING.read_to_vec`
//!
//! Requires a `MySQL` keyring component (e.g. `component_keyring_file`) on the server.
//!
//! ```sql
//! SELECT vsql_keyring.keyring_store('my_key', NULL, 'my_secret');  -- 0 (OK)
//! SELECT vsql_keyring.keyring_read('my_key', NULL);                -- my_secret
//! ```

use std::ffi::CString;

use villagesql::preview::keyring::KeyringCapability;
use villagesql::{InValue, VdfReturn};

/// The keyring capability instance, declared `static` for the extension's life.
static KEYRING: KeyringCapability = KeyringCapability::new();

/// Starting size of `keyring_read`'s SQL result buffer. A longer secret still
/// comes back whole: the server grows the buffer and calls `keyring_read` again.
/// Larger than `read_to_vec`'s 4096-byte first read, so the MTR test can return
/// a secret that needed a resize and retry.
const RESULT_BUFFER_LEN: usize = 8192;

/// A STRING argument as an owned C string. `None` for SQL NULL, a missing arg,
/// a non-string, or a string with an interior NUL (which can't be a C string).
fn arg_cstr(arg: Option<&InValue>) -> Option<CString> {
    match arg {
        Some(&InValue::String(s)) => CString::new(s).ok(),
        _ => None,
    }
}

/// SQL: `vsql_keyring.keyring_store(data_id, auth_id, value)` -> INT
///
/// Writes `value` to the keyring under `data_id`. Returns 0 on success, or NULL
/// if `data_id`/`value` is missing or the write fails (capability unavailable,
/// no keyring component, or another error).
fn keyring_store_impl(args: &[InValue]) -> VdfReturn {
    let Some(data_id) = arg_cstr(args.first()) else {
        return VdfReturn::null();
    };
    let auth_id = arg_cstr(args.get(1));
    let Some(&InValue::String(value)) = args.get(2) else {
        return VdfReturn::null();
    };

    match KEYRING.write(&data_id, auth_id.as_deref(), value.as_bytes()) {
        Ok(()) => VdfReturn::int(0),
        Err(_) => VdfReturn::null(),
    }
}

/// SQL: `vsql_keyring.keyring_read(data_id, auth_id)` -> STRING
///
/// Reads the secret stored under `data_id`. Returns the value on success, or NULL
/// if `data_id` is missing/NULL, the key doesn't exist, the capability is
/// unavailable, or the secret isn't valid UTF-8 text.
fn keyring_read_impl(args: &[InValue]) -> VdfReturn {
    let Some(data_id) = arg_cstr(args.first()) else {
        return VdfReturn::null();
    };
    let auth_id = arg_cstr(args.get(1));

    match KEYRING.read_to_vec(&data_id, auth_id.as_deref()) {
        Ok(Some(secret)) => match String::from_utf8(secret) {
            Ok(s) => VdfReturn::String(s),
            Err(_) => VdfReturn::null(),
        },
        Ok(None) | Err(_) => VdfReturn::null(),
    }
}

villagesql::extension! {
    funcs: [
        villagesql::func!(
            keyring_store_impl, "keyring_store",
            [villagesql::Type::String, villagesql::Type::String, villagesql::Type::String]
                -> villagesql::Type::Int
        ),
        villagesql::func!(
            keyring_read_impl, "keyring_read",
            [villagesql::Type::String, villagesql::Type::String] -> villagesql::Type::String,
            buffer_size: RESULT_BUFFER_LEN
        ),
    ],
    requires: [
        &KEYRING,
    ]
}

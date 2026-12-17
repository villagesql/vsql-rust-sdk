#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(clippy::all, clippy::pedantic)]

include!("bindings/types.rs");
include!("bindings/preview/ping.rs");
include!("bindings/preview/sys_var.rs");
include!("bindings/preview/status_var.rs");
include!("bindings/preview/keyring.rs");
include!("bindings/preview/thread_worker.rs");
include!("bindings/preview/sql_query.rs");

/// The `VillageSQL` **server** release whose ABI headers are vendored in this
/// repository's `include/` directory.
///
/// This is not this crate's own version, and the two move independently. The server
/// reads it during `vef_register()` and publishes it as the `sdk_version` key of
/// `INFORMATION_SCHEMA.EXTENSION_REGISTRATION.REGISTRATION_JSON`, so it answers
/// "which server SDK was this extension built against?" and nothing else.
///
/// Bump it whenever you re-vendor the headers under `include/`. CI diffs those headers
/// against a real server build, so a header change that needs this bump shows up as a
/// failing job. A server release that changes no header does not, so check this value
/// when the SDK starts tracking a new release.
pub const SDK_VERSION: vef_version_t = vef_version_t {
    major: 0,
    minor: 0,
    patch: 8,
    extra: core::ptr::null(),
};

/// The protocol these bindings were generated from: `VEF_PROTOCOL_CURRENT` in
/// `include/villagesql/abi/types.h`. It is the server's dev protocol. bindgen drops that
/// `#define` because it expands to an enumerator, so it is restated here, and a test
/// checks it against the header. Update it whenever you re-vendor the headers.
pub const VEF_PROTOCOL_CURRENT: vef_protocol_t = vef_protocol_t_VEF_PROTOCOL_6;

#[cfg(test)]
mod tests {
    use super::*;

    /// `VEF_PROTOCOL_CURRENT` restates the header's `#define`; keep them equal. The header
    /// is only present in a source checkout, not in a published crate.
    #[test]
    fn current_protocol_matches_header() {
        let header = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../include/villagesql/abi/types.h");
        let Ok(text) = std::fs::read_to_string(&header) else {
            return;
        };
        let define = text
            .lines()
            .find(|line| line.starts_with("#define VEF_PROTOCOL_CURRENT"))
            .expect("types.h defines VEF_PROTOCOL_CURRENT");
        let value: u32 = define
            .rsplit('_')
            .next()
            .expect("enumerator name ends in a number")
            .trim()
            .parse()
            .expect("enumerator suffix is a number");
        assert_eq!(value, VEF_PROTOCOL_CURRENT);
    }
}

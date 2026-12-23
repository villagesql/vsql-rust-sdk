//! Safe Rust SDK for writing `VillageSQL` extension functions (VDFs) and custom types.
//!
//! A `VillageSQL` extension is a shared library the server loads at run time. It can add
//! SQL functions, and it can add whole SQL types with their own storage format and
//! ordering. This crate wraps the C extension ABI so that you write ordinary Rust —
//! `&str`, `i64`, `Vec<u8>` — and never touch a raw pointer.
//!
//! # Quick start
//!
//! 1. Create a library crate and add the dependency:
//!
//!    ```bash
//!    cargo new --lib my_extension
//!    cd my_extension
//!    cargo add villagesql
//!    ```
//!
//! 2. Tell Cargo to build a shared library, which is the form the server can load:
//!
//!    ```toml
//!    [lib]
//!    crate-type = ["cdylib"]
//!    ```
//!
//! 3. Write a function, then declare it with the [`extension!`] macro.
//! 4. Package and install it with the `cargo-vsql` companion CLI:
//!    `cargo vsql install`.
//!
//! To skip steps 1 and 2, generate a ready-made crate from the template instead:
//!
//! ```bash
//! cargo generate --git https://github.com/villagesql/vsql-extension-template-rust
//! ```
//!
//! # The three function shapes
//!
//! Which signature you write depends on what the function needs to remember.
//!
//! | Shape | Signature | Declared with |
//! |---|---|---|
//! | Plain — each row stands alone | `fn(&[InValue]) -> VdfReturn` | [`func!`] |
//! | Carries state across the rows of one statement | `fn(&mut T, &[InValue]) -> VdfReturn` | [`func!`] with `state:` and `prerun:` |
//! | Aggregate — one value per group | `fn(&State) -> VdfReturn` | [`agg_func!`] |
//!
//! In every shape, check for [`InValue::Null`] before reading an argument, and return
//! [`VdfReturn::warning`] for bad input (the row becomes NULL and the query continues)
//! or [`VdfReturn::error`] to abort the whole statement.
//!
//! # What this SDK covers
//!
//! Every row below has a complete, compiling example crate in the repository's
//! `examples/` directory.
//!
//! | Feature | Start with | Example |
//! |---|---|---|
//! | A plain SQL function | [`func!`] | `vsql_rot13` |
//! | Per-statement state, via prerun and postrun | [`func!`], [`PrerunResult`] | `vsql_call_index` |
//! | An aggregate function | [`agg_func!`] | `vsql_agg_sum` |
//! | A function taking any number of arguments | [`varargs_func!`] | `vsql_varargs` |
//! | A custom SQL type, fixed size | [`custom_type!`] | `vsql_rational` |
//! | A custom SQL type sized by its parameters | [`parameterized_type!`] | see `tests/sdk_coverage` |
//! | A result type worked out from the arguments | [`func!`] with `bind_and_check_types:` | see `tests/sdk_coverage` |
//!
//! # Preview capabilities
//!
//! [`preview`] holds wrappers over server internals — server variables, status
//! variables, background threads, the keyring, and running SQL from inside an
//! extension. Each one is opt-in: name it in the `requires:` list of [`extension!`],
//! and the server hands back a function table at registration time.
//!
//! These are gated on both sides. The server refuses to install any extension that
//! declares a capability unless it was started with
//! `vsql_allow_preview_extensions=ON`. A wrapper that calls into the server reports a
//! missing or too-old capability: the keyring returns
//! [`KeyringError::CapabilityUnavailable`](preview::keyring::KeyringError::CapabilityUnavailable),
//! and the rest return `None`. Status variables and background threads register once
//! and make no such call. The interfaces may change between releases, which is what
//! "preview" means here.
//!
//! See the [`preview`] module for the list, and `examples/vsql_ping` for the smallest
//! working case.
//!
//! # Dev features
//!
//! An extension registers at VEF protocol 5 or lower. A feature that only the server's
//! dev protocol has, such as `binary_primary:` on [`custom_type!`], needs the crate's
//! `dev-abi` feature:
//!
//! ```toml
//! villagesql = { version = "…", features = ["dev-abi"] }
//! ```
//!
//! With it, the extension registers at the dev protocol of the headers this crate
//! vendors. The server then needs `vsql_allow_preview_extensions=ON`, and its ABI must
//! match those headers, which in practice means a nightly or development build from
//! the same period. A protocol roll retires the dev protocol, so the extension must be
//! rebuilt with a newer crate after each server release. Without the feature, using a
//! dev feature is a compile error.

pub use paste;
pub use villagesql_sys as sys;
pub mod preview;

use core::ffi::c_void;
use std::collections::HashMap;
use std::ffi::c_char;
use std::marker::PhantomData;
use std::panic::AssertUnwindSafe;
use std::sync::{OnceLock, PoisonError, RwLock};
use villagesql_sys::{
    vef_func_desc_t, vef_postrun_args_t, vef_postrun_result_t, vef_prerun_args_t,
    vef_prerun_result_t, vef_protocol_t, vef_protocol_t_VEF_PROTOCOL_3,
    vef_protocol_t_VEF_PROTOCOL_5, vef_registration_t, vef_required_capability_t,
    vef_return_value_type_t_VEF_RESULT_ERROR, vef_return_value_type_t_VEF_RESULT_NULL,
    vef_return_value_type_t_VEF_RESULT_VALUE, vef_return_value_type_t_VEF_RESULT_WARNING,
    vef_signature_t, vef_type_desc_t, vef_type_id_VEF_TYPE_BINARY, vef_type_id_VEF_TYPE_CUSTOM,
    vef_type_id_VEF_TYPE_INT, vef_type_id_VEF_TYPE_REAL, vef_type_id_VEF_TYPE_STRING,
    vef_type_params_t, vef_type_t, vef_vdf_args_t, vef_vdf_result_t, VEF_MAX_ERROR_LEN,
};

use crate::preview::RequiredCapability;

// ── Public types ──────────────────────────────────────────────────────────────

/// SQL type identifier for a VDF parameter or return type.
///
/// Use the [`custom!`] macro to construct the `Custom` variant rather than
/// building it directly, as it must hold a null-terminated static C string.
#[derive(Copy, Clone, Debug)]
pub enum Type {
    /// SQL string, delivered as [`InValue::String`].
    String,
    /// SQL floating-point number, delivered as [`InValue::Real`].
    Real,
    /// SQL integer, delivered as [`InValue::Int`].
    Int,
    /// SQL binary: raw bytes, never converted from a character set. Delivered as
    /// [`InValue::Binary`]. Needs VEF protocol 5 or greater.
    Binary,
    /// A custom type registered by this extension. The pointer must be a
    /// null-terminated UTF-8 string with `'static` lifetime. Use [`custom!`].
    Custom(*const c_char),
}

// SAFETY: all variants hold only static data or fn pointers.
unsafe impl Send for Type {}
unsafe impl Sync for Type {}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Type::String, Type::String)
            | (Type::Real, Type::Real)
            | (Type::Int, Type::Int)
            | (Type::Binary, Type::Binary) => true,
            (Type::Custom(a), Type::Custom(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for Type {}

impl Type {
    fn to_raw(self) -> vef_type_t {
        match self {
            Type::String => vef_type_t {
                id: vef_type_id_VEF_TYPE_STRING,
                custom_type: std::ptr::null(),
            },
            Type::Real => vef_type_t {
                id: vef_type_id_VEF_TYPE_REAL,
                custom_type: std::ptr::null(),
            },
            Type::Int => vef_type_t {
                id: vef_type_id_VEF_TYPE_INT,
                custom_type: std::ptr::null(),
            },
            Type::Binary => vef_type_t {
                id: vef_type_id_VEF_TYPE_BINARY,
                custom_type: std::ptr::null(),
            },
            Type::Custom(name) => vef_type_t {
                id: vef_type_id_VEF_TYPE_CUSTOM,
                custom_type: name,
            },
        }
    }
}

/// A single input value delivered to a VDF for one row.
///
/// Always check for [`InValue::Null`] before attempting to read the inner value.
/// For custom types the persisted bytes are exposed as [`InValue::Custom`]. If
/// it's a custom type with parameters, then the persisted bytes and parameters
/// are exposed as [`InValue::CustomWithParams`].
#[derive(Debug)]
pub enum InValue<'a> {
    /// SQL NULL. Check for this before reading any other variant.
    Null,
    /// A string argument, borrowed from the server's buffer for this row.
    String(&'a str),
    /// A floating-point argument.
    Real(f64),
    /// An integer argument.
    Int(i64),
    /// A BINARY argument: the bytes exactly as the caller supplied them, never
    /// converted. Borrowed from the server's buffer for this row.
    Binary(&'a [u8]),
    /// A custom-type argument: just its raw persisted bytes.
    Custom(&'a [u8]),
    /// A custom-type argument: its raw persisted bytes plus the type parameters
    /// the column was declared with.
    CustomWithParams {
        /// The value in its persisted form, exactly as stored.
        bytes: &'a [u8],
        /// The parameters the column was declared with, such as `dimension=768`.
        params: TypeParams<'a>,
    },
}

/// Read only view of a parameterized custom type's parameters.
///
/// Parameters arrive as canonical `key=value` pairs (e.g. `dimension=536`).
/// This is a borrowed, zero-copy view over the server provided arrays: a pair
/// is only decoded when you read it, so there is no per row allocation.
#[derive(Copy, Clone)]
pub struct TypeParams<'a> {
    raw: &'a vef_type_params_t,
}

impl<'a> TypeParams<'a> {
    /// How many parameters there are. Zero for non-parameterized types.
    #[must_use]
    pub fn len(&self) -> usize {
        self.raw.count as usize
    }

    /// True when there are no parameters.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Look up one parameter by name, e.g. `params.get("max_size")`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// Walk through every `(key, value)` pair. The server rejects parameters that
    /// aren't valid UTF-8, so every pair is returned. The SDK checks each one
    /// instead of assuming it, so a server bug can't cause undefined behavior.
    /// A pair that fails the check is skipped.
    pub fn iter(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        let (keys, values) = (self.raw.keys, self.raw.values);
        (0..self.len()).filter_map(move |i| unsafe {
            // SAFETY: for every index below `count`, the server guarantees
            // keys[i]/values[i] point to valid, NUL-terminated strings.
            Some((cstr_to_str(*keys.add(i))?, cstr_to_str(*values.add(i))?))
        })
    }
}

impl std::fmt::Debug for TypeParams<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Parsed, borrowed view of a custom type's canonical parameter string
/// (`key=value,key=value,...`). Built by the SDK from the `resolve_params`
/// argument; borrows the input, so there are no string copies.
#[derive(Debug)]
pub struct Params<'a> {
    pairs: Vec<(&'a str, &'a str)>,
}

impl<'a> Params<'a> {
    /// Parse a canonical params string. An empty string yields no params.
    #[must_use]
    pub fn parse(s: &'a str) -> Self {
        let mut pairs = Vec::new();
        if !s.is_empty() {
            for entry in s.split(',') {
                // Match the C++ SDK: an entry with no '=' becomes a key
                // with an empty value, rather than being dropped.
                match entry.split_once('=') {
                    Some((k, v)) => pairs.push((k, v)),
                    None => pairs.push((entry, "")),
                }
            }
        }
        Self { pairs }
    }

    /// Look up one parameter value by key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    /// Walk every `(key, value)` pair, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.pairs.iter().copied()
    }

    /// Number of parameters.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    /// True when there are no parameters.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

/// Type parameters that may or may not be known yet.
///
/// On the normal (row-time) path a custom value's params are already known.
/// On the inference path (a bare constant with no column to anchor it) they
/// start unknown, and the type's `encode` fn infers them from the value and
/// calls [`MaybeParams::set`]. The framework then publishes them back to the
/// server.
pub struct MaybeParams<P> {
    params: Option<P>,
}

impl<P> MaybeParams<P> {
    /// Construct in the unknown state (params to be inferred).
    #[must_use]
    pub fn empty() -> Self {
        Self { params: None }
    }

    /// Construct in the known state.
    #[must_use]
    pub fn present(params: P) -> Self {
        Self {
            params: Some(params),
        }
    }

    /// True if the params are already known.
    #[must_use]
    pub fn is_known(&self) -> bool {
        self.params.is_some()
    }

    /// The params, if known.
    #[must_use]
    pub fn get(&self) -> Option<&P> {
        self.params.as_ref()
    }

    /// Record the inferred params (transitions unknown to known).
    pub fn set(&mut self, params: P) {
        self.params = Some(params);
    }
}

/// The outcome of a parameterized type's `resolve_params`.
///
/// Carries the resolved storage sizes, and optionally a rewritten parameter
/// set (the mutating form) used to fill in defaults. When present, the server
/// persists the rewritten params in place of the input.
pub struct Resolved {
    persisted_length: i64,
    max_decode_buffer_length: i64,
    rewritten: Option<Vec<(String, String)>>,
}

impl Resolved {
    /// The const form: just the resolved sizes. Params left unchanged.
    #[must_use]
    pub fn new(persisted_length: i64, max_decode_buffer_length: i64) -> Self {
        Self {
            persisted_length,
            max_decode_buffer_length,
            rewritten: None,
        }
    }

    /// The mutating form: resolved sizes plus a rewritten param set that
    /// replaces the input (e.g. to fill defaults).
    #[must_use]
    pub fn rewrite(
        persisted_length: i64,
        max_decode_buffer_length: i64,
        params: Vec<(String, String)>,
    ) -> Self {
        Self {
            persisted_length,
            max_decode_buffer_length,
            rewritten: Some(params),
        }
    }

    /// Serialize to the string form the server expects from `resolve_params`:
    /// - const:    `<persisted_length>,<max_decode_buffer_length>`
    /// - mutating: `<p>,<m>,<byte-len>[,<canonical params>]`
    ///
    /// The byte length makes the training params section self-delimiting.
    #[must_use]
    pub fn to_wire_string(&self) -> String {
        let base = format!(
            "{},{}",
            self.persisted_length, self.max_decode_buffer_length
        );
        let Some(pairs) = &self.rewritten else {
            return base; // returns here with const form
        };

        let canonical =
            canonical_params_string(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));

        let out = if canonical.is_empty() {
            format!("{base},0")
        } else {
            format!("{base},{},{canonical}", canonical.len())
        };
        out
    }
}

/// A parameterized type's params struct: how to build it from the type's
/// parameters, and how to write it back.
///
/// Implement this on the struct you name as `params_type:` in
/// [`parameterized_type!`]. The conversions belong to the struct, so every type
/// that uses it converts the same way.
pub trait TypeParameters: Sized {
    /// Build the struct from parsed params.
    fn parse(params: Params<'_>) -> Self;
    /// Write the struct back as `(key, value)` pairs, the inverse of `parse`.
    fn to_strings(&self) -> Vec<(String, String)>;
}

/// A thread-safe, parse-once cache mapping a canonical params string to its
/// typed form `P`. One concrete cache exists per parameterized type. The
/// `parameterized_type!` macro creates a `static` holding it.
pub struct TypeParamsCache<P: 'static> {
    map: OnceLock<RwLock<HashMap<String, &'static P>>>,
}

impl<P: Send + Sync + 'static> TypeParamsCache<P> {
    /// Create an empty cache. `const` so it can initialize a `static`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            map: OnceLock::new(),
        }
    }

    fn map(&self) -> &RwLock<HashMap<String, &'static P>> {
        self.map.get_or_init(|| RwLock::new(HashMap::new()))
    }

    /// Typed params for `raw`, parsing + caching on first sight.
    pub fn get(&self, raw: TypeParams, parse: fn(Params) -> P) -> &'static P {
        let key = canonical_key(raw);

        // Fast path: shared read lock; most calls hit an existing entry.
        if let Some(&p) = self
            .map()
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return p;
        }

        // Miss: run the author's parse with NO lock held, so a panic in it
        // can't poison the cache. If another thread inserted the same key
        // meanwhile, keep theirs and drop ours (parse is pure, so they match).
        let parsed = parse(Params::parse(&key));
        let mut map = self.map().write().unwrap_or_else(PoisonError::into_inner);
        map.entry(key)
            .or_insert_with(|| Box::leak(Box::new(parsed)))
    }
}

impl<P: Send + Sync + 'static> Default for TypeParamsCache<P> {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the canonical `key=value,key=value` string with keys sorted — the
/// exact wire form the server expects. Single source of truth for the three
/// places that need it (cache key, `resolve_params` output, inferred params).
fn canonical_params_string<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut pairs: Vec<(&str, &str)> = pairs.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out
}

fn canonical_key(raw: TypeParams) -> String {
    canonical_params_string(raw.iter())
}

/// The value a VDF returns for one row.
#[derive(Debug)]
pub enum VdfReturn {
    /// SQL NULL result.
    Null,
    /// A string value.
    String(std::string::String),
    /// A floating-point value.
    Real(f64),
    /// An integer value.
    Int(i64),
    /// A BINARY value: raw bytes, returned with the binary charset.
    ///
    /// Before BINARY existed, this variant returned a custom type. That code
    /// still works (the two result slots share a layout), but new code should
    /// use [`VdfReturn::Custom`] for custom types.
    Binary(Vec<u8>),
    /// A custom-type value, in that type's persisted form.
    Custom(Vec<u8>),
    /// Row-level warning: execution continues, NULL is returned for this row.
    Warning(std::string::String),
    /// Fatal error: statement execution is aborted.
    Error(std::string::String),
}

impl VdfReturn {
    /// Return SQL NULL for this row.
    #[must_use]
    pub fn null() -> Self {
        Self::Null
    }

    /// Return a string. The server first offers a result buffer of `buffer_size:`
    /// bytes from [`func!`]. A longer value isn't truncated: the server grows the
    /// buffer and calls the function again for that row, so the function runs
    /// twice. A value longer than `max_allowed_packet` gives a warning and NULL,
    /// as with built-in string functions.
    ///
    /// A `state:` row function is the exception: a second call would update its
    /// state twice, so a value longer than the buffer is an error. Size the
    /// buffer in prerun with [`PrerunResult::request_buffer_size`].
    pub fn string(s: impl Into<std::string::String>) -> Self {
        Self::String(s.into())
    }

    /// Return a floating-point value.
    #[must_use]
    pub fn real(v: f64) -> Self {
        Self::Real(v)
    }

    /// Return an integer value.
    #[must_use]
    pub fn int(v: i64) -> Self {
        Self::Int(v)
    }

    /// Return raw bytes for a custom type, in that type's persisted form. This is
    /// what an `encode` function produces.
    #[must_use]
    pub fn custom(v: Vec<u8>) -> Self {
        Self::Custom(v)
    }

    /// Return raw bytes as SQL BINARY. A value longer than the result buffer
    /// (`buffer_size:` in [`func!`]) makes the server grow the buffer and call
    /// the function again, as for [`VdfReturn::string`], except in a `state:`
    /// row function, where it is an error. Older code used this
    /// for custom types. That still works, but prefer [`VdfReturn::custom`]
    /// there.
    #[must_use]
    pub fn binary(v: Vec<u8>) -> Self {
        Self::Binary(v)
    }

    /// Reject this row without stopping the query. The row's value becomes NULL, the
    /// message is attached as a warning, and the remaining rows still run.
    ///
    /// This is the right answer for bad input in one row.
    pub fn warning(msg: impl Into<std::string::String>) -> Self {
        Self::Warning(msg.into())
    }

    /// Abort the whole statement with this message. No further rows are processed.
    ///
    /// Reserve it for conditions where continuing would be wrong, such as data that
    /// cannot be decoded. For ordinary bad input prefer [`VdfReturn::warning`].
    pub fn error(msg: impl Into<std::string::String>) -> Self {
        Self::Error(msg.into())
    }
}

// ── Function descriptor ───────────────────────────────────────────────────────

/// Compile-time descriptor for a single VDF. Built by [`func!`]; do not
/// construct this directly.
pub struct FuncDescriptor {
    /// The name SQL calls this function by, NUL-terminated.
    pub sql_name: *const c_char,
    /// The declared parameter types, in order. Empty for a varargs function.
    pub params: &'static [Type],
    /// The declared return type.
    pub returns: Type,
    /// Generated `extern "C"` shim the server calls once per row. It unpacks the
    /// raw arguments, calls the Rust function, and writes the result back.
    pub trampoline: unsafe extern "C" fn(
        *mut villagesql_sys::vef_context_t,
        *mut vef_vdf_args_t,
        *mut vef_vdf_result_t,
    ),
    /// The optional settings: result buffer size, determinism, and any added later.
    pub settings: FuncSettings,
    /// Whether the function takes any number of arguments. The server then checks
    /// neither the count nor the types, leaving that to `prerun`.
    pub varargs: bool,
    /// Called once before the first row, to allocate per-statement state or to
    /// reject the call. `None` when the function needs neither.
    pub prerun: villagesql_sys::vef_prerun_func_t,
    /// Called once after the last row, to drop whatever `prerun` allocated. Set
    /// together with `prerun`.
    pub postrun: villagesql_sys::vef_postrun_func_t,
    /// Aggregates only: resets the accumulator at the start of each group.
    pub clear: villagesql_sys::vef_vdf_clear_func_t,
    /// Aggregates only: folds one row into the accumulator.
    pub accumulate: villagesql_sys::vef_vdf_accumulate_func_t,
}

// SAFETY: every pointer field is either a `'static` NUL-terminated literal produced
// by `concat!` inside the declaring macro, or a function pointer. Nothing here is
// heap-allocated or interior-mutable, so sharing a descriptor across threads is sound.
unsafe impl Send for FuncDescriptor {}
unsafe impl Sync for FuncDescriptor {}

/// The optional settings of a [`func!`], [`agg_func!`], or [`varargs_func!`]
/// declaration. Built by the macro, do not construct this directly.
///
/// Each field is one optional key. A key the author leaves out takes its value
/// from [`FuncSettings::DEFAULT`].
///
/// If you see "struct `FuncSettings` has no field named `postrun`" (or `state`,
/// `prerun`, `clear`, `accumulate`), a state key came after a setting. State
/// keys must come first, right after the signature.
///
// Maintainers: stable rustdoc does not check the error code after
// `compile_fail`, only that the example fails to build. The codes below are
// labels for readers. When editing an example, confirm the correct version
// compiles, so it can't fail for an unrelated reason.
///
/// Each of these is a compile error:
///
/// A misspelled key:
///
/// ```compile_fail,E0560
/// # use villagesql::{InValue, Type, VdfReturn};
/// # fn plain(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// let _ = villagesql::func!(plain, "f", [] -> Type::String, determinstic: true);
/// ```
///
/// The same key twice:
///
/// ```compile_fail,E0062
/// # use villagesql::{InValue, Type, VdfReturn};
/// # fn plain(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// let _ = villagesql::func!(plain, "f", [] -> Type::String,
///     deterministic: true, deterministic: false);
/// ```
///
/// A state key after a setting:
///
/// ```compile_fail,E0560
/// # use villagesql::{InValue, PrerunArgs, PrerunResult, Type, VdfReturn};
/// # fn counted(_state: &mut i64, _args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// # fn setup(_args: PrerunArgs, out: PrerunResult<i64>) { out.set_state(0); }
/// # fn teardown(_state: &mut i64) {}
/// let _ = villagesql::func!(counted, "f", [] -> Type::Int,
///     state: i64, prerun: setup, deterministic: true, postrun: teardown);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct FuncSettings {
    /// Bytes to reserve for a string or binary result. `0` asks for the server
    /// default.
    pub buffer_size: usize,
    /// Whether the same arguments always give the same answer.
    pub deterministic: bool,
    /// Longest result the function can return: in characters for STRING, in
    /// bytes for BINARY. The server sizes a stored result column to this, so a
    /// long result isn't truncated. `0` leaves it undeclared. Setting it needs VEF
    /// protocol 5.
    pub max_result_length: usize,
    /// Generated `extern "C"` shim for the author's type hook, which works out
    /// type parameters the server can't. `None` leaves them to the server.
    /// Setting it needs VEF protocol 5.
    pub bind_and_check_types: villagesql_sys::vef_bind_types_func_t,
}

impl FuncSettings {
    /// The value of every key an author leaves out.
    pub const DEFAULT: Self = Self {
        buffer_size: 0,
        deterministic: false,
        max_result_length: 0,
        bind_and_check_types: None,
    };
}

// ── Type descriptor ───────────────────────────────────────────────────────────

/// Compile-time descriptor for a custom SQL type. Built by [`custom_type!`];
/// do not construct this directly.
pub struct TypeDescriptor {
    /// The name SQL uses for this type, NUL-terminated.
    pub sql_name: *const c_char,
    /// Fixed size in bytes for persisted storage.
    pub persisted_length: i64,
    /// Upper bound on the string representation length (for decode output).
    pub max_decode_buffer_length: i64,
    /// Null-terminated name of the `TYPE::from_string` VDF.
    pub encode_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::to_string` VDF.
    pub decode_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::compare` VDF.
    pub compare_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::hash` VDF, or null if not provided.
    pub hash_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::int_to_params` VDF, or null if not parameterized.
    pub int_to_params_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::resolve_params` VDF, or null if not parameterized.
    pub resolve_params_vdf_name: *const c_char,
    /// Upper bound on persisted bytes across all parameter values. 0 for non-parameterized types.
    pub max_persisted_length: i64,
    /// Whether stored values vary in size, up to `max_persisted_length`.
    /// A variable-length type needs protocol 5.
    pub variable_length: bool,
    /// Optional null-terminated default value string (encoded at install time).
    pub intrinsic_default_str: *const c_char,
    /// Null-terminated name of the `TYPE::intrinsic_default` VDF, or null.
    pub intrinsic_default_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::from_binary` VDF, or null.
    /// A type with one needs protocol 5.
    pub from_binary_vdf_name: *const c_char,
    /// Null-terminated name of the `TYPE::to_binary` VDF, or null.
    /// A type with one needs protocol 5.
    pub to_binary_vdf_name: *const c_char,
    /// Whether the binary form is the type's primary form, instead of text.
    /// Needs `from_binary` and `to_binary`, and the `dev-abi` feature.
    pub binary_primary: bool,
}

// SAFETY: as for `FuncDescriptor` — every pointer is a `'static` NUL-terminated
// literal produced by `concat!` inside the declaring macro.
unsafe impl Send for TypeDescriptor {}
unsafe impl Sync for TypeDescriptor {}

/// A custom type together with its embedded SQL-callable VDFs
/// (`TYPE::from_string`, `TYPE::to_string`, `TYPE::compare`, `TYPE::hash`).
/// Built by [`custom_type!`]; do not construct this directly.
pub struct TypeWithFuncs {
    /// The type itself: its name, sizes, and the names of its VDFs.
    pub descriptor: TypeDescriptor,
    /// The SQL functions generated for the type, one per callback supplied.
    pub embedded_funcs: Vec<FuncDescriptor>,
}

// SAFETY: `descriptor` holds only `'static` literals (see above) and the `Vec` holds
// `FuncDescriptor`s, which are themselves `Send + Sync` for the same reason.
unsafe impl Send for TypeWithFuncs {}
unsafe impl Sync for TypeWithFuncs {}

/// The lowest protocol this SDK registers at: oldest stable protocol it supports.
const MIN_PROTOCOL: vef_protocol_t = vef_protocol_t_VEF_PROTOCOL_3;

/// The protocol this SDK prefers: the newest it was built against.
/// `register()` uses it whenever the server supports it.
const TARGET_PROTOCOL: vef_protocol_t = vef_protocol_t_VEF_PROTOCOL_5;

/// The server's dev protocol in the vendored headers. Only an extension built with the
/// `dev-abi` feature registers at it, and only a server whose ABI matches those headers
/// accepts it. A protocol roll retires it, so such an extension must then be rebuilt with
/// a crate that has re-vendored the headers.
const DEV_PROTOCOL: vef_protocol_t = villagesql_sys::VEF_PROTOCOL_CURRENT;
const _: () = assert!(
    DEV_PROTOCOL.is_multiple_of(2),
    "VEF_PROTOCOL_CURRENT must be a dev protocol"
);

/// True when this crate is built with the `dev-abi` feature. The macros read it because
/// they expand in the extension's crate, where `cfg!(feature = "dev-abi")` would test the
/// extension's features instead of this crate's.
#[doc(hidden)]
pub const DEV_ABI: bool = cfg!(feature = "dev-abi");

impl FuncDescriptor {
    /// The lowest protocol the server must support to run this function.
    fn required_protocol(&self) -> vef_protocol_t {
        if self.settings.max_result_length > 0
            || self.settings.bind_and_check_types.is_some()
            || self.uses_binary()
        {
            vef_protocol_t_VEF_PROTOCOL_5
        } else {
            MIN_PROTOCOL
        }
    }

    /// True if any parameter or the return is BINARY, which exists from protocol 5.
    fn uses_binary(&self) -> bool {
        self.returns == Type::Binary || self.params.contains(&Type::Binary)
    }
}

impl TypeDescriptor {
    /// The lowest protocol the server must support to load this type.
    fn required_protocol(&self) -> vef_protocol_t {
        if self.binary_primary {
            DEV_PROTOCOL
        } else if self.variable_length
            || !self.from_binary_vdf_name.is_null()
            || !self.to_binary_vdf_name.is_null()
        {
            vef_protocol_t_VEF_PROTOCOL_5
        } else {
            MIN_PROTOCOL
        }
    }
}

// Prerun / Postrun

/// The arguments a statement was called with, as seen by a prerun function.
///
/// Prerun runs once, before the first row. It sees the shape of the call (how many
/// arguments there are and what type each one is) and, from protocol 5, the value
/// of each constant argument. Other values arrive only with the rows.
///
/// This is where a varargs function validates its call, since the server checks
/// nothing for one. See [`varargs_func!`].
#[derive(Clone, Copy)]
pub struct PrerunArgs<'a> {
    inner: &'a villagesql_sys::vef_prerun_args_t,
    /// The protocol the function was registered at. `const_args` exists only
    /// from protocol 5. On older servers the struct ends before it.
    protocol: vef_protocol_t,
}

impl<'a> PrerunArgs<'a> {
    pub(crate) unsafe fn from_raw(
        raw: *const villagesql_sys::vef_prerun_args_t,
        protocol: vef_protocol_t,
    ) -> Self {
        Self {
            inner: &*raw,
            protocol,
        }
    }

    /// Number of arguments each row will receive.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.arg_count as usize
    }

    /// True if the function was called with no arguments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The type of argument `i`, or `None` if `i` is out of range.
    #[must_use]
    pub fn type_at(&self, i: usize) -> Option<ArgType<'a>> {
        if i >= self.len() {
            return None;
        }
        // SAFETY: the server guarantees `arg_types` points to `arg_count` valid entries.
        let types = unsafe { std::slice::from_raw_parts(self.inner.arg_types, self.len()) };
        Some(ArgType { inner: &types[i] })
    }

    /// The `const_args` entry for argument `i`, or `None` if it is not a constant,
    /// `i` is out of range, or the function was registered below protocol 5 (the
    /// field does not exist there).
    fn const_ptr(&self, i: usize) -> Option<&'a villagesql_sys::vef_invalue_t> {
        if self.protocol < vef_protocol_t_VEF_PROTOCOL_5 || i >= self.len() {
            return None;
        }
        let consts = self.inner.const_args;
        if consts.is_null() {
            return None;
        }
        // SAFETY: at protocol 5 the server fills `const_args` with `arg_count`
        // entries, each null or pointing to a value valid for the prerun call.
        unsafe { (*consts.add(i)).as_ref() }
    }

    /// True if argument `i` is a constant: a value the server can work out
    /// before the first row, such as a literal, an expression over literals or a
    /// prepared-statement parameter. A subquery never is. Always false on a
    /// server older than protocol 5.
    #[must_use]
    pub fn is_const(&self, i: usize) -> bool {
        self.const_ptr(i).is_some()
    }

    /// The value of argument `i` if it is a constant, as the function will
    /// receive it on every row. `None` if it is not a constant, `i` is out of
    /// range, or a STRING constant is not valid UTF-8.
    #[must_use]
    pub fn const_at(&self, i: usize) -> Option<InValue<'a>> {
        // SAFETY: `const_ptr` returns only entries the server filled.
        self.const_ptr(i)
            .and_then(|v| unsafe { read_in_value(i, v) }.ok())
    }

    /// True if argument `i` is a constant NULL. A NULL literal is typed STRING,
    /// so a prerun that accepts NULL checks this rather than accepting STRING.
    #[must_use]
    pub fn is_const_null(&self, i: usize) -> bool {
        matches!(self.const_at(i), Some(InValue::Null))
    }
}

/// The type of one argument, as seen at prerun time. A borrowed, read-only view.
pub struct ArgType<'a> {
    inner: &'a villagesql_sys::vef_type_t,
}

impl ArgType<'_> {
    /// True if this argument is a string.
    #[must_use]
    pub fn is_str(&self) -> bool {
        self.inner.id == villagesql_sys::vef_type_id_VEF_TYPE_STRING
    }

    /// True if this argument is a floating-point number.
    #[must_use]
    pub fn is_real(&self) -> bool {
        self.inner.id == villagesql_sys::vef_type_id_VEF_TYPE_REAL
    }

    /// True if this argument is an integer.
    #[must_use]
    pub fn is_int(&self) -> bool {
        self.inner.id == villagesql_sys::vef_type_id_VEF_TYPE_INT
    }

    /// True if this argument is BINARY: raw bytes, never converted.
    #[must_use]
    pub fn is_binary(&self) -> bool {
        self.inner.id == villagesql_sys::vef_type_id_VEF_TYPE_BINARY
    }

    /// True if this argument is a custom type. Use [`ArgType::custom_name`] to find
    /// out which one.
    #[must_use]
    pub fn is_custom(&self) -> bool {
        self.inner.id == villagesql_sys::vef_type_id_VEF_TYPE_CUSTOM
    }

    /// The custom type's name, or `None` if this isn't a custom type (or, which
    /// doesn't happen in practice, if the name isn't valid UTF-8).
    #[must_use]
    pub fn custom_name(&self) -> Option<&str> {
        if self.is_custom() && !self.inner.custom_type.is_null() {
            // SAFETY: server guarantees a valid NUL-terminated name for custom types.
            unsafe { cstr_to_str(self.inner.custom_type) }
        } else {
            None
        }
    }
}

/// Handle a prerun uses to set up a statement: `set_state`, `request_buffer_size`,
/// or `error`. `T` is the state type, matched to the `&mut T` the row handler
/// gets. The compiler ensures the types match up.
pub struct PrerunResult<'a, T> {
    inner: &'a mut villagesql_sys::vef_prerun_result_t,
    _marker: PhantomData<fn() -> T>,
}

impl<T> PrerunResult<'_, T> {
    pub(crate) unsafe fn from_raw(raw: *mut villagesql_sys::vef_prerun_result_t) -> Self {
        Self {
            inner: &mut *raw,
            _marker: PhantomData,
        }
    }

    /// Allocate the per-statement state and hand it to the server.
    /// Consumes `self` instead of borrowing so you can't accidentally call it twice.
    pub fn set_state(self, state: T) {
        self.inner.user_data = Box::into_raw(Box::new(state)).cast::<c_void>();
    }

    /// Ask the server for a specific result-buffer size.
    pub fn request_buffer_size(&mut self, n: usize) {
        self.inner.result_buffer_size = n;
    }

    /// Fail the whole statement with a message.
    pub fn error(self, msg: &str) {
        self.inner.type_ = vef_return_value_type_t_VEF_RESULT_ERROR;
        unsafe {
            write_error_msg(msg.as_bytes(), self.inner.error_msg);
        }
    }
}

/// What a `postrun:` hook may return: `()`, or `Result<(), String>` to report
/// an error. Postrun runs after the statement's outcome is decided, so an
/// `Err` doesn't fail the statement. The server writes it to its error log.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "a `postrun:` hook must return `()` or `Result<(), String>`, not `{Self}`"
)]
pub trait PostrunReturn {
    fn into_result(self) -> Result<(), String>;
}

impl PostrunReturn for () {
    fn into_result(self) -> Result<(), String> {
        Ok(())
    }
}

impl PostrunReturn for Result<(), String> {
    fn into_result(self) -> Result<(), String> {
        self
    }
}

// Bind and check types

/// The arguments of a call, as seen by a `bind_and_check_types:` hook.
///
/// The hook runs while the server resolves the statement, before prerun and
/// before any row is read. For each argument it sees the type, the type
/// parameters if they are known, and the text of a constant string.
#[derive(Clone, Copy)]
pub struct BindArgs<'a> {
    inner: &'a villagesql_sys::vef_bind_types_args_t,
}

impl<'a> BindArgs<'a> {
    pub(crate) unsafe fn from_raw(raw: *const villagesql_sys::vef_bind_types_args_t) -> Self {
        Self { inner: &*raw }
    }

    /// Number of arguments in the call.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.arg_count as usize
    }

    /// True if the function was called with no arguments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Argument `i`, or `None` if `i` is out of range.
    #[must_use]
    pub fn at(&self, i: usize) -> Option<BindArg<'a>> {
        if i >= self.len() {
            return None;
        }
        // SAFETY: `i` is in range, and the server fills each array with
        // `arg_count` entries that stay valid for the call. Only a
        // `const_values` entry may be null: that argument is not a constant
        // string.
        unsafe {
            let params = TypeParams {
                raw: &**self.inner.arg_params.add(i),
            };
            let text = *self.inner.const_values.add(i);
            Some(BindArg {
                ty: ArgType {
                    inner: &**self.inner.arg_types.add(i),
                },
                params: (!params.is_empty()).then_some(params),
                constant: (!text.is_null()).then(|| {
                    let len = *self.inner.const_lengths.add(i);
                    std::slice::from_raw_parts(text.cast::<u8>(), len)
                }),
            })
        }
    }
}

/// One argument as seen by a `bind_and_check_types:` hook.
pub struct BindArg<'a> {
    ty: ArgType<'a>,
    params: Option<TypeParams<'a>>,
    constant: Option<&'a [u8]>,
}

impl<'a> BindArg<'a> {
    /// The argument's type.
    #[must_use]
    pub fn ty(&self) -> &ArgType<'a> {
        &self.ty
    }

    /// The argument's type parameters as your params struct, or `None` if they
    /// aren't known: the argument isn't a parameterized type, or is a constant
    /// string whose parameters the hook has to work out.
    ///
    /// `P` must be the `params_type:` of the argument's own type. Check
    /// [`ArgType::custom_name`] first if the argument could be another type.
    #[must_use]
    pub fn params<P: TypeParameters>(&self) -> Option<P> {
        let key = canonical_key(self.params?);
        Some(P::parse(Params::parse(&key)))
    }

    /// The text of a constant string argument, or `None` if it isn't one or
    /// isn't valid UTF-8. Use [`const_bytes`](Self::const_bytes) to tell the two
    /// apart.
    #[must_use]
    pub fn const_str(&self) -> Option<&'a str> {
        std::str::from_utf8(self.constant?).ok()
    }

    /// The bytes of a constant string argument, or `None` if it isn't one.
    ///
    /// The server converts them to UTF-8 only for a parameter declared as
    /// STRING. For any other parameter, such as a custom type, they arrive as
    /// written.
    #[must_use]
    pub fn const_bytes(&self) -> Option<&'a [u8]> {
        self.constant
    }
}

/// Where a `bind_and_check_types:` hook writes its answer.
///
/// Anything the hook doesn't set is left to the server, except the return
/// type's parameters: with a hook in place the server doesn't work those out, so
/// a function that returns a parameterized type must call
/// [`set_return`](Self::set_return).
pub struct BindResult<'a> {
    inner: &'a mut villagesql_sys::vef_bind_types_result_t,
    arg_count: usize,
}

impl BindResult<'_> {
    pub(crate) unsafe fn from_raw(
        raw: *mut villagesql_sys::vef_bind_types_result_t,
        arg_count: usize,
    ) -> Self {
        Self {
            inner: &mut *raw,
            arg_count,
        }
    }

    /// Set the parameters of the function's return type.
    pub fn set_return<P: TypeParameters>(&mut self, params: &P) {
        // SAFETY: the server always supplies this slot.
        unsafe { write_slot(self.inner.out_return_params, &params_string(params)) };
    }

    /// Set the parameters of argument `i`, for an argument the server couldn't
    /// work out, such as a string literal passed as a parameterized type.
    ///
    /// In a varargs call, use [`set_arg_with_type`](Self::set_arg_with_type).
    /// Parameters alone fail the statement. An `i` that is out of range fails it
    /// too.
    pub fn set_arg<P: TypeParameters>(&mut self, i: usize, params: &P) {
        self.write_arg(self.inner.out_arg_params, i, &params_string(params));
    }

    /// Varargs only: read argument `i`, a string constant, as the custom type
    /// `type_name`, which must be one of the extension's types. If the argument
    /// already has a type, the server checks it against `type_name` instead, and
    /// fails the statement if they differ.
    ///
    /// For a parameterized type, use [`set_arg_with_type`](Self::set_arg_with_type).
    /// In a function with a fixed signature this does nothing: the signature
    /// already gives each argument's type. An `i` that is out of range fails the
    /// statement.
    pub fn set_arg_type(&mut self, i: usize, type_name: &str) {
        self.write_arg(self.inner.out_arg_types, i, type_name);
    }

    /// Varargs only: [`set_arg_type`](Self::set_arg_type) and
    /// [`set_arg`](Self::set_arg) in one call.
    pub fn set_arg_with_type<P: TypeParameters>(&mut self, i: usize, type_name: &str, params: &P) {
        self.set_arg_type(i, type_name);
        self.set_arg(i, params);
    }

    /// Fail the whole statement with a message.
    pub fn error(mut self, msg: &str) {
        self.fail(msg);
    }

    fn fail(&mut self, msg: &str) {
        self.inner.type_ = vef_return_value_type_t_VEF_RESULT_ERROR;
        // SAFETY: the server supplies a buffer of VEF_MAX_ERROR_LEN bytes.
        unsafe { write_error_msg(msg.as_bytes(), self.inner.error_msg) };
    }

    /// Write `text` to entry `i` of one of the per-argument output arrays. The
    /// array is null when the server has no use for it.
    fn write_arg(
        &mut self,
        slots: *mut *mut villagesql_sys::vef_inferred_type_params_t,
        i: usize,
        text: &str,
    ) {
        if i >= self.arg_count {
            self.fail(&format!(
                "type hook set argument index {i}, but the call has {} argument(s)",
                self.arg_count
            ));
        } else if !slots.is_null() {
            // SAFETY: `i` is in range, and a non-null array holds `arg_count`
            // valid slots.
            unsafe { write_slot(*slots.add(i), text) };
        }
    }
}

/// `params` as the canonical `key=value,...` string the server expects.
fn params_string<P: TypeParameters>(params: &P) -> String {
    let pairs = params.to_strings();
    canonical_params_string(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// Write `text` to a slot the server supplied. If it doesn't fit, nothing is
/// written and `overflow` is set, which makes the server fail the statement.
///
/// # Safety
/// `slot` must be valid, and its `buf` must hold `max_buf_len` bytes.
unsafe fn write_slot(slot: *mut villagesql_sys::vef_inferred_type_params_t, text: &str) {
    let slot = &mut *slot;
    slot.actual_len = text.len();
    slot.overflow = text.len() > slot.max_buf_len;
    if !slot.overflow {
        std::ptr::copy_nonoverlapping(text.as_ptr(), slot.buf.cast::<u8>(), text.len());
    }
}

// ── Internal runtime helpers ──────────────────────────────────────────────────

/// Aggregate state as stored in `user_data`: the author's accumulator plus a
/// flag set when the author's `clear` panics. `clear` has no result slot, so
/// the next `accumulate` or `result` call reports the error instead.
struct AggState<T> {
    poisoned: bool,
    value: T,
}

/// Error reported by `accumulate` or `result` when a earlier `clear` panicked.
const CLEAR_PANIC_MSG: &str = "panic!() in dispatch_clear";

/// Borrow the state stashed by `set_state`, without taking ownership.
///
/// # Safety
/// `raw` must be the pointer produced by `set_state` for this statement,
/// still alive (postrun hasn't run yet), with no other live borrow of it.
unsafe fn borrow_state<'a, T>(raw: *mut c_void) -> &'a mut T {
    debug_assert!(!raw.is_null(), "state pointer was null in row handler");
    &mut *(raw.cast::<T>())
}

/// Reclaim and drop the boxed state, freeing its memory. Returns `true` if
/// the state's `Drop` panicked.
///
/// # Safety
/// `raw` must be a pointer from `set_state` that hasn't been reclaimed yet.
/// Call exactly once, from postrun.
#[must_use]
unsafe fn reclaim_state<T>(raw: *mut c_void) -> bool {
    if raw.is_null() {
        return false;
    }
    let state = Box::from_raw(raw.cast::<T>());
    std::panic::catch_unwind(AssertUnwindSafe(|| drop(state))).is_err()
}

/// Helper to convert raw Protocol-3 VDF arguments into a `&[InValue]` slice.
///
/// The server passes a STRING argument's bytes in its own character set, without
/// converting them. A `&str` must be UTF-8, so bytes that aren't valid UTF-8 fail
/// here with an error message rather than reaching the author's function. Bytes
/// from another character set that happen to be valid UTF-8 pass through as-is.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
unsafe fn read_in_values(args: &vef_vdf_args_t) -> Result<Vec<InValue<'_>>, String> {
    let value_count = args.value_count as usize;
    let raw_vals = std::slice::from_raw_parts(args.__bindgen_anon_1.values, value_count);
    raw_vals
        .iter()
        .enumerate()
        .map(|(i, &ptr)| read_in_value(i, &*ptr))
        .collect()
}

/// Convert one raw argument value into an [`InValue`]. `i` is the argument's
/// zero-based position, named in the error for a STRING that isn't valid UTF-8.
///
/// # Safety
/// `v`, and the bytes it points to, must be valid while the result is used.
unsafe fn read_in_value(
    i: usize,
    v: &villagesql_sys::vef_invalue_t,
) -> Result<InValue<'_>, String> {
    if v.is_null {
        return Ok(InValue::Null);
    }
    Ok(match v.type_ {
        t if t == vef_type_id_VEF_TYPE_STRING => {
            let anon = &v.__bindgen_anon_1.__bindgen_anon_1;
            let bytes = std::slice::from_raw_parts(anon.str_value.cast::<u8>(), anon.str_len);
            InValue::String(str_arg(i, bytes)?)
        }
        t if t == vef_type_id_VEF_TYPE_REAL => InValue::Real(v.__bindgen_anon_1.real_value),
        t if t == vef_type_id_VEF_TYPE_INT => InValue::Int(v.__bindgen_anon_1.int_value),
        t if t == vef_type_id_VEF_TYPE_BINARY => {
            let anon = &v.__bindgen_anon_1.__bindgen_anon_3;
            let bytes = if anon.binary_len == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(anon.binary_value, anon.binary_len)
            };
            InValue::Binary(bytes)
        }
        t if t == vef_type_id_VEF_TYPE_CUSTOM => {
            let anon = &v.__bindgen_anon_1.__bindgen_anon_2;
            let bytes = std::slice::from_raw_parts(anon.bin_value, anon.bin_len);
            let params = TypeParams {
                raw: &anon.type_params,
            };
            if params.is_empty() {
                InValue::Custom(bytes)
            } else {
                InValue::CustomWithParams { bytes, params }
            }
        }
        _ => InValue::Null,
    })
}

/// Borrow STRING argument `i` (zero-based) as a `&str`, or explain why it isn't
/// valid UTF-8.
fn str_arg(i: usize, bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "argument {} is not valid UTF-8 at byte offset {}; \
             convert it with CONVERT(... USING utf8mb4)",
            i + 1,
            e.valid_up_to()
        )
    })
}

/// Turn a caught panic into an SQL error on result.
unsafe fn report_panic(
    caught: &std::thread::Result<()>,
    name: &str,
    result: &mut vef_vdf_result_t,
) {
    if caught.is_err() {
        write_result(VdfReturn::Error(format!("panic!() in {name}")), result);
    }
}

/// Convert raw Protocol-3 VDF arguments into a `&[InValue]` slice and call `f`.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_vdf(
    f: fn(&[InValue]) -> VdfReturn,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    dispatch_vdf_as(f, Overflow::Grow, args, result);
}

/// [`dispatch_vdf`] for a type's `int_to_params` and `resolve_params`. The
/// server reads their result into a fixed 1024-byte buffer and never grows it,
/// so a longer result is an error.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_params_vdf(
    f: fn(&[InValue]) -> VdfReturn,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    dispatch_vdf_as(f, Overflow::Error, args, result);
}

unsafe fn dispatch_vdf_as(
    f: fn(&[InValue]) -> VdfReturn,
    overflow: Overflow,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let ret = match read_in_values(&*args) {
            Ok(in_values) => f(&in_values),
            Err(msg) => VdfReturn::Error(msg),
        };
        write_result_as(ret, overflow, &mut *result);
    }));
    report_panic(&panic_result, "dispatch_vdf", &mut *result);
}

/// [`dispatch_vdf`] for a type's `from_string`: invalid UTF-8 is a bad value,
/// so it's a warning, not an error.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_from_string(
    f: fn(&[InValue]) -> VdfReturn,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let ret = match read_in_values(&*args) {
            Ok(in_values) => f(&in_values),
            Err(msg) => VdfReturn::warning(msg),
        };
        write_result(ret, &mut *result);
    }));
    report_panic(&panic_result, "dispatch_from_string", &mut *result);
}

/// Prerun runner: wrap the raw slots and call the author's setup fn.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call. `ctx` must
/// be valid or null; null is read as the minimum protocol.
#[doc(hidden)]
pub unsafe fn dispatch_prerun<T>(
    f: fn(PrerunArgs, PrerunResult<T>),
    ctx: *const villagesql_sys::vef_context_t,
    args: *mut vef_prerun_args_t,
    result: *mut vef_prerun_result_t,
) {
    let protocol = ctx.as_ref().map_or(MIN_PROTOCOL, |c| c.protocol);
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        f(
            PrerunArgs::from_raw(args, protocol),
            PrerunResult::<T>::from_raw(result),
        );
    }));
    if panic_result.is_err() {
        let presult = PrerunResult::<T>::from_raw(result);
        presult.error("panic!() in dispatch_prerun");
    }
}

/// Type hook runner: wrap the raw slots and call the author's hook.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_bind_types(
    f: fn(BindArgs, BindResult),
    args: *mut villagesql_sys::vef_bind_types_args_t,
    result: *mut villagesql_sys::vef_bind_types_result_t,
) {
    let args = BindArgs::from_raw(args);
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        f(args, BindResult::from_raw(result, args.len()));
    }));
    if panic_result.is_err() {
        BindResult::from_raw(result, args.len()).error("panic!() in dispatch_bind_types");
    }
}

/// Row runner for functions that own per-statement state. Borrows the state
/// stashed by prerun and reads the row's values, then calls the author's row fn
/// with both.
///
/// # Safety
/// `args` and `result` are valid because state was set by a prior prerun.
/// The state must have been set by a prior prerun, and `T` must watch that
/// state's type.
#[doc(hidden)]
pub unsafe fn dispatch_vdf_with_state<T>(
    f: fn(&mut T, &[InValue]) -> VdfReturn,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let args = &*args;
        let state = borrow_state::<T>(args.user_data);
        let ret = match read_in_values(args) {
            Ok(in_values) => f(state, &in_values),
            Err(msg) => VdfReturn::Error(msg),
        };
        // A retry would run `f` again on the same state, so don't grow.
        write_result_as(ret, Overflow::ErrorInStatefulFn, &mut *result);
    }));
    report_panic(&panic_result, "dispatch_vdf_with_state", &mut *result);
}

/// Report an error from postrun: a caught panic or the hook's `Err`. Postrun
/// runs after the statement's outcome is decided, so this doesn't fail the
/// statement: the server writes the message to its error log.
///
/// Before protocol 5, the result is an empty struct (v0.0.7 passes a 1-byte
/// object), so there is nothing to write. A v0.0.8 server negotiates protocol
/// 5 but passes no message buffer.
///
/// # Safety
/// `ctx` must be valid or null. Null is read as the minimum protocol. At
/// protocol 5 and above, `result` must be valid or null, and its `error_msg`
/// must be null or point to `VEF_MAX_ERROR_LEN` bytes.
unsafe fn report_postrun_error(
    msg: &[u8],
    ctx: *const villagesql_sys::vef_context_t,
    result: *mut vef_postrun_result_t,
) {
    let protocol = ctx.as_ref().map_or(MIN_PROTOCOL, |c| c.protocol);
    if protocol < vef_protocol_t_VEF_PROTOCOL_5 {
        return;
    }
    let Some(result) = result.as_mut() else {
        return;
    };
    result.type_ = vef_return_value_type_t_VEF_RESULT_ERROR;
    if !result.error_msg.is_null() {
        write_error_msg(msg, result.error_msg);
    }
}

/// Postrun runner: reclaim the state and drop the state allocated in prerun.
/// A panic in the state's `Drop` is reported on `result`.
///
/// # Safety
/// `args` is valid (set by prerun). `T` matches what prerun set. `result` is
/// valid or null. `ctx` is valid or null.
#[doc(hidden)]
pub unsafe fn dispatch_postrun<T>(
    ctx: *const villagesql_sys::vef_context_t,
    args: *mut vef_postrun_args_t,
    result: *mut vef_postrun_result_t,
) {
    if reclaim_state::<T>((*args).user_data) {
        report_postrun_error(b"panic!() in state drop", ctx, result);
    }
}

/// Postrun runner that first calls the author's teardown hook, then reclaims
/// and drops the state. The hook borrows the state, so the guaranteed Drop
/// still runs immediately after. A panic in either is reported on `result`.
/// If both panic, the hook's is reported. The hook may return `()` or
/// `Result<(), String>`. An `Err` is reported like a panic.
///
/// # Safety
/// `args` is valid (set by prerun). `T` matches what prerun set. `result` is
/// valid or null. `ctx` is valid or null.
#[doc(hidden)]
pub unsafe fn dispatch_postrun_with_hook<T, R: PostrunReturn>(
    f: fn(&mut T) -> R,
    ctx: *const villagesql_sys::vef_context_t,
    args: *mut vef_postrun_args_t,
    result: *mut vef_postrun_result_t,
) {
    let raw = (*args).user_data;
    let hook = if raw.is_null() {
        Ok(Ok(()))
    } else {
        std::panic::catch_unwind(AssertUnwindSafe(|| f(borrow_state::<T>(raw)).into_result()))
    };
    let drop_panicked = reclaim_state::<T>(raw);
    match hook {
        Err(_) => report_postrun_error(b"panic!() in postrun", ctx, result),
        Ok(Err(msg)) => report_postrun_error(msg.as_bytes(), ctx, result),
        Ok(Ok(())) if drop_panicked => {
            report_postrun_error(b"panic!() in state drop", ctx, result);
        }
        Ok(Ok(())) => {}
    }
}

/// The extension's load and unload hooks, as the `extern "C"` trampolines
/// [`extension!`] generates. Internal to that macro.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct LifecycleHooks {
    pub on_init: extern "C" fn(),
    pub on_deinit: extern "C" fn(),
}

/// Run an `on_init` or `on_deinit` hook. The hook returns nothing, so a panic
/// has nowhere to be reported. Catch it so it can't unwind into the server,
/// and name the hook on stderr.
#[doc(hidden)]
pub fn dispatch_hook(hook: &str, f: fn()) {
    if std::panic::catch_unwind(f).is_err() {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "villagesql: {hook} panicked");
    }
}

/// Aggregate prerun: allocate the accumulator at its default value.
///
/// # Safety
/// `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_agg_prerun<T: Default>(
    _args: *mut vef_prerun_args_t,
    result: *mut vef_prerun_result_t,
) {
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        PrerunResult::<AggState<T>>::from_raw(result).set_state(AggState {
            poisoned: false,
            value: T::default(),
        });
    }));
    if panic_result.is_err() {
        let presult = PrerunResult::<AggState<T>>::from_raw(result);
        presult.error("panic!() in dispatch_agg_prerun");
    }
}

/// Aggregate postrun: reclaim and drop the accumulator allocated by
/// [`dispatch_agg_prerun`]. A panic in the state's `Drop` is reported on `result`.
///
/// # Safety
/// `args` is valid (set by prerun). `T` matches what prerun set. `result` is
/// valid or null. `ctx` is valid or null.
#[doc(hidden)]
pub unsafe fn dispatch_agg_postrun<T>(
    ctx: *const villagesql_sys::vef_context_t,
    args: *mut vef_postrun_args_t,
    result: *mut vef_postrun_result_t,
) {
    if reclaim_state::<AggState<T>>((*args).user_data) {
        report_postrun_error(b"panic!() in state drop", ctx, result);
    }
}

/// Aggregate clear: reset the accumulator at the start of each group. `clear`
/// has no result slot, so a panic poisons the state and the next `accumulate`
/// or `result` call reports the error instead.
///
/// # Safety
/// `args` is valid. Its `user_data` was set by a prior prerun. `T` matches.
#[doc(hidden)]
pub unsafe fn dispatch_clear<T>(f: fn(&mut T), args: *mut vef_vdf_args_t) {
    let state = borrow_state::<AggState<T>>((*args).user_data);
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        f(&mut state.value);
    }));
    if panic_result.is_err() {
        state.poisoned = true;
    }
}

/// Aggregate accumulate: fold one row into the accumulator. The author's
/// function returns nothing; `result` is written only if the row's arguments
/// can't be read.
///
/// # Safety
/// `args` and `result` are valid. `user_data` was set by a prior prerun. `T` matches.
#[doc(hidden)]
pub unsafe fn dispatch_accumulate<T>(
    f: fn(&mut T, &[InValue]),
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let args = &*args;
        let state = borrow_state::<AggState<T>>(args.user_data);
        if state.poisoned {
            write_result(VdfReturn::Error(CLEAR_PANIC_MSG.to_string()), &mut *result);
            return;
        }
        match read_in_values(args) {
            Ok(in_values) => f(&mut state.value, &in_values),
            Err(msg) => write_result(VdfReturn::Error(msg), &mut *result),
        }
    }));
    report_panic(&panic_result, "dispatch_accumulate", &mut *result);
}

/// Aggregate result: produce the group's output from the finished accumulator.
/// Called once per group, after the last row is folded in.
///
/// # Safety
/// `args`/`result` are valid. `user_data` was set by a prior prerun. `T` matches.
#[doc(hidden)]
pub unsafe fn dispatch_agg_result<T>(
    f: fn(&T) -> VdfReturn,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let state = borrow_state::<AggState<T>>((*args).user_data);
        let ret = if state.poisoned {
            VdfReturn::Error(CLEAR_PANIC_MSG.to_string())
        } else {
            f(&state.value)
        };
        write_result(ret, &mut *result);
    }));
    report_panic(&panic_result, "dispatch_agg_result", &mut *result);
}

/// Dispatch a parameterized type's `from_string` (encode), including the
/// constant-string inference path.
///
/// Reads the STRING argument, builds a [`MaybeParams<P>`] from the input params
/// the server attached (present iff `count > 0`), calls the author's `encode`
/// (which may infer + `set` params), writes the encoded bytes, and on the
/// inference path publishes the inferred params back via `out_type_params`.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_from_string_typed<P>(
    encode: fn(&str, &mut MaybeParams<P>) -> Result<Vec<u8>, String>,
    parse: fn(Params) -> P,
    to_strings: fn(&P) -> Vec<(String, String)>,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let args = &*args;
    let result = &mut *result;

    // Pull the sole STRING argument out of the raw arg array. A NULL or missing
    // argument yields a NULL result. Anything else is a usage error.
    let raw_vals =
        std::slice::from_raw_parts(args.__bindgen_anon_1.values, args.value_count as usize);
    let s: &str = match raw_vals.first().map(|&ptr| &*ptr) {
        Some(v) if !v.is_null && v.type_ == vef_type_id_VEF_TYPE_STRING => {
            let anon = &v.__bindgen_anon_1.__bindgen_anon_1;
            let bytes = std::slice::from_raw_parts(anon.str_value.cast::<u8>(), anon.str_len);
            match str_arg(0, bytes) {
                Ok(s) => s,
                Err(msg) => {
                    write_result(VdfReturn::warning(msg), result);
                    return;
                }
            }
        }
        Some(v) if v.is_null => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_NULL;
            return;
        }
        None => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_NULL;
            return;
        }
        _ => {
            write_result(
                VdfReturn::error("from_string: expected STRING argument"),
                result,
            );
            return;
        }
    };
    encode_typed(|maybe| encode(s, maybe), parse, to_strings, result);
}

/// An author's encode from a parameterized type's binary form: the bytes, and
/// the params, known or to be inferred.
type FromBinaryTypedFn<P> = fn(&[u8], &mut MaybeParams<P>) -> Result<Vec<u8>, String>;

/// Dispatch a parameterized type's `from_binary`: the encode from its binary
/// form, including the inference path. As [`dispatch_from_string_typed`],
/// except that it reads a BINARY argument.
///
/// # Safety
/// `args` and `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_from_binary_typed<P>(
    from_binary: FromBinaryTypedFn<P>,
    parse: fn(Params) -> P,
    to_strings: fn(&P) -> Vec<(String, String)>,
    args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let result = &mut *result;

    // The sole BINARY argument. A NULL or missing argument yields a NULL
    // result. Anything else is a usage error.
    let in_values = match read_in_values(&*args) {
        Ok(v) => v,
        Err(msg) => {
            write_result(VdfReturn::error(msg), result);
            return;
        }
    };
    let b: &[u8] = match in_values.first() {
        Some(InValue::Binary(b)) => b,
        Some(InValue::Null) | None => {
            write_result(VdfReturn::null(), result);
            return;
        }
        _ => {
            write_result(
                VdfReturn::error("from_binary: expected BINARY argument"),
                result,
            );
            return;
        }
    };
    encode_typed(|maybe| from_binary(b, maybe), parse, to_strings, result);
}

/// The part of a parameterized type's encode shared by `from_string` and
/// `from_binary`: build a [`MaybeParams<P>`] from the params the server attached
/// (present iff `count > 0`), run `encode` on it, write the result, and on the
/// inference path publish the inferred params back via `out_type_params`.
///
/// # Safety
/// `result` must be valid for the duration of the call.
unsafe fn encode_typed<P>(
    encode: impl FnOnce(&mut MaybeParams<P>) -> Result<Vec<u8>, String>,
    parse: fn(Params) -> P,
    to_strings: fn(&P) -> Vec<(String, String)>,
    result: &mut vef_vdf_result_t,
) {
    // The server attaches any params it already knows to the custom result slot.
    // A non-empty set means the value came from a typed column. An empty set
    // (count == 0) means it's a bare constant whose params we must infer.
    let input = &result.__bindgen_anon_1.__bindgen_anon_2.type_params;
    let input_known = input.count > 0;
    let mut maybe = MaybeParams::empty();
    let panic_result1 = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if input_known {
            let key = canonical_key(TypeParams { raw: input });
            maybe = MaybeParams::present(parse(Params::parse(&key)));
        }
    }));
    report_panic(&panic_result1, "dispatch_from_string_typed_1", &mut *result);

    // Run the author's encoder. When params were unknown, this is where it
    // inspects the string and fills them in via `set`. An `Err` is a bad value,
    // not a failure: a warning gets the server's standard bad-value handling,
    // which strict mode promotes to an error.
    if result.type_ != vef_return_value_type_t_VEF_RESULT_ERROR {
        let panic_result2 = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let ret = match encode(&mut maybe) {
                Ok(bytes) => VdfReturn::Custom(bytes),
                Err(e) => VdfReturn::warning(e),
            };
            write_result(ret, result);
        }));
        report_panic(&panic_result2, "dispatch_from_string_typed_2", &mut *result);
    }

    // If the author inferred params (and the server gave us a buffer for them),
    // serialize them back so downstream operators see a fully-typed value.
    let succeeded = result.type_ == vef_return_value_type_t_VEF_RESULT_VALUE;
    if succeeded && !input_known && !result.out_type_params.is_null() {
        if let Some(p) = maybe.get() {
            let panic_result3 = std::panic::catch_unwind(AssertUnwindSafe(|| {
                let pairs = to_strings(p);
                let out = &mut *result.out_type_params;
                let buf: &mut [u8] = if out.buf.is_null() || out.max_buf_len == 0 {
                    &mut []
                } else {
                    std::slice::from_raw_parts_mut(out.buf.cast::<u8>(), out.max_buf_len)
                };
                let (needed, overflow) = write_inferred_params(buf, &pairs);
                out.actual_len = needed;
                out.overflow = overflow;
            }));
            report_panic(&panic_result3, "dispatch_from_string_typed_3", &mut *result);
        }
    }
}

/// Dispatch a parameterized type's intrinsic-default VDF: compute the type's
/// default value (as a string) from its parameters. The server calls this once
/// per parameterized instantiation at DDL time, then encodes the string via
/// `from_string` and caches the result.
/// # Safety
/// `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_intrinsic_default_typed<P>(
    default_fn: fn(&P) -> Result<String, String>,
    parse: fn(Params) -> P,
    _args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let result = &mut *result;

    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        // The type params ride on the custom result slot, as with from_string.
        let params = {
            let raw = &result.__bindgen_anon_1.__bindgen_anon_2.type_params;
            parse(Params::parse(&canonical_key(TypeParams { raw })))
        };

        let ret = match default_fn(&params) {
            Ok(s) => VdfReturn::String(s),
            Err(e) => VdfReturn::error(e),
        };
        write_result_as(ret, Overflow::Error, result);
    }));
    report_panic(
        &panic_result,
        "dispatch_intrinsic_default_typed",
        &mut *result,
    );
}

/// Dispatch a non-parameterized type's intrinsic-default VDF. Compute the
/// type's default value as a string. The server calls this once, then encodes
/// the string via `from_string`.
///
/// # Safety
/// `result` must be valid for the duration of the call.
#[doc(hidden)]
pub unsafe fn dispatch_intrinsic_default(
    default_fn: fn() -> Result<String, String>,
    _args: *mut vef_vdf_args_t,
    result: *mut vef_vdf_result_t,
) {
    let result = &mut *result;

    let panic_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let ret = match default_fn() {
            Ok(s) => VdfReturn::String(s),
            Err(e) => VdfReturn::error(e),
        };

        write_result_as(ret, Overflow::Error, result);
    }));
    report_panic(&panic_result, "dispatch_intrinsic_default", &mut *result);
}

/// What to do when a STRING or BINARY result is longer than the server's buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Overflow {
    /// Report the full length in `actual_len` and copy nothing. The server sees
    /// `actual_len` above the buffer size, grows the buffer, and calls the
    /// function again, as with the C++ SDK. An ordinary function call does this.
    Grow,
    /// Fail with an error. For callers that read the buffer without checking
    /// `actual_len` against its size: a type's `intrinsic_default`,
    /// `int_to_params`, and `resolve_params`, which the server reads into a fixed
    /// 1024-byte buffer.
    Error,
    /// Fail with an error that points at [`PrerunResult::request_buffer_size`].
    /// For a `state:` row function: a second call would run it again on the
    /// same state, so a counter or accumulator would advance twice for one row.
    ErrorInStatefulFn,
}

/// Write `bytes` into the server's result buffer `buf` (capacity `max`) and mark
/// the result a VALUE. If it doesn't fit, follow `overflow`. It never truncates.
///
/// # Safety
/// `buf` must be writable for `max` bytes, and `result.error_msg` must be valid.
unsafe fn write_bytes(
    bytes: &[u8],
    buf: *mut u8,
    max: usize,
    overflow: Overflow,
    result: &mut vef_vdf_result_t,
) {
    if bytes.len() <= max {
        // Fits the server-provided buffer.
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        result.actual_len = bytes.len();
        result.type_ = vef_return_value_type_t_VEF_RESULT_VALUE;
    } else if overflow == Overflow::Grow {
        // The server grows the buffer to actual_len and calls again.
        result.actual_len = bytes.len();
        result.type_ = vef_return_value_type_t_VEF_RESULT_VALUE;
    } else {
        let hint = if overflow == Overflow::ErrorInStatefulFn {
            "; request a larger buffer in prerun with request_buffer_size"
        } else {
            ""
        };
        let msg = format!(
            "result of {} bytes exceeds the {max}-byte buffer{hint}",
            bytes.len()
        );
        result.type_ = vef_return_value_type_t_VEF_RESULT_ERROR;
        write_error_msg(msg.as_bytes(), result.error_msg);
    }
}

// A custom-type result (`bin_buf`) and a BINARY result (`binary_buf`) share one
// layout in the result union. Code written before BINARY existed returns a custom
// type through `VdfReturn::Binary`, so that code relies on this. Fail the build if
// a future ABI ever separates them. If this fails, route VdfReturn::Binary by the
// function's declared return type.
const _: () = {
    use std::mem::offset_of;
    use villagesql_sys::{
        vef_vdf_result_t__bindgen_ty_1__bindgen_ty_2 as CustomSlot,
        vef_vdf_result_t__bindgen_ty_1__bindgen_ty_3 as BinarySlot,
    };
    assert!(offset_of!(CustomSlot, bin_buf) == offset_of!(BinarySlot, binary_buf));
    assert!(offset_of!(CustomSlot, max_bin_len) == offset_of!(BinarySlot, max_binary_len));
    assert!(offset_of!(CustomSlot, alt_bin_buf) == offset_of!(BinarySlot, alt_binary_buf));
};

/// Write `ret` into `result`. A STRING or BINARY value longer than the buffer
/// reports its length so the server grows the buffer and calls again.
unsafe fn write_result(ret: VdfReturn, result: &mut vef_vdf_result_t) {
    write_result_as(ret, Overflow::Grow, result);
}

/// Write `ret` into `result`, following `overflow` when a STRING or BINARY value
/// doesn't fit. A custom-type value that doesn't fit is always an error: it is
/// bounded by the type's stored size, so a larger buffer never helps, and the
/// server's constant-inference path reads it without checking the length.
unsafe fn write_result_as(ret: VdfReturn, overflow: Overflow, result: &mut vef_vdf_result_t) {
    match ret {
        VdfReturn::Null => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_NULL;
        }
        VdfReturn::String(s) => {
            let anon = &result.__bindgen_anon_1.__bindgen_anon_1;
            let (buf, max) = (anon.str_buf.cast::<u8>(), anon.max_str_len);
            write_bytes(s.as_bytes(), buf, max, overflow, result);
        }
        VdfReturn::Real(v) => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_VALUE;
            result.__bindgen_anon_1.real_value = v;
        }
        VdfReturn::Int(v) => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_VALUE;
            result.__bindgen_anon_1.int_value = v;
        }
        VdfReturn::Binary(bytes) => {
            let anon = &result.__bindgen_anon_1.__bindgen_anon_3;
            let (buf, max) = (anon.binary_buf, anon.max_binary_len);
            write_bytes(&bytes, buf, max, overflow, result);
        }
        VdfReturn::Custom(bytes) => {
            let anon = &result.__bindgen_anon_1.__bindgen_anon_2;
            let (buf, max) = (anon.bin_buf, anon.max_bin_len);
            write_bytes(&bytes, buf, max, Overflow::Error, result);
        }
        VdfReturn::Warning(msg) => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_WARNING;
            write_error_msg(msg.as_bytes(), result.error_msg);
        }
        VdfReturn::Error(msg) => {
            result.type_ = vef_return_value_type_t_VEF_RESULT_ERROR;
            write_error_msg(msg.as_bytes(), result.error_msg);
        }
    }
}

/// Serialize inferred type parameters into `buf` as canonical `key=value,...` (keys
/// sorted). snprintf-style: writes what fits and returns `(actual_len,
/// overflow)`, where `actual_len` is the full length needed and `overflow` is
/// true when it didn't all fit.
#[must_use]
pub fn write_inferred_params(buf: &mut [u8], pairs: &[(String, String)]) -> (usize, bool) {
    let joined = canonical_params_string(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let bytes = joined.as_bytes();
    let needed = bytes.len();
    let n = needed.min(buf.len());
    buf[..n].copy_from_slice(&bytes[..n]);
    (needed, needed > buf.len())
}

unsafe fn write_error_msg(msg: &[u8], buf: *mut c_char) {
    let max = (VEF_MAX_ERROR_LEN as usize).saturating_sub(1);
    let n = msg.len().min(max);
    std::ptr::copy_nonoverlapping(msg.as_ptr(), buf.cast::<u8>(), n);
    *buf.add(n) = 0;
}

/// Turn a C string pointer into a borrowed `&str`, or `None` if it isn't UTF-8.
///
/// # Safety
/// `p` must point to a valid, NUL-terminated string that lives for `'a`.
unsafe fn cstr_to_str<'a>(p: *const c_char) -> Option<&'a str> {
    std::str::from_utf8(std::ffi::CStr::from_ptr(p).to_bytes()).ok()
}

unsafe fn build_func_ptr(d: &FuncDescriptor, protocol: vef_protocol_t) -> *mut vef_func_desc_t {
    let (param_count, params_ptr) = if d.varargs {
        (villagesql_sys::VEF_PARAM_VARARGS, std::ptr::null())
    } else {
        let params: Box<[vef_type_t]> = d.params.iter().map(|t| t.to_raw()).collect();
        let count = u32::try_from(params.len()).expect("param count exceeds u32");
        (count, Box::into_raw(params) as *const vef_type_t)
    };
    let sig = Box::into_raw(Box::new(vef_signature_t {
        param_count,
        params: params_ptr,
        return_type: d.returns.to_raw(),
    }));
    Box::into_raw(Box::new(vef_func_desc_t {
        // The server will reject any function whose protocol is below the
        // registration's, so every function is stamped with the registration's protocol.
        protocol,
        name: d.sql_name,
        signature: sig,
        vdf: Some(d.trampoline),
        prerun: d.prerun,
        postrun: d.postrun,
        buffer_size: d.settings.buffer_size,
        deterministic: d.settings.deterministic,
        clear: d.clear,
        accumulate: d.accumulate,
        max_result_length: d.settings.max_result_length,
        bind_and_check_types: d.settings.bind_and_check_types,
    }))
}

/// Every function to register: the explicit ones, then each type's embedded ones.
fn all_funcs<'a>(
    funcs: &'a [FuncDescriptor],
    types: &'a [TypeWithFuncs],
) -> impl Iterator<Item = &'a FuncDescriptor> {
    funcs
        .iter()
        .chain(types.iter().flat_map(|t| &t.embedded_funcs))
}

/// The lowest protocol the extension's functions and types need, never below
/// `MIN_PROTOCOL`.
fn required_protocol(
    funcs: &[FuncDescriptor],
    types: &[TypeWithFuncs],
    hooks: Option<LifecycleHooks>,
) -> vef_protocol_t {
    let hooks_protocol = if hooks.is_some() {
        vef_protocol_t_VEF_PROTOCOL_5
    } else {
        MIN_PROTOCOL
    };
    all_funcs(funcs, types)
        .map(FuncDescriptor::required_protocol)
        .chain(types.iter().map(|t| t.descriptor.required_protocol()))
        .chain(std::iter::once(hooks_protocol))
        .fold(MIN_PROTOCOL, Ord::max)
}

/// Allocate a `vef_registration_t` from slices of descriptors, at `protocol`.
///
/// # Panics
/// Panics if the number of functions or types exceeds `u32::MAX`.
///
/// # Safety
/// All descriptor fields must be valid for `'static`. `protocol` must be at
/// least [`required_protocol`] for these descriptors.
#[must_use]
unsafe fn build_registration(
    funcs: &[FuncDescriptor],
    types: &[TypeWithFuncs],
    caps: &[RequiredCapability],
    protocol: vef_protocol_t,
    hooks: Option<LifecycleHooks>,
) -> *mut vef_registration_t {
    // ── Functions: explicit + embedded from each type ─────────────────────────
    let func_ptrs: Vec<*mut vef_func_desc_t> = all_funcs(funcs, types)
        .map(|d| build_func_ptr(d, protocol))
        .collect();
    let func_count = u32::try_from(func_ptrs.len()).expect("func count exceeds u32");
    let funcs_ptr = Box::into_raw(func_ptrs.into_boxed_slice()).cast::<*mut vef_func_desc_t>();

    // ── Types ──────────────────────────────────────────────────────────────────
    let mut type_ptrs: Vec<*mut vef_type_desc_t> = Vec::with_capacity(types.len());
    for t in types {
        type_ptrs.push(Box::into_raw(Box::new(vef_type_desc_t {
            protocol: t.descriptor.required_protocol(),
            name: t.descriptor.sql_name,
            persisted_length: t.descriptor.persisted_length,
            max_decode_buffer_length: t.descriptor.max_decode_buffer_length,
            encode_func: None,
            decode_func: None,
            compare_func: None,
            hash_func: None,
            encode_vdf_name: t.descriptor.encode_vdf_name,
            decode_vdf_name: t.descriptor.decode_vdf_name,
            compare_vdf_name: t.descriptor.compare_vdf_name,
            hash_vdf_name: t.descriptor.hash_vdf_name,
            int_to_params_vdf_name: t.descriptor.int_to_params_vdf_name,
            resolve_params_vdf_name: t.descriptor.resolve_params_vdf_name,
            intrinsic_default_vdf_name: t.descriptor.intrinsic_default_vdf_name,
            intrinsic_default_str: t.descriptor.intrinsic_default_str,
            max_persisted_length: t.descriptor.max_persisted_length,
            variable_length: t.descriptor.variable_length,
            from_binary_vdf_name: t.descriptor.from_binary_vdf_name,
            to_binary_vdf_name: t.descriptor.to_binary_vdf_name,
            collect_aggregate_vdf_name: std::ptr::null(),
            binary_primary: t.descriptor.binary_primary,
        })));
    }
    let type_count = u32::try_from(type_ptrs.len()).expect("type count exceeds u32");
    let types_ptr = Box::into_raw(type_ptrs.into_boxed_slice()).cast::<*mut vef_type_desc_t>();
    let cap_raws: Box<[vef_required_capability_t]> =
        caps.iter().map(RequiredCapability::to_raw).collect();
    let cap_count = u32::try_from(cap_raws.len()).expect("capability count exceeds u32");
    let caps_ptr: *const vef_required_capability_t =
        Box::into_raw(cap_raws).cast::<vef_required_capability_t>();

    Box::into_raw(Box::new(vef_registration_t {
        protocol,
        error_msg: std::ptr::null_mut(),
        deprecated_extension_version: std::ptr::null(),
        sdk_version: villagesql_sys::SDK_VERSION,
        deprecated_extension_name: std::ptr::null(),
        func_count,
        funcs: funcs_ptr,
        type_count,
        types: types_ptr,
        required_capability_count: cap_count,
        required_capabilities: caps_ptr,
        on_init: hooks.map(|h| h.on_init as unsafe extern "C" fn()),
        on_deinit: hooks.map(|h| h.on_deinit as unsafe extern "C" fn()),
    }))
}

/// The first function whose settings don't fit its signature, as an error message.
fn check_func_settings(funcs: &[FuncDescriptor]) -> Option<String> {
    funcs.iter().find_map(|f| {
        if f.settings.max_result_length > 0 && !matches!(f.returns, Type::String | Type::Binary) {
            // SAFETY: `sql_name` is a NUL-terminated `'static` string, per the
            // `FuncDescriptor` contract.
            let name = unsafe { std::ffi::CStr::from_ptr(f.sql_name) }.to_string_lossy();
            Some(format!(
                "function {name}: max_result_length is only allowed on a STRING or BINARY return"
            ))
        } else {
            None
        }
    })
}

/// The protocol to register at. With the `dev-abi` feature, always `DEV_PROTOCOL`.
/// Otherwise `TARGET_PROTOCOL`, or higher if the extension's features need it. If the
/// server says it supports less than `TARGET_PROTOCOL`, the lowest those features need.
fn choose_protocol(server: Option<vef_protocol_t>, required: vef_protocol_t) -> vef_protocol_t {
    if DEV_ABI {
        return DEV_PROTOCOL;
    }
    match server {
        Some(p) if p < TARGET_PROTOCOL => required,
        _ => TARGET_PROTOCOL.max(required),
    }
}

/// Build the registration, then mark it failed if the function's settings don't
/// fit its signature or the server's protocol is too old.
///
/// # Panics
/// Panics if the number of functions or types exceeds `u32::MAX`.
///
/// # Safety
/// `arg` must be null or point to the server's `vef_register_arg_t`, which can
/// be shorter than this crate's when the server is older. Only its `protocol`
/// field is read. All descriptor fields must be valid for `'static`.
#[must_use]
#[doc(hidden)]
pub unsafe fn register(
    arg: *const villagesql_sys::vef_register_arg_t,
    funcs: &[FuncDescriptor],
    types: &[TypeWithFuncs],
    caps: &[RequiredCapability],
    hooks: Option<LifecycleHooks>,
) -> *mut vef_registration_t {
    let needed = required_protocol(funcs, types, hooks);
    let required = if DEV_ABI { DEV_PROTOCOL } else { needed };
    // Reads only the field. A reference to the whole struct would cover fields
    // an older server's struct does not have.
    let server = (!arg.is_null()).then(|| (*arg).protocol);
    let reg = build_registration(funcs, types, caps, choose_protocol(server, required), hooks);
    if let Some(msg) = check_func_settings(funcs) {
        (*reg).error_msg = std::ffi::CString::new(msg).unwrap_or_default().into_raw();
        return reg;
    }
    if !DEV_ABI && needed > TARGET_PROTOCOL {
        let msg = format!(
            "extension uses a feature of dev protocol {needed}. Build it with the villagesql \
             crate's `dev-abi` feature"
        );
        (*reg).error_msg = std::ffi::CString::new(msg).unwrap_or_default().into_raw();
        return reg;
    }
    if let Some(server) = server {
        if server < required {
            let msg = format!(
                "extension needs VEF protocol {required}, but the server supports at most {server}"
            );
            (*reg).error_msg = std::ffi::CString::new(msg).unwrap_or_default().into_raw();
        }
    }
    reg
}

/// Free all memory allocated by [`register`].
///
/// # Safety
/// `registration` must have been returned by [`register`].
pub unsafe fn free_registration(registration: *mut vef_registration_t) {
    if registration.is_null() {
        return;
    }
    let reg = Box::from_raw(registration);
    if !reg.error_msg.is_null() {
        drop(std::ffi::CString::from_raw(reg.error_msg));
    }

    // Free functions.
    let funcs = std::slice::from_raw_parts_mut(reg.funcs, reg.func_count as usize);
    for &func_ptr in funcs.iter() {
        let func = Box::from_raw(func_ptr);
        let sig = Box::from_raw(func.signature);
        // Null for a varargs function, which has no parameter list.
        if !sig.params.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                sig.params.cast_mut(),
                sig.param_count as usize,
            )));
        }
        drop(sig);
        drop(func);
    }
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
        reg.funcs,
        reg.func_count as usize,
    )));

    // Free types.
    let types = std::slice::from_raw_parts_mut(reg.types, reg.type_count as usize);
    for &type_ptr in types.iter() {
        drop(Box::from_raw(type_ptr));
    }
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
        reg.types,
        reg.type_count as usize,
    )));

    // Free required capabilities.
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
        reg.required_capabilities.cast_mut(),
        reg.required_capability_count as usize,
    )));
    drop(reg);
}

// ── Macros ────────────────────────────────────────────────────────────────────

/// Produce a [`Type::Custom`] value for the named custom type.
///
/// ```
/// let t = villagesql::custom!("rational");   // Type::Custom pointing to b"rational\0"
/// assert_eq!(t, villagesql::custom!("rational"));
/// ```
#[macro_export]
macro_rules! custom {
    ($name:literal) => {
        $crate::Type::Custom(concat!($name, "\0").as_bytes().as_ptr() as *const ::std::ffi::c_char)
    };
}

/// Declare a `VillageSQL` extension and generate the `vef_register` /
/// `vef_unregister` C entry points.
///
/// Call this once, at the top level of your crate. Everything the extension
/// offers goes in one of its three lists. Two optional keys after them name
/// hooks for load and unload.
///
/// # Keys
///
/// | Key | Holds | Required |
/// |---|---|---|
/// | `funcs:` | [`func!`], [`agg_func!`], and [`varargs_func!`] descriptors | yes |
/// | `types:` | [`custom_type!`] and [`parameterized_type!`] descriptors | no, defaults to empty |
/// | `requires:` | preview capabilities to request from the server | no, defaults to empty |
/// | `on_init:` | a `fn()` the server calls once at load; see [Load and unload hooks](#load-and-unload-hooks) | no, but only together with `on_deinit:` |
/// | `on_deinit:` | a `fn()` the server calls once at unload | no, but only together with `on_init:` |
///
/// The extension's own name and version are not declared here. The server reads
/// both from the `manifest.json` in the packaged `.veb`.
///
/// ```no_run
/// # use villagesql::{InValue, VdfReturn};
/// # fn my_impl(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// # fn my_encode(s: &str) -> Result<Vec<u8>, String> { Ok(s.as_bytes().to_vec()) }
/// # fn my_decode(b: &[u8]) -> Result<String, String> { Ok(String::from_utf8_lossy(b).into_owned()) }
/// # fn my_compare(a: &[u8], b: &[u8]) -> std::cmp::Ordering { a.cmp(b) }
/// villagesql::extension! {
///     funcs: [
///         villagesql::func!(my_impl, "sql_name", [villagesql::Type::String] -> villagesql::Type::String),
///     ],
///     types: [
///         villagesql::custom_type!(
///             type_name: "my_type",
///             persisted_length: 8,
///             max_decode_buffer_length: 32,
///             encode: my_encode,
///             decode: my_decode,
///             compare: my_compare,
///             default: "0",
///         ),
///     ]
/// }
/// # fn main() {}
/// ```
///
/// # Requesting a preview capability
///
/// `requires:` takes a reference to each capability the extension uses. At
/// registration the server resolves every one and writes back a function table;
/// the capability's own methods then work. See the [`preview`] module.
///
/// ```no_run
/// use villagesql::preview::ping::PingCapability;
/// # use villagesql::{InValue, VdfReturn};
///
/// static PING: PingCapability = PingCapability::new();
///
/// fn ping_impl(_args: &[InValue]) -> VdfReturn {
///     match PING.ping() {
///         Some(v) => VdfReturn::int(i64::try_from(v).unwrap_or(i64::MAX)),
///         None => VdfReturn::null(),
///     }
/// }
///
/// villagesql::extension! {
///     funcs: [
///         villagesql::func!(ping_impl, "my_ping", [] -> villagesql::Type::Int),
///     ],
///     requires: [&PING],
/// }
/// # fn main() {}
/// ```
///
/// An extension that names any capability will not install unless the server was
/// started with `vsql_allow_preview_extensions=ON`. Without it, `INSTALL EXTENSION`
/// fails and nothing in the extension loads.
///
/// # Load and unload hooks
///
/// `on_init:` runs once at load (`INSTALL EXTENSION` or server start), after the
/// `requires:` capabilities are ready: the place to read config or set up shared
/// state. `on_deinit:` runs once at unload, before they go away. `on_init:` can
/// run again in the same process after an uninstall, with statics still holding
/// their old values: overwrite state there and reset it in `on_deinit:`, rather
/// than assume it starts fresh.
///
/// They come as a pair, `on_init:` first; give `on_deinit:` an empty fn if
/// there's nothing to tear down. Hooks need VEF protocol 5 (`VillageSQL`
/// 0.0.8+). A hook can't report an error: a panic is caught and printed to
/// stderr, and the extension's functions still run.
///
/// ```no_run
/// # use villagesql::{InValue, VdfReturn};
/// # fn my_impl(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// fn setup() {}
/// fn teardown() {}
/// villagesql::extension! {
///     funcs: [villagesql::func!(my_impl, "f", [] -> villagesql::Type::Int)],
///     on_init: setup,
///     on_deinit: teardown,
/// }
/// # fn main() {}
/// ```
#[macro_export]
macro_rules! extension {
    // Canonical form: funcs + types + requires.
    (
        funcs: [ $( $func_desc:expr ),* $(,)? ],
        types: [ $( $type_desc:expr ),* $(,)? ],
        requires: [ $( $cap:expr ),* $(,)? ]
        $(, $( $hooks:tt )* )?
    ) => {
        #[no_mangle]
        pub unsafe extern "C" fn vef_register(
            arg: *const $crate::sys::vef_register_arg_t,
        ) -> *mut $crate::sys::vef_registration_t {
            let funcs: &[$crate::FuncDescriptor] = &[$($func_desc),*];
            let types: ::std::vec::Vec<$crate::TypeWithFuncs> = vec![$($type_desc),*];
            let caps: &[$crate::preview::RequiredCapability] = &[$($crate::preview::Capability::request($cap)),*];
            $crate::register(arg, funcs, &types, caps, $crate::__hooks!($( $( $hooks )* )?))
        }

        #[no_mangle]
        pub unsafe extern "C" fn vef_unregister(
            _arg: *const $crate::sys::vef_unregister_arg_t,
            registration: *mut $crate::sys::vef_registration_t,
        ) {
            $crate::free_registration(registration);
        }
    };

    // funcs + types (no requires).
    (
        funcs: [ $( $func_desc:expr ),* $(,)? ],
        types: [ $( $type_desc:expr ),* $(,)? ]
        $(, $( $hooks:tt )* )?
    ) => {
        $crate::extension! {
            funcs: [ $($func_desc),* ],
            types: [ $($type_desc),* ],
            requires: []
            $(, $( $hooks )* )?
        }
    };

    // funcs + requires (no custom types).
    (
        funcs: [ $( $func_desc:expr ),* $(,)? ],
        requires: [ $( $cap:expr ),* $(,)? ]
        $(, $( $hooks:tt )* )?
    ) => {
        $crate::extension! {
            funcs: [ $($func_desc),* ],
            types: [],
            requires: [ $($cap),* ]
            $(, $( $hooks )* )?
        }
    };

    // funcs only (backward compatible).
    (
        funcs: [ $( $func_desc:expr ),* $(,)? ]
        $(, $( $hooks:tt )* )?
    ) => {
        $crate::extension! {
            funcs: [ $($func_desc),* ],
            types: [],
            requires: []
            $(, $( $hooks )* )?
        }
    };
}

/// Builds the [`FuncSettings`] for one [`func!`], [`agg_func!`], or
/// [`varargs_func!`] declaration. Internal to those macros.
#[doc(hidden)]
#[macro_export]
macro_rules! __func_settings {
    ($($key:ident: $val:expr),*) => {{
        // `allow`: when an author gives every setting, `..DEFAULT` fills
        // nothing, and clippy would warn in the author's crate.
        #[allow(clippy::needless_update)]
        let settings = $crate::FuncSettings {
            $($key: $crate::__func_setting!($key, $val),)*
            ..$crate::FuncSettings::DEFAULT
        };
        settings
    }};
}
/// The value of one [`FuncSettings`] field. A hook is a Rust function, so it gets
/// the `extern "C"` trampoline the server calls. Any other value is used as is.
/// Internal to [`__func_settings!`].
#[doc(hidden)]
#[macro_export]
macro_rules! __func_setting {
    (bind_and_check_types, $hook:expr) => {{
        unsafe extern "C" fn __vsql_bind_types(
            _ctx: *mut $crate::sys::vef_context_t,
            args: *mut $crate::sys::vef_bind_types_args_t,
            result: *mut $crate::sys::vef_bind_types_result_t,
        ) {
            $crate::dispatch_bind_types($hook, args, result);
        }
        ::core::option::Option::Some(__vsql_bind_types)
    }};
    ($key:ident, $val:expr) => {
        $val
    };
}

/// Builds the `Option<LifecycleHooks>` for [`extension!`] from its `on_init:`
/// and `on_deinit:` keys. Internal to that macro.
//
// The `compile_error!` arms have no error code, so the fences carry none.
// The correct form is the `no_run` example on `extension!`.
///
/// `on_init:` without `on_deinit:` hits the lone-hook arm:
///
/// ```compile_fail
/// # fn f(_: &[villagesql::InValue]) -> villagesql::VdfReturn { villagesql::VdfReturn::null() }
/// # fn setup() {}
/// villagesql::extension! { funcs: [villagesql::func!(f, "f", [] -> villagesql::Type::Int)], on_init: setup }
/// # fn main() {}
/// ```
///
/// Both hooks in the wrong order fall through to the catch-all:
///
/// ```compile_fail
/// # fn f(_: &[villagesql::InValue]) -> villagesql::VdfReturn { villagesql::VdfReturn::null() }
/// # fn setup() {}
/// # fn teardown() {}
/// villagesql::extension! { funcs: [villagesql::func!(f, "f", [] -> villagesql::Type::Int)], on_deinit: teardown, on_init: setup }
/// # fn main() {}
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __hooks {
    // No hooks.
    () => { ::core::option::Option::None };

    // Both hooks, in order.
    (on_init: $init:path, on_deinit: $deinit:path $(,)?) => {{
        extern "C" fn __vsql_on_init() {
            $crate::dispatch_hook(concat!(env!("CARGO_PKG_NAME"), ": on_init"), $init);
        }
        extern "C" fn __vsql_on_deinit() {
            $crate::dispatch_hook(concat!(env!("CARGO_PKG_NAME"), ": on_deinit"), $deinit);
        }
        ::core::option::Option::Some($crate::LifecycleHooks {
            on_init: __vsql_on_init,
            on_deinit: __vsql_on_deinit,
        })
    }};

    // One hook alone.
    (on_init: $init:path $(,)?) => {
        compile_error!("`on_init:` needs an `on_deinit:` after it; register one, empty if it has no work to do")
    };
    (on_deinit: $deinit:path $(,)?) => {
        compile_error!("`on_deinit:` needs an `on_init:` before it; register one, empty if it has no work to do")
    };

    // Anything else: a typo, the wrong order, or an unknown key.
    ($($other:tt)*) => {
        compile_error!(
            "extension!: expected `on_init: <fn path>, on_deinit: <fn path>` after `requires: [...]`; \
             keys go in the order funcs, types, requires, on_init, on_deinit"
        )
    };
}

/// Build a [`FuncDescriptor`] for one VDF and generate its `extern "C"` trampoline.
///
/// The first three arguments are always the same: the Rust function, the name SQL
/// will call it by, and the signature as `[params] -> return`.
///
/// ```no_run
/// # use villagesql::{InValue, PrerunArgs, PrerunResult, VdfReturn};
/// # fn shout(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// # fn reduce(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// # fn tally(_state: &mut i64, _args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// # fn my_prerun(_args: PrerunArgs, out: PrerunResult<i64>) { out.set_state(0i64); }
/// # fn my_postrun(_state: &mut i64) {}
/// let a = villagesql::func!(shout, "shout", [villagesql::Type::String] -> villagesql::Type::String);
/// let b = villagesql::func!(reduce, "reduce", [villagesql::custom!("my_type")] -> villagesql::custom!("my_type"),
///             deterministic: true);
/// // stateful, with setup and optional teardown before the automatic drop:
/// let c = villagesql::func!(tally, "tally", [] -> villagesql::Type::Int,
///             state: i64, prerun: my_prerun, postrun: my_postrun);
/// # let _ = (a, b, c);
/// ```
///
/// # Settings
///
/// Any combination of these may follow the signature, in any order. Each one
/// left out takes its default.
///
/// | Key | Meaning | Default |
/// |---|---|---|
/// | `buffer_size:` | Bytes the server first reserves for the result. `0` asks for the server default. A longer result makes the server grow the buffer and call the function again, or is an error for a `state:` function. | `0` |
/// | `deterministic:` | Whether the same arguments always give the same answer. | `false` |
/// | `max_result_length:` | Longest STRING result in characters, or BINARY result in bytes, so a stored result isn't truncated. Only for a STRING or BINARY return; needs VEF protocol 5. | `0` |
/// | `bind_and_check_types:` | Function that works out type parameters the server can't. See [below](#working-out-type-parameters). Needs VEF protocol 5. | none |
///
/// # State keys
///
/// These change the code generated for the function, so they come in a fixed
/// order, right after the signature and before any settings:
/// `state:`, then `prerun:`, then optionally `postrun:`. `prerun:` may also come
/// alone, without `state:`, to check a call before the first row.
///
/// | Key | Meaning |
/// |---|---|
/// | `state:` | Type of the value carried across every row of one statement. |
/// | `prerun:` | Function called once before the first row. With `state:` it allocates that value. Alone, it only checks the call. |
/// | `postrun:` | Function that runs teardown after the last row, before the SDK drops the state. |
///
/// Set `deterministic: true` only for a pure function. The server refuses a
/// non-deterministic VDF in a generated column or a `CHECK` constraint, so the flag
/// decides where the function may be used.
///
/// Prefer computing `buffer_size` from the data rather than writing a round number.
/// Too small a buffer still works, but a row whose result doesn't fit runs the
/// function twice. A `state:` function can't run twice, so its result must fit:
/// size its buffer in prerun with [`PrerunResult::request_buffer_size`].
///
/// # Carrying state across a statement
///
/// `state:` needs `prerun:` which creates the state. Together they change the row
/// function's signature from `fn(&[InValue]) -> VdfReturn` to
/// `fn(&mut T, &[InValue]) -> VdfReturn`.
///
/// The server calls the prerun function once, before the first row. It allocates the
/// state and hands it over with [`PrerunResult::set_state`]. Every row then borrows
/// that value, and the SDK drops it after the last row of the statement. You do not
/// free it yourself.
///
/// Prerun is also where you reject bad calls, with [`PrerunResult::error`], and where
/// you can size the result buffer from the actual arguments, with
/// [`PrerunResult::request_buffer_size`].
///
/// `postrun:` names an optional `fn(&mut T)` or
/// `fn(&mut T) -> Result<(), String>` that the SDK calls once after the last
/// row, before it drops the state. Use it for teardown that has to happen while the
/// state is still borrowable. It runs ahead of the drop; it does not replace it.
/// An `Err` doesn't fail the statement, which has already finished: the server
/// writes the message to its error log. Servers older than VEF protocol 5
/// discard it.
///
/// ```no_run
/// // Counts how many rows this statement has processed.
/// fn setup(_args: villagesql::PrerunArgs, out: villagesql::PrerunResult<i64>) {
///     out.set_state(0i64);
/// }
///
/// fn call_index(state: &mut i64, _args: &[villagesql::InValue]) -> villagesql::VdfReturn {
///     *state += 1;
///     villagesql::VdfReturn::int(*state)
/// }
///
/// let d = villagesql::func!(call_index, "call_index", [] -> villagesql::Type::Int,
///     state: i64, prerun: setup);
/// # let _ = d;
/// ```
///
/// # Checking a call before the first row
///
/// `prerun:` without `state:` names a `fn(PrerunArgs, PrerunResult<()>)`. It runs
/// once before the first row and can reject the call with
/// [`PrerunResult::error`] or size the result buffer with
/// [`PrerunResult::request_buffer_size`]. The row function keeps its stateless
/// signature, and a result too long for the buffer still grows it.
///
/// ```no_run
/// # use villagesql::{InValue, PrerunArgs, PrerunResult, VdfReturn};
/// # fn repeat(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// fn check_repeat(args: PrerunArgs, out: PrerunResult<()>) {
///     if args.is_const_null(1) {
///         out.error("repeat: the count can't be NULL");
///     }
/// }
///
/// let e = villagesql::func!(repeat, "repeat",
///     [villagesql::Type::String, villagesql::Type::Int] -> villagesql::Type::String,
///     prerun: check_repeat);
/// # let _ = e;
/// ```
///
/// # Working out type parameters
///
/// When a function returns a [`parameterized_type!`], the server copies the
/// parameters from an argument of the same type, and rejects arguments whose
/// parameters differ. If that isn't right for your function, name a
/// `fn(BindArgs, BindResult)` with `bind_and_check_types:`. It replaces those
/// rules: it reads the arguments from [`BindArgs`] and writes the answer to
/// [`BindResult`].
///
/// ```no_run
/// # use villagesql::{BindArgs, BindResult, InValue, Params, TypeParameters, VdfReturn};
/// # struct VecParams { dimension: usize }
/// # impl TypeParameters for VecParams {
/// #     fn parse(p: Params<'_>) -> Self {
/// #         Self { dimension: p.get("dimension").and_then(|d| d.parse().ok()).unwrap_or(0) }
/// #     }
/// #     fn to_strings(&self) -> Vec<(String, String)> {
/// #         vec![("dimension".to_string(), self.dimension.to_string())]
/// #     }
/// # }
/// # fn concat(_args: &[InValue]) -> VdfReturn { VdfReturn::null() }
/// // vec(M) joined to vec(N) is a vec(M+N).
/// fn concat_types(args: BindArgs, mut out: BindResult) {
///     let params = |i| args.at(i)?.params::<VecParams>();
///     match (params(0), params(1)) {
///         (Some(a), Some(b)) => out.set_return(&VecParams { dimension: a.dimension + b.dimension }),
///         _ => out.error("vec_concat needs two vectors"),
///     }
/// }
///
/// let d = villagesql::func!(concat, "vec_concat",
///     [villagesql::custom!("vec"), villagesql::custom!("vec")] -> villagesql::custom!("vec"),
///     deterministic: true, bind_and_check_types: concat_types);
/// # let _ = d;
/// ```
///
/// The hook runs while the server resolves the statement, before prerun and
/// before any row. It sees types and constant strings, never row values. In a
/// prepared statement it runs at every `EXECUTE`, once each `?` has a value.
///
/// A string literal such as `'[1,2]'` has no parameters yet. To accept one, read
/// it with [`BindArg::const_str`] and report its parameters with
/// [`BindResult::set_arg`]. See `tests/sdk_coverage` for a hook that does.
///
/// See `examples/vsql_call_index` for the complete crate.
#[macro_export]
macro_rules! func {
    // Forms are tried top to bottom, and each one's key list would also match
    // the keys that pick a more specific form. So the most specific comes first:
    // state + prerun + postrun, then state + prerun, then prerun only, then
    // plain (last).

    // Prerun and author postrun: state with custom teardown that runs before
    // the automatic drop. `postrun:` names a fn(&mut State), optionally
    // returning Result<(), String>.
    ($impl_fn:ident, $sql_name:literal, [$($param:expr),* $(,)?] -> $ret:expr,
     state: $state:ty, prerun: $prerun:ident, postrun: $postrun:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf_with_state::<$state>($impl_fn, args, result);
            }
            unsafe extern "C" fn [< __vsql_prerun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_prerun::<$state>($prerun, ctx, args, result);
            }
            unsafe extern "C" fn [< __vsql_postrun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_postrun_args_t,
                result: *mut $crate::sys::vef_postrun_result_t,
            ) {
                $crate::dispatch_postrun_with_hook::<$state, _>($postrun, ctx, args, result);
            }
            static [< __VSQL_PARAMS_ $impl_fn:upper >]: &[$crate::Type] = &[$($param),*];
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_PARAMS_ $impl_fn:upper >],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: false,
                prerun: Some([< __vsql_prerun_ $impl_fn >]),
                postrun: Some([< __vsql_postrun_ $impl_fn >]),
                clear: None,
                accumulate: None,
            }
        }
    }};

    // Prerun form: a function that owns per-statement state (setup in prerun,
    // auto-freed after the last row). `state:` names the state type. `prerun:`
    // names the setup fn.
    ($impl_fn:ident, $sql_name:literal, [$($param:expr),* $(,)?] -> $ret:expr,
     state: $state:ty, prerun: $prerun:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            // row trampoline borrows the state.
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf_with_state::<$state>($impl_fn, args, result);
            }
            // prerun trampoline
            unsafe extern "C" fn [< __vsql_prerun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_prerun::<$state>($prerun, ctx, args, result);
            }
            // postrun trampoline. auto-drops the state.
            unsafe extern "C" fn [< __vsql_postrun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_postrun_args_t,
                result: *mut $crate::sys::vef_postrun_result_t,
            ) {
                $crate::dispatch_postrun::<$state>(ctx, args, result);
            }
            static [< __VSQL_PARAMS_ $impl_fn:upper >]: &[$crate::Type] = &[$($param),*];
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_PARAMS_ $impl_fn:upper >],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: false,
                prerun: Some([< __vsql_prerun_ $impl_fn >]),
                postrun: Some([< __vsql_postrun_ $impl_fn >]),
                clear: None,
                accumulate: None,
            }
        }
    }};

    // Prerun only: validation (+ optional buffer sizing), no state. The row
    // function stays stateless, so an oversize result still grows the buffer.
    ($impl_fn:ident, $sql_name:literal, [$($param:expr),* $(,)?] -> $ret:expr,
     prerun: $prerun:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf($impl_fn, args, result);
            }
            unsafe extern "C" fn [< __vsql_prerun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_prerun::<()>($prerun, ctx, args, result);
            }
            static [< __VSQL_PARAMS_ $impl_fn:upper >]: &[$crate::Type] = &[$($param),*];
            let settings = $crate::__func_settings!($($key: $val), *);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_PARAMS_ $impl_fn:upper >],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: false,
                prerun: Some([< __vsql_prerun_ $impl_fn >]),
                postrun: None,
                clear: None,
                accumulate: None,
            }
        }
     }};

    // Plain form: no per-statement state. Must stay LAST: its key list would
    // also match `state: T, prerun: f` or `prerun: f`, so the forms above must
    //get the first chance. Any combination of setting keys works; each one left
    // out takes its value from `FuncSettings::DEFAULT`.
    ($impl_fn:ident, $sql_name:literal, [$($param:expr),* $(,)?] -> $ret:expr
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf($impl_fn, args, result);
            }
            static [< __VSQL_PARAMS_ $impl_fn:upper >]: &[$crate::Type] = &[$($param),*];
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_PARAMS_ $impl_fn:upper >],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            }
        }
    }};
}

/// Declare an aggregate SQL function, in the shape of `SUM` or `COUNT`.
///
/// An aggregate is written as three functions over one accumulator, rather than the
/// single row function [`func!`] takes.
///
/// | Part | Signature | When the server calls it |
/// |---|---|---|
/// | the first argument | `fn(&State) -> VdfReturn` | once per group, after the last row |
/// | `clear:` | `fn(&mut State)` | at the start of each group |
/// | `accumulate:` | `fn(&mut State, &[InValue])` | once per row |
/// | `state:` | a type implementing [`Default`] | allocated before the first row, dropped after the last |
///
/// The accumulator starts at `State::default()`. `clear:` still has to reset it,
/// because one statement can produce many groups and the same accumulator is reused
/// for each.
///
/// ```no_run
/// # use villagesql::{InValue, VdfReturn};
/// #[derive(Default)]
/// struct SumState { total: i64 }
///
/// fn my_sum_clear(state: &mut SumState) { state.total = 0; }
///
/// fn my_sum_acc(state: &mut SumState, args: &[InValue]) {
///     if let Some(InValue::Int(n)) = args.first() { state.total += *n; }
/// }
///
/// fn my_sum_result(state: &SumState) -> VdfReturn { VdfReturn::int(state.total) }
///
/// let d = villagesql::agg_func!(my_sum_result, "my_sum", [villagesql::Type::Int] -> villagesql::Type::Int,
///     state: SumState, clear: my_sum_clear, accumulate: my_sum_acc);
/// # let _ = d;
/// ```
///
/// Any combination of `buffer_size:`, `deterministic:`, `max_result_length:`, and
/// `bind_and_check_types:` may follow, meaning the same as in [`func!`]:
///
/// ```no_run
/// # use villagesql::{InValue, VdfReturn};
/// # #[derive(Default)]
/// # struct SumState { total: i64 }
/// # fn my_sum_clear(state: &mut SumState) { state.total = 0; }
/// # fn my_sum_acc(state: &mut SumState, args: &[InValue]) {
/// #     if let Some(InValue::Int(n)) = args.first() { state.total += *n; }
/// # }
/// # fn my_sum_result(state: &SumState) -> VdfReturn { VdfReturn::int(state.total) }
/// let d = villagesql::agg_func!(my_sum_result, "my_sum", [villagesql::Type::Int] -> villagesql::Type::Int,
///     state: SumState, clear: my_sum_clear, accumulate: my_sum_acc,
///     buffer_size: 64, deterministic: true);
/// # let _ = d;
/// ```
///
/// See `examples/vsql_agg_sum` for the complete crate.
#[macro_export]
macro_rules! agg_func {
    // The only form: an aggregate always has state, clear and accumulate. Any
    // combination of setting keys may follow; each one left out takes its
    // value from `FuncSettings::DEFAULT`.
    ($result_fn:ident, $sql_name:literal, [$($param:expr),* $(,)?] -> $ret:expr,
     state: $state:ty, clear: $clear:ident, accumulate: $accum:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            // result trampoline: occupies the `vdf` slot. Called once per group.
            unsafe extern "C" fn [< __vsql_trampoline_ $result_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_agg_result::<$state>($result_fn, args, result);
            }
            // prerun trampoline: allocates State::default().
            unsafe extern "C" fn [< __vsql_agg_prerun_ $result_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_agg_prerun::<$state>(args, result);
            }
            // postrun trampoline: drops the state.
            unsafe extern "C" fn [< __vsql_postrun_ $result_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_postrun_args_t,
                result: *mut $crate::sys::vef_postrun_result_t,
            ) {
                $crate::dispatch_agg_postrun::<$state>(ctx, args, result);
            }
            // clear trampoline: note the ABI has no result param here.
            unsafe extern "C" fn [< __vsql_clear_ $result_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
            ) {
                $crate::dispatch_clear::<$state>($clear, args);
            }
            // accumulate trampoline: the server pre-sets VALUE. The SDK writes
            // `result` only to fail a row whose arguments can't be read.
            unsafe extern "C" fn [< __vsql_accumulate_ $result_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_accumulate::<$state>($accum, args, result);
            }
            static [< __VSQL_PARAMS_ $result_fn:upper >]: &[$crate::Type] = &[$($param),*];
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_PARAMS_ $result_fn:upper >],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $result_fn >],
                settings,
                varargs: false,
                prerun: Some([< __vsql_agg_prerun_ $result_fn >]),
                postrun: Some([< __vsql_postrun_ $result_fn >]),
                clear: Some([< __vsql_clear_ $result_fn >]),
                accumulate: Some([< __vsql_accumulate_ $result_fn >]),
            }
        }
    }};
}

/// Declare a VDF that accepts any number of arguments. The parameter list is
/// written as `[..]`.
///
/// **The server checks nothing about the arguments.** It does not check how many
/// there are and it does not check their types, because a varargs function declares
/// no signature to check against. Whatever SQL passes arrives in the slice. If the
/// function needs a minimum count, or strings rather than integers, check it in
/// `prerun:` or in a `bind_and_check_types:` hook.
///
/// With no signature, a string literal meant as a custom type stays a string. A
/// `bind_and_check_types:` hook can name its type with
/// [`BindResult::set_arg_with_type`].
///
/// # Forms
///
/// | Form | Use it when |
/// |---|---|
/// | `prerun:` and `state:` | The function validates its arguments and carries a value across the statement's rows |
/// | `prerun:` alone | The function validates its arguments but keeps nothing between rows |
/// | Neither | The function accepts whatever it is given |
///
/// Any form may end with any combination of `buffer_size:`, `deterministic:`,
/// `max_result_length:`, and `bind_and_check_types:`, meaning the same as in
/// [`func!`].
///
/// With `state:`, the row function takes `fn(&mut T, &[InValue]) -> VdfReturn`.
/// Without it, `fn(&[InValue]) -> VdfReturn`. A `state:` form may also name
/// `postrun:`, which means the same as it does in [`func!`].
///
/// # Validating in prerun
///
/// [`PrerunArgs`] reports the count and the type of each argument, and
/// [`PrerunResult::error`] rejects the call before any row runs. Prerun is also where
/// the result buffer can be sized from the actual argument count.
///
/// ```no_run
/// # use villagesql::{InValue, VdfReturn};
/// # #[derive(Default)]
/// # struct JoinState { calls: i64 }
/// # fn str_join(state: &mut JoinState, _args: &[InValue]) -> VdfReturn {
/// #     state.calls += 1;
/// #     VdfReturn::string("")
/// # }
/// fn str_join_prerun(args: villagesql::PrerunArgs, mut out: villagesql::PrerunResult<JoinState>) {
///     if args.is_empty() {
///         out.error("str_join requires at least one argument");
///         return;
///     }
///     for i in 0..args.len() {
///         if !args.type_at(i).is_some_and(|t| t.is_str()) {
///             out.error("str_join: every argument must be a string");
///             return;
///         }
///     }
///     out.request_buffer_size(32 + args.len() * 64);
///     out.set_state(JoinState::default());
/// }
///
/// let d = villagesql::varargs_func!(str_join, "str_join", [..] -> villagesql::Type::String,
///     state: JoinState, prerun: str_join_prerun);
/// # let _ = d;
/// ```
///
/// See `examples/vsql_varargs` for the complete crate.
#[macro_export]
macro_rules! varargs_func {
    // Forms are tried top to bottom, and each one's key list would also match
    // the keys that pick a more specific form. So the most specific comes first:
    // state + postrun, then state, then prerun only, then bare (last).

    // State and author postrun.
    ($impl_fn:ident, $sql_name:literal, [..] -> $ret:expr,
     state: $state:ty, prerun: $prerun:ident, postrun: $postrun:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf_with_state::<$state>($impl_fn, args, result);
            }
            unsafe extern "C" fn [< __vsql_prerun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_prerun::<$state>($prerun, ctx, args, result);
            }
            unsafe extern "C" fn [< __vsql_postrun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_postrun_args_t,
                result: *mut $crate::sys::vef_postrun_result_t,
            ) {
                $crate::dispatch_postrun_with_hook::<$state, _>($postrun, ctx, args, result);
            }
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: &[],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: true,
                prerun: Some([< __vsql_prerun_ $impl_fn >]),
                postrun: Some([< __vsql_postrun_ $impl_fn >]),
                clear: None,
                accumulate: None,
            }
        }
    }};

    // State: prerun validates and sets up state; auto-dropped after the last row.
    ($impl_fn:ident, $sql_name:literal, [..] -> $ret:expr,
     state: $state:ty, prerun: $prerun:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            // row trampoline borrows the state.
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf_with_state::<$state>($impl_fn, args, result);
            }
            // prerun trampoline: validates arg count/types, sets up state.
            unsafe extern "C" fn [< __vsql_prerun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_prerun::<$state>($prerun, ctx, args, result);
            }
            // postrun trampoline: auto-drops the state.
            unsafe extern "C" fn [< __vsql_postrun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_postrun_args_t,
                result: *mut $crate::sys::vef_postrun_result_t,
            ) {
                $crate::dispatch_postrun::<$state>(ctx, args, result);
            }
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: &[],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: true,
                prerun: Some([< __vsql_prerun_ $impl_fn >]),
                postrun: Some([< __vsql_postrun_ $impl_fn >]),
                clear: None,
                accumulate: None,
            }
        }
    }};

    // Prerun only: validation (+ optional buffer sizing), no state.
    ($impl_fn:ident, $sql_name:literal, [..] -> $ret:expr,
     prerun: $prerun:ident
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            // row trampoline: STATELESS. dispatch_vdf, not _with_state.
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf($impl_fn, args, result);
            }
            // prerun trampoline: validates only. State type is (). Nothing stored.
            unsafe extern "C" fn [< __vsql_prerun_ $impl_fn >](
                ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_prerun_args_t,
                result: *mut $crate::sys::vef_prerun_result_t,
            ) {
                $crate::dispatch_prerun::<()>($prerun, ctx, args, result);
            }
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: &[],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: true,
                prerun: Some([< __vsql_prerun_ $impl_fn >]),
                postrun: None,
                clear: None,
                accumulate: None,
            }
        }
    }};

    // Bare: no prerun, no state, no validation. Must stay LAST.
    ($impl_fn:ident, $sql_name:literal, [..] -> $ret:expr
     $(, $key:ident: $val:expr)* $(,)?) => {{
        $crate::paste::paste! {
            unsafe extern "C" fn [< __vsql_trampoline_ $impl_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf($impl_fn, args, result);
            }
            let settings = $crate::__func_settings!($($key: $val),*);
            $crate::FuncDescriptor {
                sql_name: concat!($sql_name, "\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: &[],
                returns: $ret,
                trampoline: [< __vsql_trampoline_ $impl_fn >],
                settings,
                varargs: true,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            }
        }
    }};
}

/// Internal: emits the four shared VDFs (`from_string`/`to_string`/`compare`/`hash`)
/// for a custom type and evaluates to a `Vec<FuncDescriptor>` registering them.
/// Not part of the public API — called by `custom_type!` and `parameterized_type!`.
#[macro_export]
#[doc(hidden)]
macro_rules! __vsql_type_vdfs {
    (
        type_name: $type_name:literal,
        encode: $enc_fn:ident,
        decode: $dec_fn:ident,
        compare: $cmp_fn:ident
        $(, from_binary: $fb_fn:ident)?
        $(, to_binary: $tb_fn:ident)?
        $(, hash: $hash_fn:ident)?
        $(, intrinsic_default_fn: $default_fn:ident)?
        $(,)?
    ) => {{
        $crate::paste::paste! {
            // TYPE::from_string(STRING) -> CUSTOM
            fn [< __vsql_from_string_vdf_ $enc_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match args.get(0) {
                    // An `Err` is a bad value; see dispatch_from_string_typed.
                    Some($crate::InValue::String(s)) => match $enc_fn(s) {
                        Ok(bytes) => $crate::VdfReturn::Custom(bytes),
                        Err(e) => $crate::VdfReturn::warning(e),
                    },
                    Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                    _ => $crate::VdfReturn::error(
                        concat!($type_name, "::from_string: expected STRING argument"),
                    ),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_from_string_ $enc_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_from_string([< __vsql_from_string_vdf_ $enc_fn >], args, result);
            }
            static [< __VSQL_FROM_STRING_PARAMS_ $enc_fn:upper >]: &[$crate::Type] =
                &[$crate::Type::String];

            // TYPE::to_string(CUSTOM) -> STRING
            fn [< __vsql_to_string_vdf_ $dec_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match args.get(0) {
                    Some($crate::InValue::Custom(b)) => match $dec_fn(b) {
                        Ok(s) => $crate::VdfReturn::String(s),
                        Err(e) => $crate::VdfReturn::error(e),
                    },
                    Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                    _ => $crate::VdfReturn::error(
                        concat!($type_name, "::to_string: expected CUSTOM argument"),
                    ),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_to_string_ $dec_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf([< __vsql_to_string_vdf_ $dec_fn >], args, result);
            }
            static [< __VSQL_TO_STRING_PARAMS_ $dec_fn:upper >]: &[$crate::Type] =
                &[$crate::custom!($type_name)];

            // TYPE::compare(CUSTOM, CUSTOM) -> INT
            fn [< __vsql_compare_vdf_ $cmp_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match (args.get(0), args.get(1)) {
                    (Some($crate::InValue::Custom(a)), Some($crate::InValue::Custom(b))) => {
                        $crate::VdfReturn::Int(match $cmp_fn(a, b) {
                            ::std::cmp::Ordering::Less => -1,
                            ::std::cmp::Ordering::Equal => 0,
                            ::std::cmp::Ordering::Greater => 1,
                        })
                    }
                    _ => $crate::VdfReturn::null(),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_compare_ $cmp_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf([< __vsql_compare_vdf_ $cmp_fn >], args, result);
            }
            static [< __VSQL_COMPARE_PARAMS_ $cmp_fn:upper >]: &[$crate::Type] = &[
                $crate::custom!($type_name),
                $crate::custom!($type_name),
            ];

            // TYPE::from_binary(BINARY) -> CUSTOM (optional)
            $(
                fn [< __vsql_from_binary_vdf_ $fb_fn >](
                    args: &[$crate::InValue],
                ) -> $crate::VdfReturn {
                    match args.get(0) {
                        // An `Err` is a bad value.
                        Some($crate::InValue::Binary(b)) => match $fb_fn(b) {
                            Ok(bytes) => $crate::VdfReturn::Custom(bytes),
                            Err(e) => $crate::VdfReturn::warning(e),
                        },
                        Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                        _ => $crate::VdfReturn::error(
                            concat!($type_name, "::from_binary: expected BINARY argument"),
                        ),
                    }
                }
                unsafe extern "C" fn [< __vsql_trampoline_from_binary_ $fb_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_vdf([< __vsql_from_binary_vdf_ $fb_fn >], args, result);
                }
                static [< __VSQL_FROM_BINARY_PARAMS_ $fb_fn:upper >]: &[$crate::Type] =
                    &[$crate::Type::Binary];
            )?

            // TYPE::to_binary(CUSTOM) -> BINARY (optional)
            $(
                fn [< __vsql_to_binary_vdf_ $tb_fn >](
                    args: &[$crate::InValue],
                ) -> $crate::VdfReturn {
                    match args.get(0) {
                        Some($crate::InValue::Custom(b)) => match $tb_fn(b) {
                            Ok(bytes) => $crate::VdfReturn::Binary(bytes),
                            Err(e) => $crate::VdfReturn::error(e),
                        },
                        Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                        _ => $crate::VdfReturn::error(
                            concat!($type_name, "::to_binary: expected CUSTOM argument"),
                        ),
                    }
                }
                unsafe extern "C" fn [< __vsql_trampoline_to_binary_ $tb_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_vdf([< __vsql_to_binary_vdf_ $tb_fn >], args, result);
                }
                static [< __VSQL_TO_BINARY_PARAMS_ $tb_fn:upper >]: &[$crate::Type] =
                    &[$crate::custom!($type_name)];
            )?

            // TYPE::hash(CUSTOM) -> INT (optional)
            $(
                fn [< __vsql_hash_vdf_ $hash_fn >](
                    args: &[$crate::InValue],
                ) -> $crate::VdfReturn {
                    match args.get(0) {
                        Some($crate::InValue::Custom(b)) => {
                            $crate::VdfReturn::Int($hash_fn(b) as i64)
                        }
                        Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                        _ => $crate::VdfReturn::error(
                            concat!($type_name, "::hash: expected CUSTOM argument"),
                        ),
                    }
                }
                unsafe extern "C" fn [< __vsql_trampoline_hash_ $hash_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_vdf([< __vsql_hash_vdf_ $hash_fn >], args, result);
                }
                static [< __VSQL_HASH_PARAMS_ $hash_fn:upper >]: &[$crate::Type] =
                    &[$crate::custom!($type_name)];
            )?

            // TYPE::intrinsic_default() -> STRING (optional)
            $(
                unsafe extern "C" fn [< __vsql_trampoline_intrinsic_default_ $default_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_intrinsic_default($default_fn, args, result);
                }
                static [< __VSQL_INTRINSIC_DEFAULT_PARAMS_ $default_fn:upper >]: &[$crate::Type] = &[];
            )?

            // Register them, evaluate to the Vec
            #[allow(unused_mut)]
            let mut __embedded: ::std::vec::Vec<$crate::FuncDescriptor> =
                ::std::vec::Vec::new();
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::from_string\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_FROM_STRING_PARAMS_ $enc_fn:upper >],
                returns: $crate::custom!($type_name),
                trampoline: [< __vsql_trampoline_from_string_ $enc_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::to_string\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_TO_STRING_PARAMS_ $dec_fn:upper >],
                returns: $crate::Type::String,
                trampoline: [< __vsql_trampoline_to_string_ $dec_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::compare\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_COMPARE_PARAMS_ $cmp_fn:upper >],
                returns: $crate::Type::Int,
                trampoline: [< __vsql_trampoline_compare_ $cmp_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::from_binary\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_FROM_BINARY_PARAMS_ $fb_fn:upper >],
                    returns: $crate::custom!($type_name),
                    trampoline: [< __vsql_trampoline_from_binary_ $fb_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::to_binary\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_TO_BINARY_PARAMS_ $tb_fn:upper >],
                    returns: $crate::Type::Binary,
                    trampoline: [< __vsql_trampoline_to_binary_ $tb_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::hash\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_HASH_PARAMS_ $hash_fn:upper >],
                    returns: $crate::Type::Int,
                    trampoline: [< __vsql_trampoline_hash_ $hash_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::intrinsic_default\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_INTRINSIC_DEFAULT_PARAMS_ $default_fn:upper >],
                    returns: $crate::Type::String,
                    trampoline: [< __vsql_trampoline_intrinsic_default_ $default_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            __embedded
        }
    }};
}

/// Internal: like `__vsql_type_vdfs!` but for parameterized types with a typed
/// params struct `P`. `to_string`/`compare`/`hash` receive `&P` from a per-type
/// `TypeParamsCache<P>` (defined here). `from_string` stays untyped (no params
/// on its STRING input). Not part of the public API.
#[macro_export]
#[doc(hidden)]
macro_rules! __vsql_type_vdfs_typed {
    (
        type_name: $type_name:literal,
        encode: $enc_fn:ident,
        decode: $dec_fn:ident,
        compare: $cmp_fn:ident,
        int_to_params: $i2p_fn:ident,
        resolve_params: $rp_fn:ident,
        max_decode_buffer_length: $max_dec:expr,
        params_type: $p_ty:ty
        $(, from_binary: $fb_fn:ident)?
        $(, to_binary: $tb_fn:ident)?
        $(, hash: $hash_fn:ident)?
        $(, intrinsic_default_fn: $default_fn:ident)?
        $(,)?
    ) => {{
        $crate::paste::paste! {
            // Per-type params cache: parses P once per distinct params string
            static [< __VSQL_PARAMS_CACHE_$dec_fn:upper >]:
                $crate::TypeParamsCache<$p_ty> = $crate::TypeParamsCache::new();

            // TYPE::from_string(STRING) -> CUSTOM (typed; may infer params)
            unsafe extern "C" fn [< __vsql_trampoline_from_string_ $enc_fn >] (
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_from_string_typed(
                    $enc_fn, <$p_ty as $crate::TypeParameters>::parse, <$p_ty as $crate::TypeParameters>::to_strings, args, result
                );
            }
            static [< __VSQL_FROM_STRING_PARAMS_ $enc_fn:upper >]: &[$crate::Type] =
                &[$crate::Type::String];

            // TYPE::from_binary(BINARY) -> CUSTOM (typed; may infer params; optional)
            $(
                unsafe extern "C" fn [< __vsql_trampoline_from_binary_ $fb_fn >] (
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_from_binary_typed(
                        $fb_fn, <$p_ty as $crate::TypeParameters>::parse, <$p_ty as $crate::TypeParameters>::to_strings, args, result
                    );
                }
                static [< __VSQL_FROM_BINARY_PARAMS_ $fb_fn:upper >]: &[$crate::Type] =
                    &[$crate::Type::Binary];
            )?

            // TYPE::to_string(CUSTOM) -> STRING (typed)
            fn [< __vsql_to_string_vdf_ $dec_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match args.get(0) {
                    Some($crate::InValue::CustomWithParams{ bytes: b, params: tp }) => {
                        let p = [< __VSQL_PARAMS_CACHE_ $dec_fn:upper >].get(*tp, <$p_ty as $crate::TypeParameters>::parse);
                        match $dec_fn(b, p) {
                            Ok(s) => $crate::VdfReturn::String(s),
                            Err(e) => $crate::VdfReturn::error(e),
                        }
                    }
                    Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                    _ => $crate::VdfReturn::error(
                        concat!($type_name, "::to_string: expected CUSTOM argument"),
                    ),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_to_string_ $dec_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf([< __vsql_to_string_vdf_ $dec_fn >], args, result);
            }
            static [< __VSQL_TO_STRING_PARAMS_ $dec_fn:upper >]: &[$crate::Type] =
                &[$crate::custom!($type_name)];

            // TYPE::to_binary(CUSTOM) -> BINARY (typed; optional)
            $(
                fn [< __vsql_to_binary_vdf_ $tb_fn >](
                    args: &[$crate::InValue],
                ) -> $crate::VdfReturn {
                    match args.get(0) {
                        Some($crate::InValue::CustomWithParams{ bytes: b, params: tp }) => {
                            let p = [< __VSQL_PARAMS_CACHE_ $dec_fn:upper >].get(*tp, <$p_ty as $crate::TypeParameters>::parse);
                            match $tb_fn(b, p) {
                                Ok(bytes) => $crate::VdfReturn::Binary(bytes),
                                Err(e) => $crate::VdfReturn::error(e),
                            }
                        }
                        Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                        _ => $crate::VdfReturn::error(
                            concat!($type_name, "::to_binary: expected CUSTOM argument"),
                        ),
                    }
                }
                unsafe extern "C" fn [< __vsql_trampoline_to_binary_ $tb_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_vdf([< __vsql_to_binary_vdf_ $tb_fn >], args, result);
                }
                static [< __VSQL_TO_BINARY_PARAMS_ $tb_fn:upper >]: &[$crate::Type] =
                    &[$crate::custom!($type_name)];
            )?

            // TYPE::compare(CUSTOM, CUSTOM) -> INT (typed)
            fn [< __vsql_compare_vdf_ $cmp_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match (args.get(0), args.get(1)) {
                    (
                        Some($crate::InValue::CustomWithParams{ bytes: a, params: tp }),
                        Some($crate::InValue::CustomWithParams{ bytes: b, .. }),
                    ) => {
                        let p = [< __VSQL_PARAMS_CACHE_ $dec_fn:upper >].get(*tp, <$p_ty as $crate::TypeParameters>::parse);
                        $crate::VdfReturn::Int(match $cmp_fn(a, b, p) {
                            ::std::cmp::Ordering::Less => -1,
                            ::std::cmp::Ordering::Equal => 0,
                            ::std::cmp::Ordering::Greater => 1,
                        })
                    }
                    _ => $crate::VdfReturn::null(),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_compare_ $cmp_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_vdf([< __vsql_compare_vdf_ $cmp_fn >], args, result);
            }
            static [< __VSQL_COMPARE_PARAMS_ $cmp_fn:upper >]: &[$crate::Type] = &[
                $crate::custom!($type_name),
                $crate::custom!($type_name),
            ];

            // TYPE::hash(CUSTOM) -> INT (optional, typed)
            $(
                fn [< __vsql_hash_vdf_ $hash_fn >](
                    args: &[$crate::InValue],
                ) -> $crate::VdfReturn {
                    match args.get(0) {
                        Some($crate::InValue::CustomWithParams{ bytes: b, params: tp }) => {
                            let p = [< __VSQL_PARAMS_CACHE_ $dec_fn:upper >].get(*tp, <$p_ty as $crate::TypeParameters>::parse);
                            $crate::VdfReturn::Int($hash_fn(b, p) as i64)
                        }
                        Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                        _ => $crate::VdfReturn::error(
                            concat!($type_name, "::hash: expected CUSTOM argument"),
                        ),
                    }
                }
                unsafe extern "C" fn [< __vsql_trampoline_hash_ $hash_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_vdf([< __vsql_hash_vdf_ $hash_fn >], args, result);
                }
                static [< __VSQL_HASH_PARAMS_ $hash_fn:upper >]: &[$crate::Type] =
                    &[$crate::custom!($type_name)];
            )?

            // TYPE::int_to_params(INT) -> STRING
            fn [< __vsql_int_to_params_vdf_ $i2p_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match args.get(0) {
                    Some($crate::InValue::Int(n)) => match $i2p_fn(*n) {
                        Ok(s) => $crate::VdfReturn::String(s),
                        Err(e) => $crate::VdfReturn::error(e),
                    },
                    Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                    _ => $crate::VdfReturn::error(
                        concat!($type_name, "::int_to_params: expected INT argument"),
                    ),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_int_to_params_ $i2p_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_params_vdf([< __vsql_int_to_params_vdf_ $i2p_fn >], args, result);
            }
            static [< __VSQL_INT_TO_PARAMS_PARAMS_ $i2p_fn:upper >]: &[$crate::Type] =
                &[$crate::Type::Int];

            // TYPE::resolve_params(STRING) -> STRING
            fn [< __vsql_resolve_params_vdf_ $rp_fn >](
                args: &[$crate::InValue],
            ) -> $crate::VdfReturn {
                match args.get(0) {
                    Some($crate::InValue::String(s)) => {
                        match $rp_fn($crate::Params::parse(s)) {
                            Ok(resolved) => $crate::VdfReturn::String(resolved.to_wire_string()),
                            Err(e) => $crate::VdfReturn::error(e),
                        }
                    }
                    Some($crate::InValue::Null) | None => $crate::VdfReturn::null(),
                    _ => $crate::VdfReturn::error(
                        concat!($type_name, "::resolve_params: expected STRING argument"),
                    ),
                }
            }
            unsafe extern "C" fn [< __vsql_trampoline_resolve_params_ $rp_fn >](
                _ctx: *mut $crate::sys::vef_context_t,
                args: *mut $crate::sys::vef_vdf_args_t,
                result: *mut $crate::sys::vef_vdf_result_t,
            ) {
                $crate::dispatch_params_vdf([< __vsql_resolve_params_vdf_ $rp_fn >], args, result);
            }
            static [< __VSQL_RESOLVE_PARAMS_PARAMS_ $rp_fn:upper >]: &[$crate::Type] =
                &[$crate::Type::String];

            // TYPE::intrinsic_default() -> STRING (optional)
            $(
                unsafe extern "C" fn [< __vsql_trampoline_intrinsic_default_ $default_fn >](
                    _ctx: *mut $crate::sys::vef_context_t,
                    args: *mut $crate::sys::vef_vdf_args_t,
                    result: *mut $crate::sys::vef_vdf_result_t,
                ) {
                    $crate::dispatch_intrinsic_default_typed($default_fn, <$p_ty as $crate::TypeParameters>::parse, args, result);
                }
                static [< __VSQL_INTRINSIC_DEFAULT_PARAMS_ $default_fn:upper >]: &[$crate::Type] = &[];
            )?

            // Register them, evaluate to the Vec
            #[allow(unused_mut)]
            let mut __embedded: ::std::vec::Vec<$crate::FuncDescriptor> =
                ::std::vec::Vec::new();
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::from_string\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_FROM_STRING_PARAMS_ $enc_fn:upper >],
                returns: $crate::custom!($type_name),
                trampoline: [< __vsql_trampoline_from_string_ $enc_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::from_binary\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_FROM_BINARY_PARAMS_ $fb_fn:upper >],
                    returns: $crate::custom!($type_name),
                    trampoline: [< __vsql_trampoline_from_binary_ $fb_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::to_binary\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_TO_BINARY_PARAMS_ $tb_fn:upper >],
                    returns: $crate::Type::Binary,
                    trampoline: [< __vsql_trampoline_to_binary_ $tb_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::to_string\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_TO_STRING_PARAMS_ $dec_fn:upper >],
                returns: $crate::Type::String,
                trampoline: [< __vsql_trampoline_to_string_ $dec_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::compare\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_COMPARE_PARAMS_ $cmp_fn:upper >],
                returns: $crate::Type::Int,
                trampoline: [< __vsql_trampoline_compare_ $cmp_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            $(
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::hash\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_HASH_PARAMS_ $hash_fn:upper >],
                    returns: $crate::Type::Int,
                    trampoline: [< __vsql_trampoline_hash_ $hash_fn >],
                    settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::int_to_params\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_INT_TO_PARAMS_PARAMS_ $i2p_fn:upper >],
                returns: $crate::Type::String,
                trampoline: [< __vsql_trampoline_int_to_params_ $i2p_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            __embedded.push($crate::FuncDescriptor {
                sql_name: concat!($type_name, "::resolve_params\0").as_bytes().as_ptr()
                    as *const ::std::os::raw::c_char,
                params: [< __VSQL_RESOLVE_PARAMS_PARAMS_ $rp_fn:upper >],
                returns: $crate::Type::String,
                trampoline: [< __vsql_trampoline_resolve_params_ $rp_fn >],
                settings: $crate::FuncSettings { deterministic: true, ..$crate::FuncSettings::DEFAULT },
                varargs: false,
                prerun: None,
                postrun: None,
                clear: None,
                accumulate: None,
            });
            $(
                #[allow(clippy::needless_update)]
                __embedded.push($crate::FuncDescriptor {
                    sql_name: concat!($type_name, "::intrinsic_default\0").as_bytes().as_ptr()
                        as *const ::std::os::raw::c_char,
                    params: [< __VSQL_INTRINSIC_DEFAULT_PARAMS_ $default_fn:upper >],
                    returns: $crate::Type::String,
                    trampoline: [< __vsql_trampoline_intrinsic_default_ $default_fn >],
                    settings: $crate::FuncSettings {
                        buffer_size: $max_dec,
                        deterministic: true,
                        ..$crate::FuncSettings::DEFAULT
                    },
                    varargs: false,
                    prerun: None,
                    postrun: None,
                    clear: None,
                    accumulate: None,
                });
            )?

            __embedded
        }
    }};
}

// Work out a type's `binary_primary`. The three groups hold its `from_binary:`,
// `to_binary:` and `binary_primary:` values, each empty if the key was left out.
// The `compile_error!` arm has no error code, so the fence carries none.
/// ```compile_fail
/// villagesql::__binary_primary!([from_bin] [] [true]);
/// ```
///
/// `false` needs neither function:
/// ```
/// assert!(!villagesql::__binary_primary!([] [] [false]));
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __binary_primary {
    ([$($fb_fn:ident)?] [$($tb_fn:ident)?] []) => {
        false
    };
    ([$($fb_fn:ident)?] [$($tb_fn:ident)?] [false]) => {
        false
    };
    ([$fb_fn:ident] [$tb_fn:ident] [true]) => {{
        const _: () = assert!(
            $crate::DEV_ABI,
            "`binary_primary:` needs the villagesql crate's `dev-abi` feature"
        );
        true
    }};
    ([$($fb_fn:ident)?] [$($tb_fn:ident)?] [true]) => {
        compile_error!("`binary_primary:` needs both `from_binary:` and `to_binary:`")
    };
}

/// Define a custom SQL type of fixed size, and the SQL functions that operate on it.
///
/// A custom type is a type the server does not know: your code decides how a value is
/// written as bytes on disk, how those bytes read back as text, and how two of them
/// order against each other. Use [`parameterized_type!`] instead when the size depends
/// on parameters written in the column declaration, as in `TVECTOR(768)`.
///
/// Custom types work only in `InnoDB` tables. The server rejects a `CREATE TABLE` or
/// `ALTER TABLE` that puts one in any other storage engine.
///
/// # Required keys
///
/// | Key | Meaning |
/// |---|---|
/// | `type_name:` | The name SQL uses, as a string literal |
/// | `persisted_length:` or `max_persisted_length:` | How many bytes a stored value takes. Give exactly one (see [Fixed or variable size](#fixed-or-variable-size)) |
/// | `max_decode_buffer_length:` | Longest text form `decode` can produce, in bytes |
/// | `encode:` | `fn(&str) -> Result<Vec<u8>, String>` — text to stored bytes; `Err` rejects a bad value (a warning, or an error in strict mode) |
/// | `decode:` | `fn(&[u8]) -> Result<String, String>` — stored bytes back to text |
/// | `compare:` | `fn(&[u8], &[u8]) -> std::cmp::Ordering` — the type's ordering |
///
/// # Fixed or variable size
///
/// Give exactly one of these two keys. Giving both is a compile error.
///
/// - `persisted_length: N`: every stored value is exactly `N` bytes, and `encode`
///   must return exactly `N` bytes.
/// - `max_persisted_length: N`: the type is variable-length. Each value stores only
///   the bytes `encode` returns, from 1 up to `N`, so an empty result is rejected.
///   Use it when values differ in size, such as text or a list.
///
/// A variable-length type needs a server that supports VEF protocol 5 (`VillageSQL`
/// 0.0.8 or later). On an older server the extension fails to install, with an error
/// naming the protocol it needs.
///
/// ```no_run
/// # use std::cmp::Ordering;
/// // A short label, stored as its UTF-8 bytes: 1 to 64 bytes per value.
/// fn tag_encode(s: &str) -> Result<Vec<u8>, String> {
///     if s.is_empty() || s.len() > 64 {
///         return Err("tag: must be 1 to 64 bytes".to_string());
///     }
///     Ok(s.as_bytes().to_vec())
/// }
/// fn tag_decode(b: &[u8]) -> Result<String, String> {
///     String::from_utf8(b.to_vec()).map_err(|e| e.to_string())
/// }
/// fn tag_compare(a: &[u8], b: &[u8]) -> Ordering {
///     a.cmp(b)
/// }
///
/// let t = villagesql::custom_type!(
///     type_name: "tag",
///     max_persisted_length: 64,
///     max_decode_buffer_length: 64,
///     encode: tag_encode,
///     decode: tag_decode,
///     compare: tag_compare,
///     default: "-",
/// );
/// # let _ = t;
/// ```
///
/// # Binary values
///
/// A hex or bit literal, such as `x'C0A80001'` or `b'1010'`, is a value's binary
/// form. With a `from_binary:` key the server encodes such a literal with it, and
/// it is also callable as `<type>::from_binary`. Without the key, a hex or bit
/// literal is an error. Any other value is text, even in the binary charset, such
/// as a `_binary` string or a VARBINARY column: it goes to `encode:` and must be
/// valid UTF-8. On `VillageSQL` 0.0.8 those values are treated as the binary form
/// too, so they go to `from_binary:`, or fail without it.
///
/// A type with `from_binary:` or `to_binary:` needs VEF protocol 5 (`VillageSQL` 0.0.8 or later).
/// See `examples/vsql_binary`.
///
/// With a `to_binary:` key, `<type>::to_binary` gives a value back in its binary
/// form. Unless `binary_primary: true` is set, the server never calls it itself:
/// only an explicit call uses it.
///
/// With `binary_primary: true`, the binary form is the type's primary form, as for
/// `MySQL`'s `VECTOR`. Clients receive values in that form, labelled binary, so it
/// must also fit in `max_decode_buffer_length`. A string in the binary charset, such
/// as a `_binary` string or a VARBINARY column, is read as the binary form instead
/// of as text. A string in any other charset is an error: text goes in only through
/// `<type>::from_string`.
///
/// The choice is permanent: `ALTER EXTENSION` refuses a version that turns
/// `binary_primary` on or off for a type it keeps. The key belongs to the server's dev
/// protocol, so it needs the `dev-abi` feature (see the crate docs).
///
/// # Optional keys
///
/// | Key | Meaning |
/// |---|---|
/// | `from_binary:` | `fn(&[u8]) -> Result<Vec<u8>, String>`, the encode from the type's binary form. `Err` rejects a bad value, as for `encode:`. Goes right after `compare:`. |
/// | `to_binary:` | `fn(&[u8]) -> Result<Vec<u8>, String>`, the decode to the type's binary form, the inverse of `from_binary:`. `Err` fails the statement, as for `decode:`. Goes right after `from_binary:`. |
/// | `binary_primary:` | `true` makes the binary form the type's primary form. Needs both `from_binary:` and `to_binary:`. Goes right after `to_binary:`. Needs the `dev-abi` feature. |
/// | `hash:` | `fn(&[u8]) -> usize`. Without it the server hashes the raw bytes. |
/// | `default:` | The type's default value, as a text literal |
/// | `intrinsic_default_fn:` | `fn() -> Result<String, String>`, when the default must be computed |
///
/// **Give a `hash:` function if values contain floating point.** The fallback hashes
/// the stored bytes, and `-0.0` and `+0.0` have different bytes while `compare` calls
/// them equal. That disagreement produces wrong `GROUP BY` and `COUNT(DISTINCT)`
/// results. Normalize inside the hash function: `v = if v == 0.0 { 0.0 } else { v }`.
///
/// **Give a default, one way or the other.** At type initialization the server encodes
/// the default value; with neither key it encodes the empty string, which most `encode`
/// functions reject, and the type fails to initialize. Whichever text you supply must
/// encode to exactly `persisted_length` bytes, or to 1 to `max_persisted_length` bytes
/// for a variable-length type.
///
/// Use `default:` for a value you can write down, and `intrinsic_default_fn:` for one
/// that has to be computed. Give one or the other, not both.
///
/// # Generated SQL functions
///
/// The macro also registers these, named after the type. They are callable from SQL and
/// are how the server reaches your code.
///
/// | Function | Backed by |
/// |---|---|
/// | `<type>::from_string` | `encode:` |
/// | `<type>::from_binary` | `from_binary:`, when given |
/// | `<type>::to_string` | `decode:` |
/// | `<type>::to_binary` | `to_binary:`, when given |
/// | `<type>::compare` | `compare:` |
/// | `<type>::hash` | `hash:`, when given |
/// | `<type>::intrinsic_default` | `intrinsic_default_fn:`, when given |
///
/// Refer to the type in a function signature with the [`custom!`] macro, not by name.
///
/// A text result is written by length, not as a C string, so
/// `max_decode_buffer_length` needs no extra byte for a terminator. Returning more
/// than it allows fails the statement rather than truncating the value.
///
/// ```no_run
/// # use std::cmp::Ordering;
/// # fn counter_encode(s: &str) -> Result<Vec<u8>, String> {
/// #     let n: i64 = s.parse().map_err(|_| "counter: not a number".to_string())?;
/// #     Ok(n.to_le_bytes().to_vec())
/// # }
/// # fn counter_read(b: &[u8]) -> i64 {
/// #     i64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8]))
/// # }
/// # fn counter_decode(b: &[u8]) -> Result<String, String> { Ok(counter_read(b).to_string()) }
/// # fn counter_compare(a: &[u8], b: &[u8]) -> Ordering { counter_read(a).cmp(&counter_read(b)) }
/// # fn counter_hash(b: &[u8]) -> usize { counter_read(b) as usize }
/// # fn counter_default() -> Result<String, String> { Ok("0".to_string()) }
/// let t = villagesql::custom_type!(
///     type_name: "counter",
///     persisted_length: 8,
///     max_decode_buffer_length: 20,
///     encode: counter_encode,
///     decode: counter_decode,
///     compare: counter_compare,
///     hash: counter_hash,
///     intrinsic_default_fn: counter_default,
/// );
/// # let _ = t;
/// ```
///
/// See `examples/vsql_rational` for the complete crate.
#[macro_export]
macro_rules! custom_type {
    // Fixed size: every stored value is exactly `persisted_length` bytes.
    (
        type_name: $type_name:literal,
        persisted_length: $plen:expr,
        $($rest:tt)*
    ) => {
        $crate::custom_type!(@build $type_name, $plen, 0, false, $($rest)*)
    };
    // Variable size: each stored value is at most `max_persisted_length` bytes.
    (
        type_name: $type_name:literal,
        max_persisted_length: $max_plen:expr,
        $($rest:tt)*
    ) => {
        {
            const _: () = assert!($max_plen > 0, "max_persisted_length must be positive");
            $crate::custom_type!(@build $type_name, 0, $max_plen, true, $($rest)*)
        }
    };
    // Shared body. Not part of the public syntax.
    (
        @build $type_name:literal, $plen:expr, $max_plen:expr, $variable:expr,
        max_decode_buffer_length: $max_dec:expr,
        encode: $enc_fn:ident,
        decode: $dec_fn:ident,
        compare: $cmp_fn:ident
        $(, from_binary: $fb_fn:ident)?
        $(, to_binary: $tb_fn:ident)?
        $(, binary_primary: $bp:tt)?
        $(, hash: $hash_fn:ident)?
        $(, default: $default_str:literal)?
        $(, intrinsic_default_fn: $default_fn:ident)?
        $(,)?
    ) => {{
        let __embedded = $crate::__vsql_type_vdfs!(
            type_name: $type_name,
            encode: $enc_fn,
            decode: $dec_fn,
            compare: $cmp_fn
            $(, from_binary: $fb_fn)?
            $(, to_binary: $tb_fn)?
            $(, hash: $hash_fn)?
            $(, intrinsic_default_fn: $default_fn)?
        );

        #[allow(unused_mut)]
        let mut __default: *const ::std::ffi::c_char = ::std::ptr::null();
        $( __default = concat!($default_str, "\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __hash_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($hash_fn);
           __hash_vdf_name = concat!($type_name, "::hash\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __from_binary_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($fb_fn);
            __from_binary_vdf_name = concat!($type_name, "::from_binary\0").as_bytes().as_ptr()
                as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __to_binary_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($tb_fn);
            __to_binary_vdf_name = concat!($type_name, "::to_binary\0").as_bytes().as_ptr()
                as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __intrinsic_default_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($default_fn);
            __intrinsic_default_vdf_name = concat!($type_name, "::intrinsic_default\0").as_bytes().as_ptr()
                as *const ::std::ffi::c_char; )?

        $crate::TypeWithFuncs {
            descriptor: $crate::TypeDescriptor {
                sql_name: concat!($type_name, "\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                persisted_length: $plen,
                max_decode_buffer_length: $max_dec,
                encode_vdf_name: concat!($type_name, "::from_string\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                decode_vdf_name: concat!($type_name, "::to_string\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                compare_vdf_name: concat!($type_name, "::compare\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                hash_vdf_name: __hash_vdf_name,
                int_to_params_vdf_name: ::std::ptr::null(),
                resolve_params_vdf_name: ::std::ptr::null(),
                intrinsic_default_str: __default,
                intrinsic_default_vdf_name: __intrinsic_default_vdf_name,
                max_persisted_length: $max_plen,
                variable_length: $variable,
                from_binary_vdf_name: __from_binary_vdf_name,
                to_binary_vdf_name: __to_binary_vdf_name,
                binary_primary: $crate::__binary_primary!(
                    [$($fb_fn)?] [$($tb_fn)?] [$($bp)?]
                ),
            },
            embedded_funcs: __embedded,
        }
    }};
}

/// Define a custom SQL type whose size comes from parameters in the column
/// declaration, as in `TVECTOR(768)`.
///
/// Like [`custom_type!`], except that the stored size is not a constant. Each column
/// declares parameters, and this type works out from them how many bytes a value of
/// that column takes. Two columns of the same type with different parameters are
/// different types to the server and will not compare against each other.
///
/// # How a declaration is resolved
///
/// 1. SQL says `TVECTOR(768)`. The single integer reaches `int_to_params:`, which
///    turns it into a named parameter string such as `dimension=768`. A declaration
///    written as `key=value` pairs skips this step.
/// 2. `resolve_params:` receives those parameters and returns a [`Resolved`] giving
///    the persisted length and the decode buffer length for this column. It also
///    validates them; returning `Err` rejects the DDL with your message. It must
///    depend only on its input: `ALTER EXTENSION` calls it before the new version
///    loads, so `on_init:` hasn't run and no capability is available.
/// 3. [`TypeParameters::parse`] turns the parameters into your own typed struct, once,
///    cached thereafter. Every later call gets that struct rather than re-parsing.
///
/// [`Resolved::rewrite`] is the form to return when resolution fills in a default.
/// The rewritten parameters are what the server persists, so a column declared
/// `TVECTOR(768)` can record `dimension=768,type=float` and never depend on the
/// default again.
///
/// # Required keys
///
/// | Key | Meaning |
/// |---|---|
/// | `type_name:` | The name SQL uses, as a string literal |
/// | `max_persisted_length:` | The largest a value can be, over every legal parameter set |
/// | `max_decode_buffer_length:` | The longest text form, over every legal parameter set, in bytes |
/// | `encode:` | `fn(&str, &mut MaybeParams<P>) -> Result<Vec<u8>, String>`; `Err` rejects a bad value (a warning, or an error in strict mode) |
/// | `decode:` | `fn(&[u8], &P) -> Result<String, String>` |
/// | `compare:` | `fn(&[u8], &[u8], &P) -> std::cmp::Ordering` |
/// | `int_to_params:` | `fn(i64) -> Result<String, String>` — the `TVECTOR(768)` shorthand |
/// | `resolve_params:` | `fn(Params) -> Result<Resolved, String>` — validate and size |
/// | `params_type:` | Your parsed parameter struct, `P`. It must implement [`TypeParameters`]. |
///
/// Note the two differences from [`custom_type!`] that are easy to miss: the size key
/// is `max_persisted_length`, not `persisted_length`, and `decode`, `compare`, and
/// `hash` all take the parsed parameters as a final argument.
///
/// # Optional keys
///
/// | Key | Meaning |
/// |---|---|
/// | `from_binary:` | `fn(&[u8], &mut MaybeParams<P>) -> Result<Vec<u8>, String>`, the encode from the type's binary form, with the same contract as `encode:`. Goes right after `params_type:`. Needs VEF protocol 5. |
/// | `to_binary:` | `fn(&[u8], &P) -> Result<Vec<u8>, String>`, the decode to the type's binary form, with the same contract as `decode:`. Goes right after `from_binary:`. Needs VEF protocol 5. |
/// | `binary_primary:` | `true` makes the binary form the primary form, as for [`custom_type!`]. Goes right after `to_binary:`. Needs the `dev-abi` feature. |
/// | `hash:` | `fn(&[u8], &P) -> usize`. Required in practice for floating-point data — see [`custom_type!`]. |
/// | `default:` | The type's default value, as a text literal |
/// | `intrinsic_default_fn:` | `fn(&P) -> Result<String, String>`, computed per parameter set |
///
/// A parameterized type usually needs `intrinsic_default_fn:` rather than `default:`,
/// because the right default depends on the parameters. A 768-element vector and a
/// 4-element vector do not share one.
///
/// # Encoding a bare literal
///
/// `encode:` takes [`MaybeParams`] rather than the parameters directly, because a
/// literal with no column to anchor it has none yet. Call [`MaybeParams::is_known`]
/// first. When the parameters are unknown, work them out from the value and record
/// them with [`MaybeParams::set`]; the SDK reports them back to the server.
///
/// `from_binary:` works the same way. A hex or bit literal stored into a column
/// arrives with the column's parameters. A bare one, as in
/// `TVECTOR::from_binary(x'...')`, arrives without them, so work them out from the
/// bytes, such as a dimension of `len / 4` for `f32` elements. See
/// [`custom_type!`] for which values go to `from_binary:` and which to `encode:`.
///
/// ```no_run
/// # use std::cmp::Ordering;
/// # use villagesql::{MaybeParams, Params, Resolved, TypeParameters};
/// // A vector of `dimension` little-endian f32 values.
/// struct TvectorParams { dimension: usize }
///
/// impl TypeParameters for TvectorParams {
///     fn parse(params: Params<'_>) -> Self {
///         Self { dimension: params.get("dimension").and_then(|d| d.parse().ok()).unwrap_or(0) }
///     }
///
///     fn to_strings(&self) -> Vec<(String, String)> {
///         vec![("dimension".to_string(), self.dimension.to_string())]
///     }
/// }
///
/// // `TVECTOR(768)` reaches this as the bare integer.
/// fn tvector_int_to_params(n: i64) -> Result<String, String> {
///     if n < 1 { return Err("tvector: dimension must be positive".to_string()); }
///     Ok(format!("dimension={n}"))
/// }
///
/// // Validate the declaration and say how many bytes a value takes.
/// fn tvector_resolve_params(params: Params) -> Result<Resolved, String> {
///     let d: i64 = params.get("dimension")
///         .ok_or("tvector: missing 'dimension'")?
///         .parse().map_err(|_| "tvector: bad dimension".to_string())?;
///     Ok(Resolved::new(d * 4, d * 16))
/// }
/// # fn tvector_encode(s: &str, params: &mut MaybeParams<TvectorParams>) -> Result<Vec<u8>, String> {
/// #     let vals: Vec<f32> = s.trim_matches(['[', ']'])
/// #         .split(',').filter(|t| !t.trim().is_empty())
/// #         .map(|t| t.trim().parse::<f32>().map_err(|e| e.to_string()))
/// #         .collect::<Result<_, _>>()?;
/// #     if !params.is_known() { params.set(TvectorParams { dimension: vals.len() }); }
/// #     Ok(vals.iter().flat_map(|v| v.to_le_bytes()).collect())
/// # }
/// # fn tvector_decode(b: &[u8], _p: &TvectorParams) -> Result<String, String> {
/// #     Ok(format!("[{} bytes]", b.len()))
/// # }
/// # fn tvector_compare(a: &[u8], b: &[u8], _p: &TvectorParams) -> Ordering { a.cmp(b) }
/// # fn tvector_default(p: &TvectorParams) -> Result<String, String> {
/// #     Ok(format!("[{}]", vec!["0"; p.dimension].join(",")))
/// # }
/// let t = villagesql::parameterized_type!(
///     type_name: "tvector",
///     max_persisted_length: 32768,
///     max_decode_buffer_length: 131_072,
///     encode: tvector_encode,
///     decode: tvector_decode,
///     compare: tvector_compare,
///     int_to_params: tvector_int_to_params,
///     resolve_params: tvector_resolve_params,
///     params_type: TvectorParams,
///     intrinsic_default_fn: tvector_default,
/// );
/// # let _ = t;
/// ```
///
/// See `tests/sdk_coverage` for two complete working types.
#[macro_export]
macro_rules! parameterized_type {
    (
        type_name: $type_name:literal,
        max_persisted_length: $max_plen:expr,
        max_decode_buffer_length: $max_dec:expr,
        encode: $enc_fn:ident,
        decode: $dec_fn:ident,
        compare: $cmp_fn:ident,
        int_to_params: $i2p_fn:ident,
        resolve_params: $rp_fn:ident,
        params_type: $p_ty:ty
        $(, from_binary: $fb_fn:ident)?
        $(, to_binary: $tb_fn:ident)?
        $(, binary_primary: $bp:tt)?
        $(, hash: $hash_fn:ident)?
        $(, default: $default_str:literal)?
        $(, intrinsic_default_fn: $default_fn:ident)?
        $(,)?
    ) => {{
        // Stamp all VDFs (from_string/to_string/compare/hash + int_to_params/
        // resolve_params/intrinsic_default) and collect their descriptors.
        let mut __embedded = $crate::__vsql_type_vdfs_typed!(
            type_name: $type_name,
            encode: $enc_fn,
            decode: $dec_fn,
            compare: $cmp_fn,
            int_to_params: $i2p_fn,
            resolve_params: $rp_fn,
            max_decode_buffer_length: $max_dec,
            params_type: $p_ty
            $(, from_binary: $fb_fn)?
            $(, to_binary: $tb_fn)?
            $(, hash: $hash_fn)?
            $(, intrinsic_default_fn: $default_fn)?
        );

        #[allow(unused_mut)]
        let mut __default: *const ::std::ffi::c_char = ::std::ptr::null();
        $( __default = concat!($default_str, "\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __hash_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($hash_fn);
           __hash_vdf_name = concat!($type_name, "::hash\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __from_binary_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($fb_fn);
           __from_binary_vdf_name = concat!($type_name, "::from_binary\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __to_binary_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($tb_fn);
           __to_binary_vdf_name = concat!($type_name, "::to_binary\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        #[allow(unused_mut)]
        let mut __intrinsic_default_vdf_name: *const ::std::ffi::c_char = ::std::ptr::null();
        $( let _ = stringify!($default_fn);
           __intrinsic_default_vdf_name = concat!($type_name, "::intrinsic_default\0").as_bytes().as_ptr()
            as *const ::std::ffi::c_char; )?

        $crate::TypeWithFuncs {
            descriptor: $crate::TypeDescriptor {
                sql_name: concat!($type_name, "\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                persisted_length: -1,
                max_decode_buffer_length: $max_dec,
                encode_vdf_name: concat!($type_name, "::from_string\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                decode_vdf_name: concat!($type_name, "::to_string\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                compare_vdf_name: concat!($type_name, "::compare\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                hash_vdf_name: __hash_vdf_name,
                int_to_params_vdf_name: concat!($type_name, "::int_to_params\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                resolve_params_vdf_name: concat!($type_name, "::resolve_params\0").as_bytes().as_ptr()
                    as *const ::std::ffi::c_char,
                intrinsic_default_str: __default,
                intrinsic_default_vdf_name: __intrinsic_default_vdf_name,
                max_persisted_length: $max_plen,
                variable_length: false,
                from_binary_vdf_name: __from_binary_vdf_name,
                to_binary_vdf_name: __to_binary_vdf_name,
                binary_primary: $crate::__binary_primary!(
                    [$($fb_fn)?] [$($tb_fn)?] [$($bp)?]
                ),
            },
            embedded_funcs: __embedded,
        }
    }};

    // The keys that `TypeParameters` replaced. Matched only to say what to do.
    (
        type_name: $type_name:literal,
        max_persisted_length: $max_plen:expr,
        max_decode_buffer_length: $max_dec:expr,
        encode: $enc_fn:ident,
        decode: $dec_fn:ident,
        compare: $cmp_fn:ident,
        int_to_params: $i2p_fn:ident,
        resolve_params: $rp_fn:ident,
        params_type: $p_ty:ty,
        params_parse: $($rest:tt)*
    ) => {
        compile_error!(
            "`params_parse:` and `params_to_strings:` were removed: implement \
             `villagesql::TypeParameters` for the `params_type:` struct instead"
        )
    };
}

/// Rust unit testing:
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_panic_does_not_poison_params_cache() {
        fn parse_ok(_: Params) -> u32 {
            4
        }
        fn parse_panics(_: Params) -> u32 {
            panic!("author parse panicked")
        }

        static CACHE: TypeParamsCache<u32> = TypeParamsCache::new();
        // SAFETY: vef_type_params_t is a plain C struct; all-zero = no params.
        let raw: vef_type_params_t = unsafe { std::mem::zeroed() };

        // A panicking parse propagates (dispatch's catch_unwind handles it)
        let first = std::panic::catch_unwind(|| *CACHE.get(TypeParams { raw: &raw }, parse_panics));
        assert!(first.is_err());

        // Must not poison the cache: the next lookup still works.
        let second = std::panic::catch_unwind(|| *CACHE.get(TypeParams { raw: &raw }, parse_ok));
        assert_eq!(second.ok(), Some(4));
        assert!(!CACHE.map().is_poisoned());
    }

    // -- Params::parse: turns "k=v,k=v" into looked-up pairs ---

    #[test]
    fn params_parse_empty() {
        // An empty params string means "no parameters".
        let p = Params::parse("");
        assert!(p.is_empty());
        assert_eq!(p.get("anything"), None);
    }

    #[test]
    fn params_parse_single() {
        let p = Params::parse("width=5");
        assert_eq!(p.len(), 1);
        assert_eq!(p.get("width"), Some("5"));
        assert_eq!(p.get("missing"), None);
    }

    #[test]
    fn params_parse_multiple_preserves_order() {
        let p = Params::parse("dimension=3,type=float");
        assert_eq!(p.get("dimension"), Some("3"));
        assert_eq!(p.get("type"), Some("float"));
        // iter() yields pairs in the order they appeared.
        assert_eq!(
            p.iter().collect::<Vec<_>>(),
            vec![("dimension", "3"), ("type", "float")]
        );
    }

    #[test]
    fn params_parse_entry_without_equals_has_empty_value() {
        // Matches C++ SDK: a chunk that has no '='  -> key with "" value.
        let p = Params::parse("a=1,bad,b=2");
        assert_eq!(p.len(), 3);
        assert_eq!(p.get("a"), Some("1"));
        assert_eq!(p.get("bad"), Some(""));
        assert_eq!(p.get("b"), Some("2"));
    }

    // -- write_inferred_params: serialize pairs into the server's buffer ---

    #[test]
    fn write_inferred_params_basic() {
        let mut buf = [0u8; 64];
        let pairs = vec![
            ("dimension".to_string(), "3".to_string()),
            ("type".to_string(), "float".to_string()),
        ];
        let (needed, _) = write_inferred_params(&mut buf, &pairs);
        assert_eq!(&buf[..needed], b"dimension=3,type=float");
    }

    #[test]
    fn write_inferred_params_sorts_keys() {
        // Given out of order, output is sorted by key (canonical form).
        let mut buf = [0u8; 64];
        let pairs = vec![
            ("type".to_string(), "float".to_string()),
            ("dimension".to_string(), "3".to_string()),
        ];
        let (needed, _) = write_inferred_params(&mut buf, &pairs);
        assert_eq!(&buf[..needed], b"dimension=3,type=float");
    }

    #[test]
    fn write_inferred_params_overflow_reports_full_length() {
        // Buffer too small: still report the FULL length needed (snprintf-style),
        // and flag overflow so the server can retry with a bigger buffer.
        let mut buf = [0u8; 5];
        let pairs = vec![
            ("dimension".to_string(), "3".to_string()),
            ("type".to_string(), "float".to_string()),
        ];
        let (needed, overflow) = write_inferred_params(&mut buf, &pairs);
        assert!(overflow);
        assert_eq!(needed, 22); // "dimension=3,type=float" is 22 bytes
    }

    #[test]
    fn write_inferred_params_empty() {
        let mut buf = [0u8; 8];
        let (needed, overflow) = write_inferred_params(&mut buf, &[]);
        assert_eq!(needed, 0);
        assert!(!overflow);
    }

    // -- UTF-8 checks on STRING arguments and server C strings ---

    /// Build one non-NULL STRING argument over `bytes`.
    fn string_invalue(bytes: &[u8]) -> villagesql_sys::vef_invalue_t {
        // SAFETY: an all-zero vef_invalue_t is a valid plain-data value; we then
        // set the fields a STRING argument uses.
        let mut v: villagesql_sys::vef_invalue_t = unsafe { std::mem::zeroed() };
        v.type_ = vef_type_id_VEF_TYPE_STRING;
        v.is_null = false;
        v.__bindgen_anon_1.__bindgen_anon_1.str_value = bytes.as_ptr().cast::<c_char>();
        v.__bindgen_anon_1.__bindgen_anon_1.str_len = bytes.len();
        v
    }

    #[test]
    fn prerun_reads_const_args_only_at_protocol_5() {
        let lit = string_invalue(b"abc");
        // SAFETY: an all-zero vef_invalue_t is valid. We then mark it NULL.
        let mut null: villagesql_sys::vef_invalue_t = unsafe { std::mem::zeroed() };
        null.is_null = true;
        // Arg 0 is the literal 'abc', arg 1 is NULL, arg 2 is not a constant.
        let consts: [*const villagesql_sys::vef_invalue_t; 3] =
            [&raw const lit, &raw const null, std::ptr::null()];
        // SAFETY: an all-zero vef_prerun_args_t is valid. We point it at `consts`.
        let mut raw: vef_prerun_args_t = unsafe { std::mem::zeroed() };
        raw.arg_count = 3;
        raw.const_args = consts.as_ptr().cast_mut();

        let args = unsafe { PrerunArgs::from_raw(&raw const raw, vef_protocol_t_VEF_PROTOCOL_5) };
        assert!(matches!(args.const_at(0), Some(InValue::String("abc"))));
        assert!(args.is_const_null(1));
        assert!(!args.is_const(2));
        assert!(!args.is_const(3), "out of range is not a constant");

        // Below protocol 5 the field does not exist, so nothing is a constant.
        let old = unsafe { PrerunArgs::from_raw(&raw const raw, MIN_PROTOCOL) };
        assert!(!old.is_const(0));
        assert!(old.const_at(0).is_none());
    }

    #[test]
    fn postrun_panic_is_reported_only_at_protocol_5() {
        let mut err = [0 as std::ffi::c_char; VEF_MAX_ERROR_LEN as usize];
        // SAFETY: an all-zero vef_postrun_result_t is valid. We point it at `err`.
        let mut result: vef_postrun_result_t = unsafe { std::mem::zeroed() };
        result.error_msg = err.as_mut_ptr();

        // Below protocol 5 the result is an empty struct, so nothing is written.
        let old = villagesql_sys::vef_context_t {
            protocol: villagesql_sys::vef_protocol_t_VEF_PROTOCOL_4,
        };
        unsafe { report_postrun_error(b"panic!() in postrun", &raw const old, &raw mut result) };
        assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_VALUE);
        assert_eq!(err[0], 0);

        // A null ctx is read as the minimum protocol, so nothing is written.
        unsafe { report_postrun_error(b"panic!() in postrun", std::ptr::null(), &raw mut result) };
        assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_VALUE);

        // At protocol 5 the result is marked an error and the message is written.
        let p5 = villagesql_sys::vef_context_t {
            protocol: vef_protocol_t_VEF_PROTOCOL_5,
        };
        unsafe { report_postrun_error(b"panic!() in postrun", &raw const p5, &raw mut result) };
        assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_ERROR);
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        assert_eq!(msg.to_str().unwrap(), "panic!() in postrun");

        // A v0.0.8 server is protocol 5 but passes no buffer: mark the error, don't write.
        // SAFETY: as above; `error_msg` stays null.
        let mut no_buf: vef_postrun_result_t = unsafe { std::mem::zeroed() };
        unsafe { report_postrun_error(b"panic!() in state drop", &raw const p5, &raw mut no_buf) };
        assert_eq!(no_buf.type_, vef_return_value_type_t_VEF_RESULT_ERROR);
    }

    /// State whose `Drop` panics, like an author's buggy state type.
    struct PanicsOnDrop;
    impl Drop for PanicsOnDrop {
        fn drop(&mut self) {
            panic!("drop");
        }
    }

    #[test]
    fn postrun_drop_panic_leaves_a_v0_0_7_result_alone() {
        // v0.0.7 passes a 1-byte object as the postrun result.
        let mut byte = 0xAB_u8;
        let ctx = villagesql_sys::vef_context_t {
            protocol: MIN_PROTOCOL,
        };
        // SAFETY: an all-zero vef_postrun_args_t is valid. We give it boxed state.
        let mut args: vef_postrun_args_t = unsafe { std::mem::zeroed() };
        args.user_data = Box::into_raw(Box::new(PanicsOnDrop)).cast();
        unsafe {
            dispatch_postrun::<PanicsOnDrop>(&raw const ctx, &raw mut args, (&raw mut byte).cast());
        }
        assert_eq!(byte, 0xAB, "a protocol 3 result must not be written");
    }

    /// A `postrun:` hook that reports an error.
    fn postrun_fails(_: &mut i64) -> Result<(), String> {
        Err("cleanup failed".to_string())
    }

    #[test]
    fn postrun_hook_err_is_reported_at_protocol_5() {
        let mut err = [0 as std::ffi::c_char; VEF_MAX_ERROR_LEN as usize];
        // SAFETY: an all-zero vef_postrun_result_t is valid. We point it at `err`.
        let mut result: vef_postrun_result_t = unsafe { std::mem::zeroed() };
        result.error_msg = err.as_mut_ptr();
        let ctx = villagesql_sys::vef_context_t {
            protocol: vef_protocol_t_VEF_PROTOCOL_5,
        };
        // SAFETY: an all-zero vef_postrun_args_t is valid. We give it boxed state.
        let mut args: vef_postrun_args_t = unsafe { std::mem::zeroed() };
        args.user_data = Box::into_raw(Box::new(0_i64)).cast();

        unsafe {
            dispatch_postrun_with_hook::<i64, _>(
                postrun_fails,
                &raw const ctx,
                &raw mut args,
                &raw mut result,
            );
        }

        assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_ERROR);
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        assert_eq!(msg.to_str().unwrap(), "cleanup failed");
    }

    #[test]
    fn postrun_hook_err_leaves_a_v0_0_7_result_alone() {
        // v0.0.7 passes a 1-byte object as the postrun result.
        let mut byte = 0xAB_u8;
        let ctx = villagesql_sys::vef_context_t {
            protocol: MIN_PROTOCOL,
        };
        // SAFETY: an all-zero vef_postrun_args_t is valid. We give it boxed state.
        let mut args: vef_postrun_args_t = unsafe { std::mem::zeroed() };
        args.user_data = Box::into_raw(Box::new(0_i64)).cast();

        unsafe {
            dispatch_postrun_with_hook::<i64, _>(
                postrun_fails,
                &raw const ctx,
                &raw mut args,
                (&raw mut byte).cast(),
            );
        }

        assert_eq!(byte, 0xAB, "a protocol 3 result must not be written");
    }

    /// Run `read_in_values` over `vals` and report what it produced.
    fn read_strings(vals: &mut [villagesql_sys::vef_invalue_t]) -> Result<Vec<String>, String> {
        let mut ptrs: Vec<*mut villagesql_sys::vef_invalue_t> =
            vals.iter_mut().map(std::ptr::from_mut).collect();
        // SAFETY: an all-zero vef_vdf_args_t is valid; we point it at `ptrs`.
        let mut args: vef_vdf_args_t = unsafe { std::mem::zeroed() };
        args.value_count = u32::try_from(ptrs.len()).unwrap();
        args.__bindgen_anon_1.values = ptrs.as_mut_ptr();
        // SAFETY: `args` points at live values for the duration of the call.
        let values = unsafe { read_in_values(&args) }?;
        Ok(values
            .iter()
            .map(|v| match v {
                InValue::String(s) => (*s).to_string(),
                other => format!("{other:?}"),
            })
            .collect())
    }

    #[test]
    fn read_in_values_accepts_multibyte_utf8() {
        let mut vals = [string_invalue("café ✓".as_bytes())];
        assert_eq!(read_strings(&mut vals), Ok(vec!["café ✓".to_string()]));
    }

    #[test]
    fn read_in_values_rejects_invalid_utf8() {
        // latin1 'café': 0xE9 alone is not UTF-8.
        let mut vals = [string_invalue(b"caf\xe9")];
        let err = read_strings(&mut vals).unwrap_err();
        assert!(err.starts_with("argument 1 is not valid UTF-8"), "{err}");
        assert!(err.contains("offset 3"), "{err}");
    }

    #[test]
    fn read_in_values_names_the_bad_argument() {
        let mut vals = [string_invalue(b"ok"), string_invalue(b"\xff")];
        let err = read_strings(&mut vals).unwrap_err();
        assert!(err.starts_with("argument 2 "), "{err}");
    }

    #[test]
    fn cstr_to_str_rejects_invalid_utf8() {
        // SAFETY: both are NUL-terminated static C strings.
        unsafe {
            assert_eq!(cstr_to_str(c"width".as_ptr()), Some("width"));
            assert_eq!(cstr_to_str(c"\xff".as_ptr()), None);
        }
    }

    // -- register: protocol gate ---

    /// A fake `vef_register_arg_t`, as the server would pass to `vef_register`.
    fn register_arg(protocol: vef_protocol_t) -> villagesql_sys::vef_register_arg_t {
        let version = villagesql_sys::vef_version_t {
            major: 0,
            minor: 0,
            patch: 0,
            extra: std::ptr::null(),
        };
        villagesql_sys::vef_register_arg_t {
            protocol,
            mysql_version: version,
            vef_version: version,
            // No slots are filled. Slots added later stay null too.
            // SAFETY: every remaining field is a raw pointer, for which zero is null.
            ..unsafe { std::mem::zeroed() }
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_accepts_server_at_min_protocol() {
        let arg = register_arg(MIN_PROTOCOL);
        unsafe {
            let reg = register(&raw const arg, &[], &[], &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, MIN_PROTOCOL);
            free_registration(reg);
        }
    }

    #[test]
    fn register_rejects_server_below_required_protocol() {
        let arg = register_arg(MIN_PROTOCOL - 1);
        unsafe {
            let reg = register(&raw const arg, &[], &[], &[], None);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(
                msg.contains("needs VEF protocol"),
                "unexpected message: {msg}"
            );
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn choose_protocol_picks_target_or_falls_back() {
        let req = MIN_PROTOCOL;
        assert_eq!(choose_protocol(Some(TARGET_PROTOCOL), req), TARGET_PROTOCOL);
        assert_eq!(
            choose_protocol(Some(TARGET_PROTOCOL + 1), req),
            TARGET_PROTOCOL
        );
        assert_eq!(choose_protocol(Some(TARGET_PROTOCOL - 1), req), req);
        assert_eq!(choose_protocol(None, req), TARGET_PROTOCOL);
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_uses_target_protocol_when_server_offers_it() {
        let arg = register_arg(TARGET_PROTOCOL);
        unsafe {
            let reg = register(&raw const arg, &[], &[], &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, TARGET_PROTOCOL);
            free_registration(reg);
        }
    }

    fn varlen_encode(s: &str) -> Result<Vec<u8>, String> {
        if s.is_empty() {
            return Err("empty".to_string());
        }
        Ok(s.as_bytes().to_vec())
    }
    fn varlen_decode(b: &[u8]) -> Result<String, String> {
        String::from_utf8(b.to_vec()).map_err(|e| e.to_string())
    }
    fn varlen_compare(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
        a.cmp(b)
    }

    /// A variable-length type holding up to 16 bytes.
    // The macro's generated code trips this pedantic lint when expanded inside
    // this crate. Author crates don't see it, since clippy skips external macros.
    #[allow(clippy::ptr_as_ptr)]
    fn varlen_type() -> TypeWithFuncs {
        crate::custom_type!(
            type_name: "vl",
            max_persisted_length: 16,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
        )
    }

    #[test]
    fn register_rejects_variable_length_type_below_protocol_5() {
        let arg = register_arg(MIN_PROTOCOL);
        let types = [varlen_type()];
        unsafe {
            let reg = register(&raw const arg, &[], &types, &[], None);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(
                msg.contains("needs VEF protocol"),
                "unexpected message: {msg}"
            );
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_accepts_variable_length_type_at_protocol_5() {
        let arg = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
        let types = [varlen_type()];
        unsafe {
            let reg = register(&raw const arg, &[], &types, &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, vef_protocol_t_VEF_PROTOCOL_5);
            let ty = &**(*reg).types;
            assert!(ty.variable_length);
            assert_eq!(ty.max_persisted_length, 16);
            free_registration(reg);
        }
    }

    fn fb_from_binary(b: &[u8]) -> Result<Vec<u8>, String> {
        if b.len() == 4 {
            Ok(b.to_vec())
        } else {
            Err("expected 4 bytes".to_string())
        }
    }

    #[test]
    #[allow(clippy::ptr_as_ptr)]
    fn from_binary_type_needs_protocol_5() {
        let with = crate::custom_type!(
            type_name: "fb",
            persisted_length: 4,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
            from_binary: fb_from_binary,
        );
        let without = crate::custom_type!(
            type_name: "nfb",
            persisted_length: 4,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
        );
        assert_eq!(
            with.descriptor.required_protocol(),
            vef_protocol_t_VEF_PROTOCOL_5
        );
        assert_eq!(without.descriptor.required_protocol(), MIN_PROTOCOL);
        assert!(!with.descriptor.from_binary_vdf_name.is_null());
        assert_eq!(with.embedded_funcs.len(), without.embedded_funcs.len() + 1);
    }

    #[test]
    #[allow(clippy::ptr_as_ptr)]
    fn to_binary_type_needs_protocol_5() {
        let with = crate::custom_type!(
            type_name: "tb",
            persisted_length: 4,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
            // Any fn of the right signature; this test checks registration only.
            to_binary: fb_from_binary,
        );
        let without = crate::custom_type!(
            type_name: "ntb",
            persisted_length: 4,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
        );
        assert_eq!(
            with.descriptor.required_protocol(),
            vef_protocol_t_VEF_PROTOCOL_5
        );
        assert_eq!(without.descriptor.required_protocol(), MIN_PROTOCOL);
        assert!(!with.descriptor.to_binary_vdf_name.is_null());
        assert_eq!(with.embedded_funcs.len(), without.embedded_funcs.len() + 1);

        let f = with
            .embedded_funcs
            .iter()
            .find(|f| unsafe { std::ffi::CStr::from_ptr(f.sql_name) } == c"tb::to_binary")
            .expect("tb::to_binary is registered");
        assert_eq!(f.returns, Type::Binary);
    }

    #[test]
    #[cfg(feature = "dev-abi")]
    #[allow(clippy::ptr_as_ptr)]
    fn binary_primary_type_registers_at_dev_protocol() {
        let ty = crate::custom_type!(
            type_name: "bp",
            persisted_length: 4,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
            from_binary: fb_from_binary,
            to_binary: fb_from_binary,
            binary_primary: true,
        );
        let types = [ty];

        let p5 = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
        let dev = register_arg(DEV_PROTOCOL);
        unsafe {
            // Server offers 5: refused.
            let reg = register(&raw const p5, &[], &types, &[], None);
            assert!(!(*reg).error_msg.is_null());
            free_registration(reg);

            // Server offers the dev protocol: registered at it, with the flag set.
            let reg = register(&raw const dev, &[], &types, &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, DEV_PROTOCOL);
            assert!((&**(*reg).types).binary_primary);
            free_registration(reg);
        }
    }

    /// Without `dev-abi`, `custom_type!` refuses `binary_primary: true` at compile time.
    /// A descriptor built by hand is refused at registration instead.
    #[test]
    #[cfg(not(feature = "dev-abi"))]
    #[allow(clippy::ptr_as_ptr)]
    fn binary_primary_without_dev_abi_is_refused() {
        let mut ty = crate::custom_type!(
            type_name: "bp",
            persisted_length: 4,
            max_decode_buffer_length: 16,
            encode: varlen_encode,
            decode: varlen_decode,
            compare: varlen_compare,
            from_binary: fb_from_binary,
            to_binary: fb_from_binary,
        );
        ty.descriptor.binary_primary = true;
        let types = [ty];

        let dev = register_arg(DEV_PROTOCOL);
        unsafe {
            let reg = register(&raw const dev, &[], &types, &[], None);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(msg.contains("`dev-abi`"), "unexpected message: {msg}");
            free_registration(reg);
        }
    }

    /// With `dev-abi`, every extension registers at the dev protocol, whatever it uses.
    #[test]
    #[cfg(feature = "dev-abi")]
    fn dev_abi_registers_at_dev_protocol() {
        assert_eq!(choose_protocol(None, MIN_PROTOCOL), DEV_PROTOCOL);
        assert_eq!(
            choose_protocol(Some(TARGET_PROTOCOL), MIN_PROTOCOL),
            DEV_PROTOCOL
        );

        let dev = register_arg(DEV_PROTOCOL);
        let p5 = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
        unsafe {
            let reg = register(&raw const dev, &[], &[], &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, DEV_PROTOCOL);
            free_registration(reg);

            // A server that offers only a released protocol cannot load it.
            let reg = register(&raw const p5, &[], &[], &[], None);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(
                msg.contains("needs VEF protocol"),
                "unexpected message: {msg}"
            );
            free_registration(reg);
        }
    }

    fn echo(_args: &[InValue]) -> VdfReturn {
        VdfReturn::null()
    }

    #[test]
    #[allow(clippy::ptr_as_ptr)]
    fn binary_param_or_return_needs_protocol_5() {
        let param = crate::func!(echo, "p", [Type::Binary] -> Type::Int);
        let ret = crate::func!(echo, "r", [] -> Type::Binary);
        let neither = crate::func!(echo, "n", [Type::String] -> Type::String);
        assert_eq!(param.required_protocol(), vef_protocol_t_VEF_PROTOCOL_5);
        assert_eq!(ret.required_protocol(), vef_protocol_t_VEF_PROTOCOL_5);
        assert_eq!(neither.required_protocol(), MIN_PROTOCOL);
    }

    /// A STRING function that declares `max_result_length: 64`.
    #[allow(clippy::ptr_as_ptr)]
    fn long_string_func() -> FuncDescriptor {
        crate::func!(echo, "echo", [] -> Type::String, max_result_length: 64)
    }

    #[test]
    fn register_rejects_max_result_length_below_protocol_5() {
        let arg = register_arg(MIN_PROTOCOL);
        let funcs = [long_string_func()];
        unsafe {
            let reg = register(&raw const arg, &funcs, &[], &[], None);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(
                msg.contains("needs VEF protocol"),
                "unexpected message: {msg}"
            );
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_accepts_max_result_length_at_protocol_5() {
        let arg = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
        let funcs = [long_string_func()];
        unsafe {
            let reg = register(&raw const arg, &funcs, &[], &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, vef_protocol_t_VEF_PROTOCOL_5);
            let f = &**(*reg).funcs;
            assert_eq!(f.max_result_length, 64);
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_accepts_max_result_length_on_binary_return() {
        let arg = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
        #[allow(clippy::ptr_as_ptr)]
        let funcs = [crate::func!(echo, "bytes", [] -> Type::Binary, max_result_length: 64)];
        unsafe {
            let reg = register(&raw const arg, &funcs, &[], &[], None);
            assert!((*reg).error_msg.is_null());
            let f = &**(*reg).funcs;
            assert_eq!(f.max_result_length, 64);
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_rejects_hooks_below_protocol_5() {
        fn noop() {}
        let arg = register_arg(vef_protocol_t_VEF_PROTOCOL_5 - 1);
        let hooks = crate::__hooks!(on_init: noop, on_deinit: noop);
        unsafe {
            let reg = register(&raw const arg, &[], &[], &[], hooks);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(
                msg.contains("needs VEF protocol 5"),
                "unexpected message: {msg}"
            );
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_sets_hooks_at_protocol_5() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static INITS: AtomicUsize = AtomicUsize::new(0);
        static DEINITS: AtomicUsize = AtomicUsize::new(0);
        fn init_hook() {
            INITS.fetch_add(1, Ordering::Relaxed);
        }
        fn deinit_hook() {
            DEINITS.fetch_add(1, Ordering::Relaxed);
        }

        let arg = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
        let hooks = crate::__hooks!(on_init: init_hook, on_deinit: deinit_hook);
        unsafe {
            let reg = register(&raw const arg, &[], &[], &[], hooks);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, vef_protocol_t_VEF_PROTOCOL_5);
            // Call through the registration, the way the server does.
            (*reg).on_init.unwrap()();
            (*reg).on_deinit.unwrap()();
            free_registration(reg);
        }
        assert_eq!(INITS.load(Ordering::Relaxed), 1);
        assert_eq!(DEINITS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn register_without_hooks_leaves_them_null() {
        let arg = register_arg(TARGET_PROTOCOL);
        unsafe {
            let reg = register(&raw const arg, &[], &[], &[], None);
            assert!((*reg).on_init.is_none());
            assert!((*reg).on_deinit.is_none());
            free_registration(reg);
        }
    }

    #[test]
    fn dispatch_hook_catches_a_panic() {
        // Reaching the end is the test: the panic didn't unwind out.
        dispatch_hook("test: on_init", || panic!("hook panicked"));
    }

    #[test]
    fn register_rejects_max_result_length_on_non_string_return() {
        // A P3 server, so this also checks the settings error wins over the
        // protocol error.
        let arg = register_arg(MIN_PROTOCOL);
        #[allow(clippy::ptr_as_ptr)]
        let funcs = [crate::func!(echo, "count", [] -> Type::Int, max_result_length: 64)];
        unsafe {
            let reg = register(&raw const arg, &funcs, &[], &[], None);
            assert!(!(*reg).error_msg.is_null());
            let msg = std::ffi::CStr::from_ptr((*reg).error_msg).to_str().unwrap();
            assert!(
                msg.contains(
                    "function count: max_result_length is only allowed on a STRING or BINARY return"
                ),
                "unexpected message: {msg}"
            );
            free_registration(reg);
        }
    }

    // A varargs function has no parameter list, so there is none to free.
    #[test]
    #[allow(clippy::ptr_as_ptr)]
    fn free_registration_handles_varargs() {
        let funcs = [crate::varargs_func!(echo, "v", [..] -> Type::Int)];
        unsafe {
            let reg = register(std::ptr::null(), &funcs, &[], &[], None);
            assert!((*reg).error_msg.is_null());
            assert!((*(**(*reg).funcs).signature).params.is_null());
            free_registration(reg);
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    fn register_with_null_arg_skips_gate() {
        unsafe {
            let reg = register(std::ptr::null(), &[], &[], &[], None);
            assert!((*reg).error_msg.is_null());
            assert_eq!((*reg).protocol, TARGET_PROTOCOL);
            free_registration(reg);
        }
    }

    // Code from before BINARY existed returns a custom type with
    // `VdfReturn::Binary`. It must still land in the custom slot.
    #[test]
    fn binary_return_still_fills_a_custom_result() {
        let mut buf = [0u8; 8];
        let mut err = [0 as std::ffi::c_char; VEF_MAX_ERROR_LEN as usize];
        let mut result: vef_vdf_result_t = unsafe { std::mem::zeroed() };
        result.error_msg = err.as_mut_ptr();
        result.__bindgen_anon_1.__bindgen_anon_2.bin_buf = buf.as_mut_ptr();
        result.__bindgen_anon_1.__bindgen_anon_2.max_bin_len = buf.len();
        unsafe { write_result(VdfReturn::Binary(vec![1, 2, 3]), &mut result) };
        assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_VALUE);
        assert_eq!(result.actual_len, 3);
        assert_eq!(buf[..3], [1, 2, 3]);
    }

    /// A zeroed result whose STRING, CUSTOM, and BINARY slots all point at `buf`.
    fn result_over(buf: &mut [u8], err: &mut [std::ffi::c_char]) -> vef_vdf_result_t {
        let mut result: vef_vdf_result_t = unsafe { std::mem::zeroed() };
        result.error_msg = err.as_mut_ptr();
        result.__bindgen_anon_1.__bindgen_anon_1.str_buf = buf.as_mut_ptr().cast();
        result.__bindgen_anon_1.__bindgen_anon_1.max_str_len = buf.len();
        result
    }

    // A STRING or BINARY result too long for the buffer reports its length so
    // the server grows the buffer and calls again. It writes nothing.
    #[test]
    fn long_string_and_binary_results_report_their_length() {
        for ret in [
            VdfReturn::string("abcdefghij"),
            VdfReturn::binary(b"abcdefghij".to_vec()),
        ] {
            let mut buf = [0u8; 4];
            let mut err = [0 as std::ffi::c_char; VEF_MAX_ERROR_LEN as usize];
            let mut result = result_over(&mut buf, &mut err);
            unsafe { write_result(ret, &mut result) };
            assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_VALUE);
            assert_eq!(result.actual_len, 10);
            assert_eq!(buf, [0; 4]);
        }
    }

    // Callers that don't grow the buffer get an error instead.
    #[test]
    fn long_results_fail_where_the_buffer_cannot_grow() {
        for (ret, overflow) in [
            (VdfReturn::string("abcdefghij"), Overflow::Error),
            (VdfReturn::binary(b"abcdefghij".to_vec()), Overflow::Error),
            (VdfReturn::custom(b"abcdefghij".to_vec()), Overflow::Grow),
        ] {
            let mut buf = [0u8; 4];
            let mut err = [0 as std::ffi::c_char; VEF_MAX_ERROR_LEN as usize];
            let mut result = result_over(&mut buf, &mut err);
            unsafe { write_result_as(ret, overflow, &mut result) };
            assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_ERROR);
            let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
            assert_eq!(
                msg.to_str().unwrap(),
                "result of 10 bytes exceeds the 4-byte buffer"
            );
        }
    }

    // A `state:` row function's long result is an error, with a hint, so the
    // server never calls it twice on the same state.
    #[test]
    fn long_stateful_result_is_an_error_with_a_hint() {
        fn row(calls: &mut i64, _: &[InValue]) -> VdfReturn {
            *calls += 1;
            VdfReturn::string("abcdefghij")
        }
        let mut calls = 0i64;
        let mut buf = [0u8; 4];
        let mut err = [0 as std::ffi::c_char; VEF_MAX_ERROR_LEN as usize];
        let mut result = result_over(&mut buf, &mut err);
        let mut args: vef_vdf_args_t = unsafe { std::mem::zeroed() };
        let mut no_values: [*mut villagesql_sys::vef_invalue_t; 0] = [];
        args.__bindgen_anon_1.values = no_values.as_mut_ptr();
        args.user_data = std::ptr::from_mut(&mut calls).cast();
        unsafe { dispatch_vdf_with_state::<i64>(row, &raw mut args, &raw mut result) };
        assert_eq!(calls, 1);
        assert_eq!(result.type_, vef_return_value_type_t_VEF_RESULT_ERROR);
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        assert_eq!(
            msg.to_str().unwrap(),
            "result of 10 bytes exceeds the 4-byte buffer; \
             request a larger buffer in prerun with request_buffer_size"
        );
    }

    /// A type with one parameter, `n`, for testing type hooks.
    struct OneParam(i64);

    impl TypeParameters for OneParam {
        fn parse(params: Params<'_>) -> Self {
            Self(params.get("n").and_then(|n| n.parse().ok()).unwrap_or(0))
        }
        fn to_strings(&self) -> Vec<(String, String)> {
            vec![("n".to_string(), self.0.to_string())]
        }
    }

    #[test]
    #[cfg(not(feature = "dev-abi"))]
    #[allow(clippy::ptr_as_ptr)]
    fn type_hook_needs_protocol_5() {
        fn hook(_: BindArgs, _: BindResult) {}
        fn clear(_: &mut String) {}
        fn accumulate(_: &mut String, _: &[InValue]) {}
        fn total(_: &String) -> VdfReturn {
            VdfReturn::null()
        }
        let funcs = [
            crate::func!(echo, "f", [] -> Type::Int, bind_and_check_types: hook),
            crate::varargs_func!(echo, "v", [..] -> Type::Int, bind_and_check_types: hook),
            crate::agg_func!(total, "a", [Type::Int] -> Type::Int,
                state: String, clear: clear, accumulate: accumulate,
                bind_and_check_types: hook),
        ];
        for func in &funcs {
            assert_eq!(func.required_protocol(), vef_protocol_t_VEF_PROTOCOL_5);
        }

        unsafe {
            let old = register_arg(vef_protocol_t_VEF_PROTOCOL_5 - 1);
            let reg = register(&raw const old, &funcs, &[], &[], None);
            assert!(!(*reg).error_msg.is_null());
            free_registration(reg);

            // At protocol 5 the server gets every hook.
            let new = register_arg(vef_protocol_t_VEF_PROTOCOL_5);
            let reg = register(&raw const new, &funcs, &[], &[], None);
            assert!((*reg).error_msg.is_null());
            for i in 0..funcs.len() {
                assert!((**(*reg).funcs.add(i)).bind_and_check_types.is_some());
            }
            free_registration(reg);
        }
    }

    #[test]
    fn const_bytes_returns_a_constant_that_is_not_utf8() {
        let raw: vef_type_t = unsafe { std::mem::zeroed() };
        let arg = |constant| BindArg {
            ty: ArgType { inner: &raw },
            params: None,
            constant,
        };

        let text = arg(Some(b"abc"));
        assert_eq!(text.const_str(), Some("abc"));
        assert_eq!(text.const_bytes(), Some(&b"abc"[..]));

        let not_utf8 = arg(Some(b"\xff"));
        assert_eq!(not_utf8.const_str(), None);
        assert_eq!(not_utf8.const_bytes(), Some(&b"\xff"[..]));

        let not_constant = arg(None);
        assert_eq!(not_constant.const_str(), None);
        assert_eq!(not_constant.const_bytes(), None);
    }
    // What a type hook can get wrong: an index past the last argument, and
    // params too long for the server's buffer.
    #[test]
    fn bind_result_reports_bad_index_and_overflow() {
        let mut buf = [0u8; 4];
        let mut slot = villagesql_sys::vef_inferred_type_params_t {
            buf: buf.as_mut_ptr().cast(),
            max_buf_len: buf.len(),
            actual_len: 0,
            overflow: false,
        };
        let mut slots = [&raw mut slot];
        let mut err = [0 as c_char; VEF_MAX_ERROR_LEN as usize];
        // SAFETY: an all-zero vef_bind_types_result_t is valid. Its
        // `out_arg_types` stays null, as for a function with a fixed signature.
        let mut raw: villagesql_sys::vef_bind_types_result_t = unsafe { std::mem::zeroed() };
        raw.type_ = vef_return_value_type_t_VEF_RESULT_VALUE;
        raw.error_msg = err.as_mut_ptr();
        raw.out_arg_params = slots.as_mut_ptr();

        // "n=5" fits, and the type name is skipped.
        unsafe { BindResult::from_raw(&raw mut raw, 1) }.set_arg_with_type(0, "t", &OneParam(5));
        assert_eq!((slot.actual_len, slot.overflow), (3, false));
        assert_eq!(&buf, b"n=5\0");

        // "n=12345" doesn't fit: its length is reported and nothing is written.
        unsafe { BindResult::from_raw(&raw mut raw, 1) }.set_arg(0, &OneParam(12345));
        assert_eq!((slot.actual_len, slot.overflow), (7, true));
        assert_eq!(&buf, b"n=5\0");
        assert_eq!(raw.type_, vef_return_value_type_t_VEF_RESULT_VALUE);

        unsafe { BindResult::from_raw(&raw mut raw, 1) }.set_arg(1, &OneParam(5));
        assert_eq!(raw.type_, vef_return_value_type_t_VEF_RESULT_ERROR);
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        assert_eq!(
            msg.to_str().unwrap(),
            "type hook set argument index 1, but the call has 1 argument(s)"
        );
    }
}

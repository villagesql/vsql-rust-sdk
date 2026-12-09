# villagesql

Safe Rust SDK for building VillageSQL extension functions (VDFs).

The SDK handles all FFI marshaling so you work entirely in ordinary Rust types. Add it with `cargo add villagesql`. See [`cargo-vsql`](https://crates.io/crates/cargo-vsql) for the companion CLI that packages and tests extensions.

## Writing an extension

### 1. Create a new crate

The fastest way is the [`vsql-extension-template-rust`](https://github.com/villagesql/vsql-extension-template-rust) cargo-generate template, which scaffolds `Cargo.toml`, `manifest.json`, source layout, and a CI workflow wired up to [`villagesql/extension-actions`](https://github.com/villagesql/extension-actions):

```sh
cargo install cargo-generate
cargo generate --git https://github.com/villagesql/vsql-extension-template-rust
```

<details>
<summary>Or set it up by hand</summary>

```sh
cargo new --lib my-extension
cd my-extension
cargo add villagesql
```

Set the crate type in `Cargo.toml`:

```toml
[workspace]
members = ["."]
resolver = "2"

[package]
name = "my-extension"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]
```

</details>

### 2. Write your function

In `src/lib.rs`, write a plain Rust function that takes `&[InValue]` and returns `VdfReturn`:

```rust
use villagesql::{InValue, VdfReturn};

fn my_func(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::String(s)) => VdfReturn::string(s.to_uppercase()),
        Some(InValue::Null) | None => VdfReturn::null(),
        _ => VdfReturn::error("my_func: expected a STRING argument"),
    }
}

villagesql::extension! {
    funcs: [
        villagesql::func!(my_func, "my_func", [villagesql::Type::String] -> villagesql::Type::String),
    ]
}
```

### 3. Add a manifest

Create `manifest.json` next to `Cargo.toml`:

```json
{
  "name": "my-extension",
  "version": "0.1.0",
  "description": "What your extension does",
  "author": "Your Name",
  "license": "GPL-2.0"
}
```

### 4. Package, install, and test

Run these commands from inside your extension directory (not the workspace root).

```sh
# Build and create dist/my-extension.veb
cargo vsql package

# Package + copy to $VillageSQL_BUILD_DIR/lib/veb (the directory the server reads)
export VillageSQL_BUILD_DIR=/path/to/villagesql/build
cargo vsql install

# Install + run the mysql-test suite
cargo vsql test
```

## API reference

### `Type`

SQL type for a VDF parameter or return value.

| Variant | SQL type | Rust type |
|---------|----------|-----------|
| `Type::String` | `STRING` | `&str` / `String` |
| `Type::Real` | `REAL` | `f64` |
| `Type::Int` | `INT` | `i64` |
| `Type::Binary` | `BINARY` | `&[u8]` / `Vec<u8>` |
| `Type::Custom(name)` | custom type | `&[u8]` (persisted bytes) |

Use the [`custom!`](#custom-macro) macro to construct `Type::Custom` — never build it by hand.

### `InValue`

One argument delivered to your function for a single row. Always handle `Null`:

```rust
match args.first() {
    Some(InValue::String(s))  => { /* use s: &str */ }
    Some(InValue::Real(v))    => { /* use v: f64 */ }
    Some(InValue::Int(v))     => { /* use v: i64 */ }
    Some(InValue::Binary(b))  => { /* use b: &[u8] — raw bytes */ }
    Some(InValue::Custom(b))  => { /* use b: &[u8] — persisted bytes */ }
    Some(InValue::Null) | None => VdfReturn::null(),
}
```

### `VdfReturn`

What your function returns for a single row.

| Constructor | Effect |
|-------------|--------|
| `VdfReturn::null()` | SQL NULL |
| `VdfReturn::string(s)` | String value |
| `VdfReturn::real(v)` | Floating-point value |
| `VdfReturn::int(v)` | Integer value |
| `VdfReturn::binary(v)` | BINARY value — `v: Vec<u8>`, raw bytes |
| `VdfReturn::custom(v)` | Custom-type value — `v: Vec<u8>` in the type's persisted form |
| `VdfReturn::warning(msg)` | Row-level warning; NULL returned for this row, execution continues |
| `VdfReturn::error(msg)` | Fatal error; statement is aborted |

### `extension!` macro

Generates the `vef_register` / `vef_unregister` entry points that VillageSQL calls when loading your extension. List every function and custom type you want to export:

```rust
villagesql::extension! {
    funcs: [
        villagesql::func!(impl_fn, "sql_name", [villagesql::Type::String] -> villagesql::Type::String),
        villagesql::func!(other_fn, "other_sql_name",
                    [villagesql::Type::Int, villagesql::Type::Int] -> villagesql::Type::Int,
                    deterministic: true),
    ],
    // Optional — omit entirely if you have no custom types.
    types: [
        villagesql::custom_type!(
            type_name: "my_type",
            persisted_length: 16,
            max_decode_buffer_length: 64,
            encode: my_encode,
            decode: my_decode,
            compare: my_compare,
        ),
    ]
}
```

The `types:` list is optional; omitting it is equivalent to `types: []`.

### `func!` macro

Builds a function descriptor and generates the C trampoline for one VDF.

```
villagesql::func!(rust_fn, "sql_name", [param_types...] -> return_type)
villagesql::func!(rust_fn, "sql_name", [param_types...] -> return_type, deterministic: true)
```

- `rust_fn` — your function, must be in scope
- `"sql_name"` — the name users call in SQL
- `deterministic: true` — tells the optimizer it can cache results for identical inputs (default: `false`)

### `custom!` macro

Produces a `Type::Custom` value for use in `func!` signatures. Because `Type::Custom` must hold a null-terminated static C string, always use this macro rather than constructing the variant directly:

```rust
villagesql::custom!("rational")   // → Type::Custom pointing to b"rational\0"
```

### `custom_type!` macro

Registers a custom SQL type and automatically generates its SQL-callable VDFs (`TYPE::from_string`, `TYPE::to_string`, `TYPE::compare`, and optionally `TYPE::hash`).

```rust
villagesql::custom_type!(
    type_name: "rational",          // SQL type name
    persisted_length: 16,           // fixed byte size in storage
    max_decode_buffer_length: 42,   // upper bound on string representation length
    encode: rational_encode,        // fn(&str) -> Result<Vec<u8>, String>
    decode: rational_decode,        // fn(&[u8]) -> Result<String, String>
    compare: rational_compare,      // fn(&[u8], &[u8]) -> std::cmp::Ordering
    from_binary: rational_from_binary, // fn(&[u8]) -> Result<Vec<u8>, String> (optional, needs protocol 5)
    hash: rational_hash,            // fn(&[u8]) -> usize  (optional, enables hashed indexes)
    default: "0/1",                 // optional intrinsic default, encoded at install time
)
```

Required fields: `type_name`, `persisted_length`, `max_decode_buffer_length`, `encode`, `decode`, `compare`.

Optional fields: `from_binary` (reads hex and bit literals such as `x'C0A80001'`; see `examples/vsql_binary`), `hash` (recommended whenever the type will be used in indexes or hash joins), `default`.

An `Err` from `encode` rejects the input as a bad value for the type. Storing it into a column gets the standard bad-value handling (a warning, which strict mode promotes to an error); calling `TYPE::from_string` directly returns NULL with a warning. The exception is a `parameterized_type!` called on a literal, e.g. `TYPE::from_string('...')` or `TYPE::from_binary(x'...')`: the server infers the parameters by encoding the literal while resolving the query, so a bad literal is an error.

The four generated VDFs are also exported as callable SQL functions:

| Generated VDF | Signature |
|---|---|
| `TYPE::from_string` | `(STRING) -> CUSTOM` |
| `TYPE::to_string` | `(CUSTOM) -> STRING` |
| `TYPE::compare` | `(CUSTOM, CUSTOM) -> INT` |
| `TYPE::from_binary` | `(BINARY) -> CUSTOM` — only if `from_binary:` is provided |
| `TYPE::hash` | `(CUSTOM) -> INT` — only if `hash:` is provided |

VDFs that operate on your custom type use `villagesql::custom!("type_name")` in their `func!` signature and receive / return the persisted bytes via `InValue::Custom(&[u8])` and `VdfReturn::custom(Vec<u8>)`.

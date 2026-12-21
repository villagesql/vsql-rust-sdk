# Contributing to the VillageSQL Rust SDK

## Repository layout

| Path | Purpose |
|------|---------|
| `villagesql-sys/` | Raw FFI bindings (`bindings.rs` + generated entry points) |
| `villagesql/` | `villagesql` crate — safe Rust wrapper for extension authors |
| `cargo-vsql/` | The `cargo vsql` subcommand |
| `examples/` | Reference extensions |
| `tests/` | SDK integration tests |
| `include/` | VillageSQL C++ ABI headers |

## Development setup

Normal builds and tests require only a stable Rust toolchain — no system libraries.

```sh
cargo test
```

## Updating the ABI bindings

`villagesql-sys/src/bindings.rs` is a pre-generated file committed to the repository. It is produced from `include/villagesql/abi/types.h` via [bindgen](https://github.com/rust-lang/rust-bindgen) and must be regenerated whenever that header changes.

Regeneration requires `libclang-dev` (Ubuntu/Debian) or the equivalent LLVM development package for your platform.

### Steps

1. Install `libclang-dev`:

   ```sh
   # Ubuntu / Debian
   sudo apt-get install -y libclang-dev

   # macOS (via Homebrew)
   brew install llvm
   ```

2. Regenerate the bindings:

   ```sh
   cargo build -p villagesql-sys --features villagesql-sys/regenerate-bindings
   ```

   This overwrites `villagesql-sys/src/bindings.rs` in place.

3. Verify the result compiles cleanly:

   ```sh
   cargo test
   ```

4. Set `SDK_VERSION` in `villagesql-sys/src/lib.rs` to the server release the headers came from. CI only catches a stale value if that release's headers differ.

5. Commit `villagesql-sys/src/bindings/` and `villagesql-sys/src/lib.rs` together with the header change.

### CI enforcement

The `check-bindings` CI job regenerates `bindings.rs` and runs `git diff --exit-code` against it. Any PR that modifies `include/villagesql/abi/types.h` without updating `bindings.rs` will fail this check.

## Following a server protocol roll

The crate has a stable target, `TARGET_PROTOCOL`, and a dev protocol, which is always the server's dev protocol from the vendored headers. They move at different times. For example, at beta the server releases dev protocol 6 as stable 7 and opens dev protocol 8. The crate then stays on stable 5 and moves to dev 8. It moves to stable 7 later, once it implements all of 7. Until then, every feature of 6 and 7 needs `dev-abi`. See the server's [roll steps](https://github.com/villagesql/villagesql-server/blob/main/villagesql/sdk/README.md#rolling-the-protocol-version-stabilizing) for the server side.

### When the server rolls

1. Vendor the new headers and regenerate the bindings (see above). Set `VEF_PROTOCOL_CURRENT` in `villagesql-sys/src/lib.rs` to the new dev protocol. The `current_protocol_matches_header` test fails until it matches the header. `DEV_PROTOCOL` follows it, so `dev-abi` builds register at the new dev protocol.
2. Re-record the MTR results of `dev-abi` tests that show `NEGOTIATED_PROTOCOL`, such as `binary_primary.result`.
3. Leave `TARGET_PROTOCOL` and the `dev-abi` features alone.
4. Say in the release notes that `dev-abi` builds against the old dev protocol no longer load.

### When the crate targets a new stable protocol

1. Set `TARGET_PROTOCOL` to the new stable protocol `N`, and update the protocol the crate docs give under "Dev features".
2. For each feature behind `dev-abi` that `N` released:
   - In its `required_protocol()`, replace `DEV_PROTOCOL` with `VEF_PROTOCOL_{N}`.
   - Remove the `DEV_ABI` assert from its macro arm, such as the one for `binary_primary:` in `__binary_primary!`.
   - In its docs, change "Needs the `dev-abi` feature" to "Needs protocol N".
   - Move its tests from `cfg(feature = "dev-abi")` to the default build.
   - In its test crate, remove `features = ["dev-abi"]`, add the crate back to `default-members`, and change "dev protocol" in its MTR test to protocol N.
3. Re-record the MTR results that show `NEGOTIATED_PROTOCOL`. Those of the examples show the stable target.
4. Leave the features of the current dev protocol behind `dev-abi`.

## Release checklist

Before publishing:

- [ ] The server release this SDK targets has shipped. Never publish against an ABI that isn't in a released server
- [ ] `main` contains only changes meant for this release. There's no release branch, so hold breaking PRs unmerged until after publishing
- [ ] Update version in `villagesql-sys/Cargo.toml` (`villagesql-sys`), `villagesql/Cargo.toml` (`villagesql`), and `cargo-vsql/Cargo.toml`
- [ ] Update the `villagesql-sys` dependency version in `villagesql/Cargo.toml` to match
- [ ] Regenerate bindings if headers changed (see above)
- [ ] `SDK_VERSION` in `villagesql-sys/src/lib.rs` matches the server version the vendored headers came from
- [ ] `cargo test` passes
- [ ] CI is green
- [ ] The server's extension-compat run against the previous stable server release is green for this repo's extensions

Publish:

- [ ] Publish to crates.io (see below)

After publishing:

- [ ] Tag the exact commit you published from and push the tag: `git tag vX.Y.Z <commit>` then `git push origin vX.Y.Z`
- [ ] Create a GitHub release for the tag with release notes (changes since the last tag, plus which server versions it supports)
- [ ] Update the `villagesql` dependency pin in the Rust extension template
      (`vsql-extension-template-rust/Cargo.toml`) to the version just published

## Publishing to crates.io

Crates must be published in dependency order: `villagesql-sys` first, then `villagesql`, then `cargo-vsql`.

1. Log in (one-time):

   ```sh
   cargo login
   ```

2. Publish each crate in order:

   ```sh
   cargo publish -p villagesql-sys
   cargo publish -p villagesql
   cargo publish -p cargo-vsql
   ```

   There may be a short delay (~30s) between a crate becoming available on crates.io and the registry index propagating it. If a publish step fails with a "not found" error for a dependency, wait a moment and retry.

To yank a version (prevents new projects from resolving it, but does not delete it):

```sh
cargo yank villagesql-sys@x.y.z
cargo yank villagesql@x.y.z
cargo yank cargo-vsql@x.y.z
```

Note: yanked version numbers cannot be reused. If you need to republish, use the next patch version.

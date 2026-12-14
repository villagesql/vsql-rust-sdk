//! Example `VillageSQL` extension: `on_init` and `on_deinit` hooks.
//!
//! The server calls `on_init` once at load (INSTALL or server start), after the
//! extension's capabilities are ready, and `on_deinit` once at unload (UNINSTALL
//! or shutdown), before they are torn down. Each hook appends a line to a marker
//! file so the MTR test can see it ran: `on_deinit` can't be seen from SQL,
//! because the library is unloaded right after it.
//!
//! `load_count()` shows that state set in `on_init` is visible to functions.
//!
//! The hooks need VEF protocol 5 (`VillageSQL` 0.0.8 or later).

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use villagesql::{InValue, VdfReturn};

/// How many times `load` has run since the last `unload`.
static LOADS: AtomicI64 = AtomicI64::new(0);

/// The marker file, under MTR's temp dir. Must match `$marker` in the test.
fn marker_path() -> PathBuf {
    let dir = std::env::var_os("MYSQL_TMP_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(dir).join("vsql_lifecycle.marker")
}

/// Append one line to the marker file, ignoring I/O errors.
fn append_marker(line: &str) {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(marker_path());
    if let Ok(mut f) = file {
        let _ = writeln!(f, "{line}");
    }
}

/// `on_init`: runs once at load.
fn load() {
    LOADS.fetch_add(1, Ordering::Relaxed);
    append_marker("on_init");
}

/// `on_deinit`: runs once at unload. Resets `LOADS`: the library can stay loaded
/// after UNINSTALL, so the next INSTALL would otherwise see the old count.
fn unload() {
    LOADS.store(0, Ordering::Relaxed);
    append_marker("on_deinit");
}

/// SQL: `load_count() -> INT`: how many times `on_init` has run.
fn load_count_impl(_args: &[InValue]) -> VdfReturn {
    VdfReturn::int(LOADS.load(Ordering::Relaxed))
}

villagesql::extension! {
    funcs: [
        villagesql::func!(load_count_impl, "load_count", [] -> villagesql::Type::Int),
    ],
    on_init: load,
    on_deinit: unload,
}

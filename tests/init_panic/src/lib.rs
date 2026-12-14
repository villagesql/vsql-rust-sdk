//! Test extension: an `on_init` that panics on purpose while a marker file
//! exists. The hook can't report the failure, so the SDK must refuse every
//! later call with an error instead of running the functions without their
//! setup. Without the marker, `on_init` succeeds, so the test can also check
//! that a reinstall recovers.

use std::path::PathBuf;
use villagesql::{InValue, Type, VdfReturn};

/// While this file exists, `on_init` panics. Must match `$marker` in the test.
fn panic_marker() -> PathBuf {
    let dir = std::env::var_os("MYSQL_TMP_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(dir).join("init_panic.panic")
}

/// `on_init`: fails while the marker exists, as a broken setup would.
fn load() {
    assert!(!panic_marker().exists(), "on_init failed on purpose");
}

/// `on_deinit`: nothing to tear down.
fn unload() {}

/// SQL: `answer() -> INT`. Would return 42 if setup had worked.
fn answer_impl(_args: &[InValue]) -> VdfReturn {
    VdfReturn::int(42)
}

/// The running sum for `total(INT) -> INT`, an aggregate: checks that prerun
/// refuses it.
#[derive(Default)]
struct Total(i64);

fn total_clear(state: &mut Total) {
    state.0 = 0;
}

fn total_acc(state: &mut Total, args: &[InValue]) {
    if let Some(InValue::Int(v)) = args.first() {
        state.0 += v;
    }
}

fn total_result(state: &Total) -> VdfReturn {
    VdfReturn::int(state.0)
}

villagesql::extension! {
    funcs: [
        villagesql::func!(answer_impl, "answer", [] -> Type::Int),
        villagesql::agg_func!(total_result, "total", [Type::Int] -> Type::Int,
            state: Total, clear: total_clear, accumulate: total_acc),
    ],
    on_init: load,
    on_deinit: unload,
}

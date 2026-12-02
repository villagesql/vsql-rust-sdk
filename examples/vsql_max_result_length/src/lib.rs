//! Example `VillageSQL` extension: a STRING function that declares
//! `max_result_length`.
//!
//! `repeat10(s)` returns `s` ten times over, so its result is much longer than
//! its argument. When the server stores a result (`CREATE TABLE ... SELECT`, or
//! a temp table for `GROUP BY` or `DISTINCT`), it sizes the column from the
//! function's declared `max_result_length`, or from the argument width if none
//! is declared. `repeat10` declares one; `repeat10_undeclared` is the same
//! function without it, for comparison.
//!
//! Declaring `max_result_length` needs VEF protocol 5 (`VillageSQL` 0.0.8 or
//! later).

use villagesql::{InValue, VdfReturn};

/// How many times `repeat10` repeats its argument.
const REPEATS: usize = 10;

/// Longest argument `repeat10` is meant for, in characters.
const MAX_INPUT: usize = 100;

/// SQL: `repeat10(s STRING) -> STRING`: `s` repeated ten times.
fn repeat10_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::String(s)) if s.chars().count() > MAX_INPUT => {
            VdfReturn::warning(format!("argument must be at most {MAX_INPUT} characters"))
        }
        Some(InValue::String(s)) => VdfReturn::string(s.repeat(REPEATS)),
        _ => VdfReturn::null(),
    }
}

villagesql::extension! {
    funcs: [
        villagesql::func!(repeat10_impl, "repeat10",
            [villagesql::Type::String] -> villagesql::Type::String,
            deterministic: true,
            max_result_length: REPEATS * MAX_INPUT),
        villagesql::func!(repeat10_impl, "repeat10_undeclared",
            [villagesql::Type::String] -> villagesql::Type::String,
            deterministic: true),
    ]
}

// Example crate: the parse/resolve author API takes `Params` by value by design
// (the SDK hands it over owned), and these demo helpers don't need `#[must_use]`.
// Relax the matching pedantic lints here rather than distort the example.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::needless_pass_by_value,
    clippy::must_use_candidate
)]

use villagesql::{
    BindArgs, BindResult, InValue, MaybeParams, Params, PrerunArgs, PrerunResult, Resolved,
    TypeParameters, VdfReturn,
};

// ── Identity functions ────────────────────────────────────────────────────────

fn sdk_identity_int_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::Int(v)) => VdfReturn::Int(*v),
        Some(InValue::Null) | None => VdfReturn::null(),
        _ => VdfReturn::error("sdk_identity_int: expected INT"),
    }
}

fn sdk_identity_real_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::Real(v)) => VdfReturn::Real(*v),
        Some(InValue::Null) | None => VdfReturn::null(),
        _ => VdfReturn::error("sdk_identity_real: expected REAL"),
    }
}

// ── Warning function ──────────────────────────────────────────────────────────

fn sdk_warn_if_negative_impl(args: &[InValue]) -> VdfReturn {
    match args.first() {
        Some(InValue::Int(v)) if *v == 86 => panic!("sdk_warn_if_negative_impl"),
        Some(InValue::Int(v)) if *v < 0 => {
            VdfReturn::warning(format!("sdk_warn_if_negative: {v} is negative"))
        }
        Some(InValue::Int(v)) => VdfReturn::Int(*v),
        Some(InValue::Null) | None => VdfReturn::null(),
        _ => VdfReturn::error("sdk_warn_if_negative: expected INT"),
    }
}

/// `s` repeated `n` times. A NULL count gives NULL.
fn sdk_repeat_impl(args: &[InValue]) -> VdfReturn {
    match (args.first(), args.get(1)) {
        (Some(InValue::String(s)), Some(InValue::Int(n))) => {
            VdfReturn::string(s.repeat(usize::try_from(*n).unwrap_or(0)))
        }
        _ => VdfReturn::null(),
    }
}

/// Prerun without state: rejects a constant NULL count before any row.
fn sdk_repeat_check(args: PrerunArgs, out: PrerunResult<()>) {
    if args.is_const_null(1) {
        out.error("sdk_repeat: the count can't be NULL");
    }
}

// ── Stateful vdf returning count of rows ─────────────────────────────────────
struct Tracked {
    rows: i64,
}

/// prerun: allocate the state, record "prerun".
fn tracked_prerun(_args: PrerunArgs, out: PrerunResult<Tracked>) {
    out.set_state(Tracked { rows: 0 });
}

fn tracked_prerun_panic(_args: PrerunArgs, _out: PrerunResult<Tracked>) {
    panic!("tracked_prerun_panic");
}

/// row: count this row, return the running count.
fn tracked(state: &mut Tracked, _args: &[InValue]) -> VdfReturn {
    state.rows += 1;
    VdfReturn::int(state.rows)
}

fn tracked_panic(state: &mut Tracked, _args: &[InValue]) -> VdfReturn {
    let _ = VdfReturn::int(state.rows);
    panic!("tracked_panic");
}

/// author postrun: runs after the last row, before the drop. The state is
/// still alive here, so we can read what the rows accumulated.
fn tracked_postrun(_state: &mut Tracked) {
    // do nothing
}

fn tracked_postrun_panic(_state: &mut Tracked) {
    panic!("tracked_postrun_panic");
}

fn tracked_postrun_err(_state: &mut Tracked) -> Result<(), String> {
    Err("tracked_postrun_err".to_string())
}

/// State whose `Drop` panics, for the postrun drop path.
struct DropPanic;

impl Drop for DropPanic {
    fn drop(&mut self) {
        panic!("drop_panic");
    }
}

fn drop_panic_prerun(_args: PrerunArgs, out: PrerunResult<DropPanic>) {
    out.set_state(DropPanic);
}

fn drop_panic(_state: &mut DropPanic, _args: &[InValue]) -> VdfReturn {
    VdfReturn::int(1)
}

// ── Aggregate over STRING: total byte length ─────────────────────────────────

#[derive(Default)]
pub struct LenSum {
    total: i64,
}

fn sdk_len_sum_clear(state: &mut LenSum) {
    state.total = 0;
}

fn sdk_len_sum_clear_panic(_state: &mut LenSum) {
    panic!("sdk_len_sum_clear_panic");
}

fn sdk_len_sum_acc(state: &mut LenSum, args: &[InValue]) {
    if let Some(InValue::String(s)) = args.first() {
        state.total += i64::try_from(s.len()).unwrap_or(i64::MAX);
    }
}

fn sdk_len_sum_acc_panic(_state: &mut LenSum, _args: &[InValue]) {
    panic!("sdk_len_sum_acc_panic");
}

fn sdk_len_sum_result(state: &LenSum) -> VdfReturn {
    VdfReturn::int(state.total)
}

fn sdk_len_sum_result_panic(_state: &LenSum) -> VdfReturn {
    panic!("sdk_len_sum_result_panic");
}

// Aggregate whose state can't be created.
/// Accumulator whose `Default` panics. `agg_func!` creates the state with
/// `T::default()` in prerun, so this exercises the agg prerun panic path.
pub struct PanicDefault;

impl Default for PanicDefault {
    fn default() -> Self {
        panic!("PanicDefault::default");
    }
}

fn sdk_agg_prerun_panic_clear(_state: &mut PanicDefault) {}

fn sdk_agg_prerun_panic_acc(_state: &mut PanicDefault, _args: &[InValue]) {}

fn sdk_agg_prerun_panic_result(_state: &PanicDefault) -> VdfReturn {
    VdfReturn::null()
}

// ── Type 1: counter (wraps i64, decimal string representation) ────────────────

pub fn counter_encode(s: &str) -> Result<Vec<u8>, String> {
    let n: i64 = s.trim().parse().map_err(|e| format!("counter: {e}"))?;
    assert!(n != 86, "counter_encode panic");
    Ok(n.to_le_bytes().to_vec())
}

pub fn counter_decode(b: &[u8]) -> Result<String, String> {
    if b.len() < 8 {
        return Err(format!("counter: expected 8 bytes, got {}", b.len()));
    }
    let n: i64 = i64::from_le_bytes(b[..8].try_into().unwrap());
    assert!(n != 8686, "counter_decode panic");
    Ok(n.to_string())
}

#[must_use]
pub fn counter_compare(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let va = i64::from_le_bytes(a[..8].try_into().unwrap());
    let vb = i64::from_le_bytes(b[..8].try_into().unwrap());
    assert!(va != 68, "counter_compare panic");
    va.cmp(&vb)
}

#[must_use]
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
pub fn counter_hash(b: &[u8]) -> usize {
    let va = i64::from_le_bytes(b[..8].try_into().unwrap());
    assert!(va != 666, "counter_hash panic");
    i64::from_le_bytes(b[..8].try_into().unwrap()) as usize
}

pub fn counter_default() -> Result<String, String> {
    Ok("0".to_string())
}

pub fn counter_panic_default() -> Result<String, String> {
    panic!("counter_panic_default panic");
}

// ── Type 2: flag (1 byte bool, "true"/"false") ────────────────────────────────

pub fn flag_encode(s: &str) -> Result<Vec<u8>, String> {
    match s.trim() {
        "true" => Ok(vec![1]),
        "false" => Ok(vec![0]),
        other => Err(format!("flag: expected 'true' or 'false', got {other:?}")),
    }
}

pub fn flag_decode(b: &[u8]) -> Result<String, String> {
    if b.is_empty() {
        return Err("flag: expected 1 byte, got 0".to_string());
    }
    Ok(if b[0] != 0 { "true" } else { "false" }.to_string())
}

#[must_use]
pub fn flag_compare(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    a[0].cmp(&b[0])
}

// ── Type 3: padint (i64 in 8 bytes; `width` param sizes the decode buffer) ────

pub fn padint_encode(s: &str, params: &mut MaybeParams<PadintParams>) -> Result<Vec<u8>, String> {
    let n: i64 = s.trim().parse().map_err(|e| format!("padint: {e}"))?;
    assert!(n != 86, "padint_encode panic");

    if !params.is_known() {
        // Bare constant: infer width from the digit count of the literal.
        let digits = s.trim().trim_start_matches('-').len().max(1);
        params.set(PadintParams {
            width: u32::try_from(digits).unwrap_or(u32::MAX),
        });
    }
    Ok(n.to_le_bytes().to_vec())
}

/// Read a padint's i64 from its stored bytes, or `None` if the buffer is
/// shorter than 8 bytes. Returning `None` (instead of slicing `b[..8]`) avoids
/// a panic inside the FFI trampoline on a short/corrupt buffer.
fn read_i64(b: &[u8]) -> Option<i64> {
    b.get(..8)
        .and_then(|s| s.try_into().ok())
        .map(i64::from_le_bytes)
}

pub fn padint_decode(b: &[u8], p: &PadintParams) -> Result<String, String> {
    let n = read_i64(b).ok_or_else(|| format!("padint: expected 8 bytes, got {}", b.len()))?;
    let width = p.width as usize;
    assert!(n != 8686, "padint_decode panic");
    Ok(format!("{n:0width$}"))
}

#[must_use]
pub fn padint_compare(a: &[u8], b: &[u8], _p: &PadintParams) -> std::cmp::Ordering {
    let va = read_i64(a).unwrap_or(0);
    let vb = read_i64(b).unwrap_or(0);
    assert!(va != 68, "padint_compare panic");
    va.cmp(&vb)
}

pub fn padint_int_to_params(n: i64) -> Result<String, String> {
    if n < 1 {
        return Err(format!("padint: width must be >= 1, got {n}"));
    }
    assert!(n != 17, "padint_int_to_params panic");
    Ok(format!("width={n}"))
}

pub fn padint_resolve_params(params: Params) -> Result<Resolved, String> {
    let width: i64 = params
        .get("width")
        .ok_or_else(|| "padint: missing 'width' param".to_string())?
        .parse()
        .map_err(|e| format!("padint: bad width: {e}"))?;
    assert!(width != 29, "padint_resolve_params panic");
    // Storage is a fixed 8-byte i64. The decode buffer must fit the widest
    // rendering: an i64 is up to 20 characters, and zero-padding can widen it
    // to `width` characters — so take the larger of the two.
    Ok(Resolved::new(8, width.max(20)))
}

#[must_use]
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
pub fn padint_hash(b: &[u8], _p: &PadintParams) -> usize {
    assert!(read_i64(b).unwrap_or(0) != 97, "padint_hash panic");
    read_i64(b).unwrap_or(0) as usize
}

pub struct PadintParams {
    pub width: u32,
}

impl TypeParameters for PadintParams {
    fn parse(params: Params<'_>) -> Self {
        let width = params
            .get("width")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        assert!(width != 71, "PadintParams::parse panic");
        Self { width }
    }

    fn to_strings(&self) -> Vec<(String, String)> {
        vec![("width".to_string(), self.width.to_string())]
    }
}

pub struct TvectorParams {
    pub dimension: i64,
    pub bytes_per_elem: usize,
}

impl TypeParameters for TvectorParams {
    fn parse(params: Params<'_>) -> Self {
        let dimension = params
            .get("dimension")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let bytes_per_elem = if params.get("type") == Some("double") {
            8
        } else {
            4
        };
        Self {
            dimension,
            bytes_per_elem,
        }
    }

    fn to_strings(&self) -> Vec<(String, String)> {
        let ty = if self.bytes_per_elem == 8 {
            "double"
        } else {
            "float"
        };
        assert!(self.dimension != 11, "TvectorParams::to_strings panic");
        vec![
            ("dimension".to_string(), self.dimension.to_string()),
            ("type".to_string(), ty.to_string()),
        ]
    }
}

pub fn tvector_int_to_params(n: i64) -> Result<String, String> {
    if !(1..=4096).contains(&n) {
        return Err(format!(
            "tvector: dimension must be in the range [1, 4096], got {n}"
        ));
    }
    Ok(format!("dimension={n}"))
}

pub fn tvector_resolve_params(params: Params) -> Result<Resolved, String> {
    let dimension: i64 = params
        .get("dimension")
        .ok_or_else(|| "tvector: missing 'dimension' param".to_string())?
        .parse()
        .map_err(|e| format!("tvector: bad dimension: {e}"))?;
    if !(1..=4096).contains(&dimension) {
        return Err(format!(
            "tvector: dimension must be in the range [1, 4096], got {dimension}"
        ));
    }

    // `type` is optional. Default it to "float". This is the mutating form:
    // we rewrite the params so the resolved `type` is persisted explicitly.
    let ty = params.get("type").unwrap_or("float");
    let bytes_per_elem: i64 = match ty {
        "float" => 4,
        "double" => 8,
        other => {
            return Err(format!(
                "tvector: type must be 'float' or 'double', got {other:?}"
            ))
        }
    };

    let persisted_length = dimension * bytes_per_elem;
    let max_decode = dimension * if bytes_per_elem == 8 { 32 } else { 16 };

    Ok(Resolved::rewrite(
        persisted_length,
        max_decode,
        vec![
            ("dimension".to_string(), dimension.to_string()),
            ("type".to_string(), ty.to_string()),
        ],
    ))
}

#[allow(clippy::cast_possible_truncation)]
pub fn tvector_encode(s: &str, params: &mut MaybeParams<TvectorParams>) -> Result<Vec<u8>, String> {
    // Parse "[a,b,c]" into f64 elements.
    let inner = s
        .trim()
        .strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .ok_or_else(|| "tvector: expected '[...]'".to_string())?;
    let elems: Vec<f64> = if inner.trim().is_empty() {
        Vec::new()
    } else {
        inner
            .split(',')
            .map(|t| {
                t.trim()
                    .parse::<f64>()
                    .map_err(|e| format!("tvector: bad element: {e}"))
            })
            .collect::<Result<Vec<f64>, String>>()?
    };

    // Params from the column, or inferred from the literal (dimension = count).
    let (dimension, bytes_per_elem) = if let Some(p) = params.get() {
        (p.dimension, p.bytes_per_elem)
    } else {
        let dim = i64::try_from(elems.len()).unwrap_or(0);
        params.set(TvectorParams {
            dimension: dim,
            bytes_per_elem: 4,
        });
        (dim, 4)
    };

    if i64::try_from(elems.len()).unwrap_or(-1) != dimension {
        return Err(format!(
            "tvector: expected {dimension} elements, got {}",
            elems.len()
        ));
    }

    let mut bytes = Vec::with_capacity(elems.len() * bytes_per_elem);
    for e in &elems {
        if bytes_per_elem == 8 {
            bytes.extend_from_slice(&e.to_le_bytes());
        } else {
            bytes.extend_from_slice(&(*e as f32).to_le_bytes());
        }
    }
    Ok(bytes)
}

/// `tvector` from its binary form: the elements as packed little-endian
/// numbers, the same bytes as storage. With no params, infers float elements
/// and a dimension of `bytes / 4`.
pub fn tvector_from_binary(
    b: &[u8],
    params: &mut MaybeParams<TvectorParams>,
) -> Result<Vec<u8>, String> {
    // Params from the column, or inferred from the byte length.
    let (dimension, bytes_per_elem) = if let Some(p) = params.get() {
        (p.dimension, p.bytes_per_elem)
    } else {
        if b.is_empty() || !b.len().is_multiple_of(4) {
            return Err(format!(
                "tvector: {} bytes is not a whole number of floats",
                b.len()
            ));
        }
        let dim = i64::try_from(b.len() / 4).unwrap_or(0);
        params.set(TvectorParams {
            dimension: dim,
            bytes_per_elem: 4,
        });
        (dim, 4)
    };

    let expected = usize::try_from(dimension).unwrap_or(0) * bytes_per_elem;
    if b.len() != expected {
        return Err(format!(
            "tvector: expected {expected} bytes, got {}",
            b.len()
        ));
    }
    Ok(b.to_vec())
}

/// `tvector` to its binary form: the elements as packed little-endian
/// numbers, the same bytes as storage. The column's params give the element
/// size, so a double column gives 8 bytes per element.
pub fn tvector_to_binary(b: &[u8], params: &TvectorParams) -> Result<Vec<u8>, String> {
    let expected = usize::try_from(params.dimension).unwrap_or(0) * params.bytes_per_elem;
    if b.len() != expected {
        return Err(format!(
            "tvector: expected {expected} bytes, got {}",
            b.len()
        ));
    }
    Ok(b.to_vec())
}

/// Read the element (as f64) in `bytes` starting at `start`, or `None` if the
/// bytes are too short. Returning `None` (instead of slicing) avoids a panic in
/// the FFI trampoline on a short/corrupt buffer. Shared by decode and compare.
fn read_elem(bytes: &[u8], start: usize, elem_size: usize) -> Option<f64> {
    let chunk = bytes.get(start..start + elem_size)?;
    Some(if elem_size == 8 {
        f64::from_le_bytes(chunk.try_into().ok()?)
    } else {
        f64::from(f32::from_le_bytes(chunk.try_into().ok()?))
    })
}

pub fn tvector_decode(bytes: &[u8], params: &TvectorParams) -> Result<String, String> {
    let dim = usize::try_from(params.dimension).unwrap_or(0);
    let elem_size = params.bytes_per_elem; // bytes per number (4 = float, 8 = double)
    let mut out = String::from("[");
    for i in 0..dim {
        if i > 0 {
            out.push(',');
        }
        let val = read_elem(bytes, i * elem_size, elem_size)
            .ok_or_else(|| "tvector: buffer too small".to_string())?;
        out.push_str(&val.to_string());
    }
    out.push(']');
    Ok(out)
}

#[must_use]
pub fn tvector_compare(a: &[u8], b: &[u8], params: &TvectorParams) -> std::cmp::Ordering {
    let dim = usize::try_from(params.dimension).unwrap_or(0);
    assert!(dim != 12, "tvector_compare panic");
    let elem_size = params.bytes_per_elem; // bytes per number (4 = float, 8 = double)
    for i in 0..dim {
        let start = i * elem_size;
        let val_a = read_elem(a, start, elem_size).unwrap_or(0.0);
        let val_b = read_elem(b, start, elem_size).unwrap_or(0.0);
        match val_a.partial_cmp(&val_b) {
            Some(std::cmp::Ordering::Equal) | None => {}
            Some(ord) => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

pub fn tvector_default(p: &TvectorParams) -> Result<String, String> {
    let n = usize::try_from(p.dimension).unwrap_or(0);
    assert!(n != 13, "tvector_default panic");
    Ok(format!("[{}]", vec!["0"; n].join(",")))
}

// ── Type hooks: bind_and_check_types ──────────────────────────────────────────

/// The params of every vector argument joined end to end: `tvector(M)` and
/// `tvector(N)` give `tvector(M+N)`. The server can't work that out: it only
/// copies an argument's params, and rejects arguments whose params differ.
///
/// A literal such as `'[1,2]'` has no params yet, so this counts its elements and
/// reports them in `out`.
fn concat_params(args: BindArgs, out: &mut BindResult) -> Result<TvectorParams, String> {
    let known = |i| {
        let arg = args.at(i)?;
        if arg.ty().custom_name() != Some("tvector") {
            return None;
        }
        arg.params::<TvectorParams>()
    };

    // Literals take their element size from the first typed vector.
    let bytes_per_elem = (0..args.len())
        .find_map(known)
        .map_or(4, |p| p.bytes_per_elem);

    let mut dimension = 0;
    for i in 0..args.len() {
        let params = if let Some(params) = known(i) {
            params
        } else {
            let text = args
                .at(i)
                .and_then(|arg| arg.const_str())
                .ok_or_else(|| format!("argument {} is not a vector", i + 1))?;
            let mut inferred = MaybeParams::empty();
            tvector_encode(text, &mut inferred)?;
            let params = TvectorParams {
                dimension: inferred.get().map_or(0, |p| p.dimension),
                bytes_per_elem,
            };
            out.set_arg_with_type(i, "tvector", &params);
            params
        };
        if params.bytes_per_elem != bytes_per_elem {
            return Err("cannot mix float and double vectors".to_string());
        }
        dimension += params.dimension;
    }
    Ok(TvectorParams {
        dimension,
        bytes_per_elem,
    })
}

fn tvector_concat_types(args: BindArgs, mut out: BindResult) {
    match concat_params(args, &mut out) {
        Ok(params) => out.set_return(&params),
        Err(e) => out.error(&e),
    }
}

fn tvector_concat_impl(args: &[InValue]) -> VdfReturn {
    let mut joined = Vec::new();
    for arg in args {
        match arg {
            InValue::CustomWithParams { bytes, .. } => joined.extend_from_slice(bytes),
            InValue::Null => return VdfReturn::null(),
            _ => return VdfReturn::error("tvector_concat: expected tvector arguments"),
        }
    }
    VdfReturn::custom(joined)
}

/// `padint_with_width('5', 42)` returns a `padint(5)`: the width comes from the
/// text of the first argument, so it must be a constant.
fn padint_with_width_types(args: BindArgs, mut out: BindResult) {
    let width = args.at(0).and_then(|arg| arg.const_str()?.parse().ok());
    match width {
        Some(width) => out.set_return(&PadintParams { width }),
        None => out.error("width must be a constant number in quotes"),
    }
}

fn padint_with_width_impl(args: &[InValue]) -> VdfReturn {
    match args.get(1) {
        Some(InValue::Int(n)) => VdfReturn::custom(n.to_le_bytes().to_vec()),
        Some(InValue::Null) => VdfReturn::null(),
        _ => VdfReturn::error("padint_with_width: expected INT"),
    }
}
/// `padint_sum_with_width('5', n)` sums `n` over a group and returns a
/// `padint(5)`. It uses the same hook as `padint_with_width`.
#[derive(Default)]
pub struct PadintSum {
    total: i64,
    seen: bool,
}

fn padint_sum_clear(state: &mut PadintSum) {
    *state = PadintSum::default();
}

fn padint_sum_acc(state: &mut PadintSum, args: &[InValue]) {
    if let Some(InValue::Int(n)) = args.get(1) {
        state.total += n;
        state.seen = true;
    }
}

fn padint_sum_result(state: &PadintSum) -> VdfReturn {
    if state.seen {
        VdfReturn::custom(state.total.to_le_bytes().to_vec())
    } else {
        VdfReturn::null()
    }
}

fn sdk_type_hook_panic(_args: BindArgs, _out: BindResult) {
    panic!("sdk_type_hook_panic");
}

// ── Extension registration ────────────────────────────────────────────────────

villagesql::extension! {
    funcs: [
        villagesql::func!(sdk_identity_int_impl, "sdk_identity_int",
            [villagesql::Type::Int] -> villagesql::Type::Int),
        villagesql::func!(sdk_identity_real_impl, "sdk_identity_real",
            [villagesql::Type::Real] -> villagesql::Type::Real),
        villagesql::func!(sdk_warn_if_negative_impl, "sdk_warn_if_negative",
            [villagesql::Type::Int] -> villagesql::Type::Int),
        villagesql::func!(sdk_repeat_impl, "sdk_repeat",
            [villagesql::Type::String, villagesql::Type::Int] -> villagesql::Type::String,
            prerun: sdk_repeat_check, buffer_size: 8),
        villagesql::func!(tvector_concat_impl, "tvector_concat",
            [villagesql::custom!("tvector"), villagesql::custom!("tvector")]
                -> villagesql::custom!("tvector"),
            deterministic: true, bind_and_check_types: tvector_concat_types),
        villagesql::varargs_func!(tvector_concat_impl, "tvector_concat_all",
            [..] -> villagesql::custom!("tvector"),
            deterministic: true, bind_and_check_types: tvector_concat_types),
        villagesql::func!(padint_with_width_impl, "padint_with_width",
            [villagesql::Type::String, villagesql::Type::Int] -> villagesql::custom!("padint"),
            deterministic: true, bind_and_check_types: padint_with_width_types),
        villagesql::agg_func!(padint_sum_result, "padint_sum_with_width",
            [villagesql::Type::String, villagesql::Type::Int] -> villagesql::custom!("padint"),
            state: PadintSum, clear: padint_sum_clear, accumulate: padint_sum_acc,
            bind_and_check_types: padint_with_width_types),
        villagesql::func!(sdk_identity_int_impl, "sdk_type_hook_panic",
            [villagesql::Type::Int] -> villagesql::Type::Int,
            bind_and_check_types: sdk_type_hook_panic),
        villagesql::agg_func!(sdk_len_sum_result, "sdk_len_sum",
            [villagesql::Type::String] -> villagesql::Type::Int,
            state: LenSum, clear: sdk_len_sum_clear, accumulate: sdk_len_sum_acc),
        villagesql::agg_func!(sdk_len_sum_result_panic, "sdk_len_sum_result_panic",
            [villagesql::Type::String] -> villagesql::Type::Int,
            state: LenSum, clear: sdk_len_sum_clear, accumulate: sdk_len_sum_acc),
        villagesql::agg_func!(sdk_len_sum_result, "sdk_len_sum_acc_panic",
            [villagesql::Type::String] -> villagesql::Type::Int,
            state: LenSum, clear: sdk_len_sum_clear, accumulate: sdk_len_sum_acc_panic),
        villagesql::agg_func!(sdk_len_sum_result, "sdk_len_sum_clear_panic",
            [villagesql::Type::String] -> villagesql::Type::Int,
            state: LenSum, clear: sdk_len_sum_clear_panic, accumulate: sdk_len_sum_acc),
        villagesql::agg_func!(sdk_agg_prerun_panic_result, "sdk_agg_prerun_panic",
            [villagesql::Type::String] -> villagesql::Type::Int,
            state: PanicDefault, clear: sdk_agg_prerun_panic_clear,
            accumulate: sdk_agg_prerun_panic_acc),
        villagesql::func!(tracked, "tracked_no_panic", [] -> villagesql::Type::Int,
            state: Tracked, prerun: tracked_prerun, postrun: tracked_postrun),
        villagesql::func!(tracked, "tracked_prerun_panic", [] -> villagesql::Type::Int,
            state: Tracked, prerun: tracked_prerun_panic, postrun: tracked_postrun),
        villagesql::func!(tracked_panic, "tracked_func_panic", [] -> villagesql::Type::Int,
            state: Tracked, prerun: tracked_prerun, postrun: tracked_postrun),
        villagesql::func!(tracked, "tracked_postrun_panic", [] -> villagesql::Type::Int,
            state: Tracked, prerun: tracked_prerun, postrun: tracked_postrun_panic),
        villagesql::func!(tracked, "tracked_postrun_err", [] -> villagesql::Type::Int,
            state: Tracked, prerun: tracked_prerun, postrun: tracked_postrun_err),
        villagesql::varargs_func!(tracked, "tracked_varargs_postrun_err", [..] -> villagesql::Type::Int,
            state: Tracked, prerun: tracked_prerun, postrun: tracked_postrun_err),
        villagesql::func!(drop_panic, "tracked_drop_panic", [] -> villagesql::Type::Int,
            state: DropPanic, prerun: drop_panic_prerun),
    ],
    types: [
        villagesql::custom_type!(
            type_name: "counter",
            persisted_length: 8,
            max_decode_buffer_length: 20,
            encode: counter_encode,
            decode: counter_decode,
            compare: counter_compare,
            hash: counter_hash,
            intrinsic_default_fn: counter_default,
        ),
        villagesql::custom_type!(
            type_name: "counter_panic_default",
            persisted_length: 8,
            max_decode_buffer_length: 20,
            encode: counter_encode,
            decode: counter_decode,
            compare: counter_compare,
            hash: counter_hash,
            intrinsic_default_fn: counter_panic_default,
        ),
        villagesql::custom_type!(
            type_name: "flag",
            persisted_length: 1,
            max_decode_buffer_length: 5,
            encode: flag_encode,
            decode: flag_decode,
            compare: flag_compare,
            default: "false",
        ),
        villagesql::parameterized_type!(
            type_name: "padint",
            max_persisted_length: 8,
            max_decode_buffer_length: 32,
            encode: padint_encode,
            decode: padint_decode,
            compare: padint_compare,
            int_to_params: padint_int_to_params,
            resolve_params: padint_resolve_params,
            params_type: PadintParams,
            hash: padint_hash,
            default: "0",
        ),
        villagesql::parameterized_type!(
            type_name: "tvector",
            max_persisted_length: 32768,
            max_decode_buffer_length: 131_072,
            encode: tvector_encode,
            decode: tvector_decode,
            compare: tvector_compare,
            int_to_params: tvector_int_to_params,
            resolve_params: tvector_resolve_params,
            params_type: TvectorParams,
            from_binary: tvector_from_binary,
            to_binary: tvector_to_binary,
            intrinsic_default_fn: tvector_default,
        ),
    ]
}

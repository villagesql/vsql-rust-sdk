//! Idiomatic wrapper for the `vsql::sys_var` capability.
//! Raw ABI is generated in villagesql-sys.
//!
//! Based on the server header `villagesql/sdk/include/villagesql/abi/preview/sys_var.h`.
//! This is a preview capability. The ABI is version-gated via the 'version' field
//! and may change in future versions.

use crate::preview::{Capability, RequiredCapability};
use crate::sys::{
    vef_preview_sys_var_t, vef_sys_var_desc_t, vef_sys_var_descriptor_list_t,
    vef_sys_var_on_change_func_t, VEF_PREVIEW_SYS_VAR_ABI_VERSION, VEF_PREVIEW_SYS_VAR_NAME,
};

// bindgen names the anonymous value union and its arms in sys_var.h as
// `vef_sys_var_desc_t__bindgen_ty_1[__bindgen_ty_N]` (because they're unnamed
// in C). Those synthesized names are not stable across header edits, so alias
// them to readable names here. `request()` uses the aliases, and a future
// renumber is a one-line fix confined to this block. Ideal long-term fix:
// name the union in the server header.
use crate::sys::{
    vef_sys_var_desc_t__bindgen_ty_1 as SysVarValue,
    vef_sys_var_desc_t__bindgen_ty_1__bindgen_ty_1 as SysVarBool,
    vef_sys_var_desc_t__bindgen_ty_1__bindgen_ty_2 as SysVarInt,
    vef_sys_var_desc_t__bindgen_ty_1__bindgen_ty_4 as SysVarStr,
    vef_var_type_t_VEF_VAR_BOOL as VEF_VAR_BOOL, vef_var_type_t_VEF_VAR_INT as VEF_VAR_INT,
    vef_var_type_t_VEF_VAR_STR as VEF_VAR_STR,
};

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicPtr, Ordering};

// ABI version tag the server matches against
const VTABLE_HASH: &[u8] = b"ver-2\0";

/// `capability_config` version tag the server matches against.
const CONFIG_HASH: &[u8] = b"ver-2\0";

/// Why a [`SysVarCapability`] call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SysVarError {
    /// The capability was not wired up. The server never populated the vtable,
    /// its function pointers are null, or its ABI version is older than this
    /// SDK requires.
    CapabilityUnavailable,
    /// The server reported an error, for example an unknown variable or a value
    /// of the wrong type.
    Failed,
}

impl std::fmt::Display for SysVarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SysVarError::CapabilityUnavailable => "sys_var capability is unavailable",
            SysVarError::Failed => "sys_var operation failed",
        })
    }
}

impl std::error::Error for SysVarError {}

/// One system variable an extension wants to declare.
///
/// The server prefixes every name with the extension's own, so a variable declared
/// here as `enabled` is read as `@@global.<extension>.enabled` and set with
/// `SET GLOBAL <extension>.enabled = ...`. `comment` is the text `SHOW VARIABLES`
/// displays.
///
/// `on_change` is optional in every variant; pass `None` when nothing needs to happen
/// at the moment a value is set.
pub enum SysVarSpec {
    /// A boolean variable, `ON` or `OFF` in SQL.
    Bool {
        /// Variable name, without the extension prefix the server adds.
        name: &'static CStr,
        /// Description shown by `SHOW VARIABLES`.
        comment: &'static CStr,
        /// Value the variable holds until someone sets it.
        default: bool,
        /// Called after the value changes, or `None` to ignore changes.
        on_change: vef_sys_var_on_change_func_t,
        /// Mark as SENSITIVE: hidden from SQL users without
        /// `SENSITIVE_VARIABLES_OBSERVER`, and encrypted by `SET PERSIST` when
        /// a keyring is loaded. Extension code can still read and set it.
        sensitive: bool,
    },
    /// An integer variable, constrained to a range the server enforces.
    Int {
        /// Variable name, without the extension prefix the server adds.
        name: &'static CStr,
        /// Description shown by `SHOW VARIABLES`.
        comment: &'static CStr,
        /// Value the variable holds until someone sets it.
        default: i64,
        /// Lower bound of the range the server enforces.
        min: i64,
        /// Upper bound of the range the server enforces.
        max: i64,
        /// Called after the value changes, or `None` to ignore changes.
        on_change: vef_sys_var_on_change_func_t,
        /// Mark as SENSITIVE: hidden from SQL users without
        /// `SENSITIVE_VARIABLES_OBSERVER`, and encrypted by `SET PERSIST` when
        /// a keyring is loaded. Extension code can still read and set it.
        sensitive: bool,
    },
    /// A string variable.
    Str {
        /// Variable name, without the extension prefix the server adds.
        name: &'static CStr,
        /// Description shown by `SHOW VARIABLES`.
        comment: &'static CStr,
        /// Value the variable holds until someone sets it. Must be valid UTF-8,
        /// or the extension fails to load: the server logs an error naming the
        /// variable.
        default: &'static CStr,
        /// Called after the value changes, or `None` to ignore changes.
        on_change: vef_sys_var_on_change_func_t,
        /// Mark as SENSITIVE: hidden from SQL users without
        /// `SENSITIVE_VARIABLES_OBSERVER`, and encrypted by `SET PERSIST` when
        /// a keyring is loaded. Extension code can still read and set it.
        sensitive: bool,
    },
}
/// The `vsql::sys_var` capability. Declare it as a `static` in your extension
/// and list it via `requires: [ &SYS_VAR ] `; the server populates it at load
/// time, after which [`SysVarCapability::get`] and [`SysVarCapability::set`] work
/// and the declared variables are registered.
pub struct SysVarCapability {
    /// Slot the server fills with its `vef_preview_sys_var_t*` vtable at load time.
    /// `AtomicPtr<T>` is layout-identical to `*mut T`, so handing its address to
    /// the server as `vtable_dest` is safe. The atomic makes it so the Rust side
    /// can read it without a data race.
    abi_: AtomicPtr<vef_preview_sys_var_t>,
    /// The system variables this capability declares.
    specs: &'static [SysVarSpec],
}

impl SysVarCapability {
    /// Create a `sys_var` capability declaring `specs`. Declare it as a `static`
    /// in your extension and list it via `requires: [&SYS_VAR]`.
    #[must_use]
    pub const fn new(specs: &'static [SysVarSpec]) -> Self {
        Self {
            abi_: AtomicPtr::new(std::ptr::null_mut()),
            specs,
        }
    }

    // The server-populated vtable, if the capability is available and new enough.
    fn vtable(&self) -> Result<&vef_preview_sys_var_t, SysVarError> {
        let ptr = self.abi_.load(Ordering::Acquire);
        if ptr.is_null() {
            return Err(SysVarError::CapabilityUnavailable);
        }
        // SAFETY: non-null slot was written by the server at load time and points
        // to a 'static vef_preview_sys_var_t the server owns.
        let vtable = unsafe { &*ptr };
        if vtable.version < VEF_PREVIEW_SYS_VAR_ABI_VERSION {
            return Err(SysVarError::CapabilityUnavailable);
        }
        Ok(vtable)
    }

    /// Read a system variable owned by `component_name` (an extension name),
    /// via the `vsql::sys_var` capability.
    ///
    /// On success, the server has written a newly `malloc`'d, NUL-terminated
    /// value string into `*val` and its length into `*val_len`.
    ///
    /// On `VillageSQL` 0.0.9 or later the value is always valid UTF-8. Older
    /// servers make no encoding guarantee, so keep a fallback (such as
    /// `to_string_lossy`) if you support them.
    ///
    /// # Errors
    /// - [`SysVarError::CapabilityUnavailable`]: preview disabled / not requested,
    ///   or the server's ABI is too old / `get` unset.
    /// - [`SysVarError::Failed`]: the server reported an error; `*val`/`*val_len`
    ///   are left untouched.
    ///
    /// # Safety
    /// - `component_name` and `name` must be valid, NUL-terminated C strings;
    ///   `val` and `val_len` must be valid, writable pointers — all valid for
    ///   the duration of the call.
    /// - `*val` is written **only** on `Ok(())`; you must then release it
    ///   with the C `free()`. On `Err`, do not read or free `*val` — it was not
    ///   written.
    pub unsafe fn get(
        &self,
        component_name: *const c_char,
        name: *const c_char,
        val: *mut *mut c_void,
        val_len: *mut usize,
    ) -> Result<(), SysVarError> {
        let get_fn = self
            .vtable()?
            .get
            .ok_or(SysVarError::CapabilityUnavailable)?;
        // SAFETY: server-provided function pointer; pointers valid for the call.
        // The C function returns `true` on error.
        if unsafe { get_fn(component_name, name, val, val_len) } {
            Err(SysVarError::Failed)
        } else {
            Ok(())
        }
    }

    /// Set a STRING, BOOL or DOUBLE system variable owned by `component_name`
    /// to `val`, via the `vsql::sys_var` capability. An INT variable cannot be
    /// set from a string; use [`set_int`](Self::set_int).
    ///
    /// `scope` selects persistence: `null` = running value only, `"PERSIST"` =
    /// running value + persisted, `"PERSIST_ONLY"` = persisted (applies on
    /// restart).
    ///
    /// # Errors
    /// - [`SysVarError::CapabilityUnavailable`]: preview disabled or not
    ///   requested, or the server's ABI is too old or `set` is unset.
    /// - [`SysVarError::Failed`]: the server reported an error, including when
    ///   `val` is not valid UTF-8 (`VillageSQL` 0.0.9 or later).
    ///
    /// # Safety
    /// `component_name`, `name`, and `val` must be valid, NUL-terminated C
    /// strings; `scope` must be null or a valid NUL-terminated C string — all
    /// valid for the duration of the call.
    pub unsafe fn set(
        &self,
        component_name: *const c_char,
        name: *const c_char,
        scope: *const c_char,
        val: *const c_char,
    ) -> Result<(), SysVarError> {
        let set_fn = self
            .vtable()?
            .set
            .ok_or(SysVarError::CapabilityUnavailable)?;
        // SAFETY: server-provided function pointer; pointers valid for the call.
        // The C function returns `true` on error.
        if unsafe { set_fn(component_name, name, scope, val) } {
            Err(SysVarError::Failed)
        } else {
            Ok(())
        }
    }

    /// Set an INT system variable owned by `component_name` to `val`, via the
    /// `vsql::sys_var` capability. An INT variable cannot be set from a string,
    /// so use this for INT and [`set`](Self::set) for every other type.
    ///
    /// # Errors
    /// - [`SysVarError::CapabilityUnavailable`]: preview disabled or not
    ///   requested, or the server's `sys_var` ABI is older than version 2,
    ///   which added this function.
    /// - [`SysVarError::Failed`]: the server reported an error.
    ///
    /// # Safety
    /// `component_name` and `name` must be valid, NUL-terminated C strings.
    /// `scope` must be null or a valid NUL-terminated C string - all valid for
    /// the duration of the call.
    pub unsafe fn set_int(
        &self,
        component_name: *const c_char,
        name: *const c_char,
        scope: *const c_char,
        val: i64,
    ) -> Result<(), SysVarError> {
        let set_int_fn = self
            .vtable()?
            .set_int
            .ok_or(SysVarError::CapabilityUnavailable)?;
        // SAFETY: server-provided function pointer; pointers valid for the call.
        // The C function returns `true` on error.
        if unsafe { set_int_fn(component_name, name, scope, val) } {
            Err(SysVarError::Failed)
        } else {
            Ok(())
        }
    }
}

/// Build the server-facing descriptor for one variable, leaking storage for
/// its current value. The server keeps the descriptor for the extension's
/// lifetime, so nothing here is freed.
fn descriptor(spec: &SysVarSpec) -> vef_sys_var_desc_t {
    let (name, comment, on_change, sensitive, type_, value) = match spec {
        SysVarSpec::Bool {
            name,
            comment,
            default,
            on_change,
            sensitive,
        } => {
            let value_ptr: *mut bool = Box::into_raw(Box::new(*default));
            (
                name,
                comment,
                on_change,
                sensitive,
                VEF_VAR_BOOL,
                SysVarValue {
                    boolean: SysVarBool {
                        value_ptr,
                        def_val: *default,
                    },
                },
            )
        }
        SysVarSpec::Int {
            name,
            comment,
            default,
            min,
            max,
            on_change,
            sensitive,
        } => {
            let value_ptr: *mut i64 = Box::into_raw(Box::new(*default));
            (
                name,
                comment,
                on_change,
                sensitive,
                VEF_VAR_INT,
                SysVarValue {
                    integer: SysVarInt {
                        value_ptr,
                        def_val: *default,
                        min_val: *min,
                        max_val: *max,
                    },
                },
            )
        }
        SysVarSpec::Str {
            name,
            comment,
            default,
            on_change,
            sensitive,
        } => {
            let value_ptr: *mut *mut c_char =
                Box::into_raw(Box::new(std::ptr::null_mut::<c_char>()));
            (
                name,
                comment,
                on_change,
                sensitive,
                VEF_VAR_STR,
                SysVarValue {
                    str_: SysVarStr {
                        value_ptr,
                        def_val: default.as_ptr(),
                    },
                },
            )
        }
    };
    vef_sys_var_desc_t {
        name: name.as_ptr(),
        comment: comment.as_ptr(),
        type_,
        on_change: *on_change,
        sensitive: *sensitive,
        __bindgen_anon_1: value,
    }
}

impl Capability for &'static SysVarCapability {
    /// Build the registration entry the server resolves at load time, declaring
    /// this capability's system variables.
    ///
    /// # Panics
    /// Panics if the number of declared variables exceeds `u32::MAX`.
    fn request(self) -> RequiredCapability {
        // Everything allocated here (value storage, descriptors, the pointer
        // array, and the list) is deliberately leaked with `Box::into_raw`: the
        // server keeps `capability_config` for the extension's lifetime, so it
        // must outlive this call and is intentionally NOT freed in
        // `free_registration`.
        let mut desc_ptrs: Vec<*const vef_sys_var_desc_t> = Vec::with_capacity(self.specs.len());
        for spec in self.specs {
            let desc_ptr: *const vef_sys_var_desc_t = Box::into_raw(Box::new(descriptor(spec)));
            desc_ptrs.push(desc_ptr);
        }

        // Leak the array of pointers. Get its base pointer and count.
        let var_count = u32::try_from(desc_ptrs.len()).expect("variable count exceeds u32");
        let vars_ptr = Box::into_raw(desc_ptrs.into_boxed_slice())
            .cast::<*const vef_sys_var_desc_t>()
            .cast_const();

        // Leak the descriptor list.
        let list = vef_sys_var_descriptor_list_t {
            vars: vars_ptr,
            var_count,
        };
        let list_ptr: *const vef_sys_var_descriptor_list_t = Box::into_raw(Box::new(list));

        RequiredCapability {
            name: VEF_PREVIEW_SYS_VAR_NAME.as_ptr().cast::<c_char>(),
            vtable_hash: VTABLE_HASH.as_ptr().cast::<c_char>(),
            vtable_dest: self.abi_.as_ptr().cast::<*mut c_void>(),
            capability_config_hash: CONFIG_HASH.as_ptr().cast::<c_char>(),
            capability_config: list_ptr.cast::<c_void>(),
        }
    }
}

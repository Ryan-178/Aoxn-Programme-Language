//! Runtime reflection (unreleased, language-gaps A4): the builtin surface.
//!
//! This module is the single Rust-side source of truth for the NAMES of the
//! reflection layer. The checker uses it to route calls, codegen uses it to
//! decide which functions may raise through the error slot, and the notes in
//! `docs/reflection-notes.md` list the same names. `selfhost/parser.ax` keeps
//! its own refusal list (it cannot import Rust) and refuses every one of
//! these BY NAME together with the two reflection types.
//!
//! The implementation is split by pipeline stage:
//!
//! * `typecheck.rs` checks every call (arity, argument types, struct/enum
//!   distinctions, lvalue rules) and is where "unknown / wrong-type" becomes
//!   a named compile diagnostic.
//! * `codegen_c.rs` registers the static metadata descriptors a program
//!   touches and emits the C tables plus the small runtime helpers. Anything
//!   that survives to run time (field names, indexes, the active enum
//!   variant) is checked at run time and reports through the ordinary
//!   catchable error slot (`raise`/`try`), never by misreading a union.
//!
//! A program that spells none of the names below (and neither `TypeInfo` nor
//! `ReflectValue`) emits byte-identical C: every table, helper and the
//! error slot itself are emitted only when a reflection builtin or type was
//! actually used.

/// Every reflection builtin, in documentation order:
/// type queries, struct field access, and the boxed `ReflectValue` layer.
pub const BUILTIN_NAMES: &[&str] = &[
    // ---- runtime type descriptor queries ----
    "type_of",
    "type_name",
    "type_kind",
    "type_size",
    "field_count",
    "field_name",
    "field_kind",
    "field_type",
    "field_index",
    "variant_count",
    "variant_name",
    "variant_arity",
    "variant_field_name",
    "variant_field_kind",
    "variant_field_type",
    "variant_index",
    "elem_type",
    "array_len",
    "tuple_len",
    "tuple_type",
    "fn_param_count",
    "fn_param_type",
    "fn_ret_type",
    // ---- value-level struct field access (by dynamic name) ----
    "has_field",
    "get_field_int",
    "get_field_float",
    "get_field_bool",
    "get_field_str",
    "set_field_int",
    "set_field_float",
    "set_field_bool",
    "set_field_str",
    // ---- boxed runtime values ----
    "reflect",
    "reflect_type",
    "reflect_kind",
    "reflect_int",
    "reflect_float",
    "reflect_bool",
    "reflect_str",
    "reflect_len",
    "reflect_field",
    "reflect_elem",
    "reflect_variant_index",
    "reflect_variant_name",
    "reflect_variant_field",
    "reflect_has_field",
    "reflect_is_none",
    "reflect_unwrap",
    "reflect_set_field",
];

/// The reflection builtins that can set the runtime error slot (a dynamic
/// field/index/variant/kind did not match). A function calling one of these
/// is a raiser for propagation purposes, so `try`/`except` catches it and
/// `with` cleanup still runs. The remaining builtins are total.
pub const FALLIBLE_BUILTINS: &[&str] = &[
    "field_name",
    "field_kind",
    "field_type",
    "variant_name",
    "variant_arity",
    "variant_field_name",
    "variant_field_kind",
    "variant_field_type",
    "elem_type",
    "tuple_type",
    "fn_param_type",
    "fn_ret_type",
    "get_field_int",
    "get_field_float",
    "get_field_bool",
    "get_field_str",
    "set_field_int",
    "set_field_float",
    "set_field_bool",
    "set_field_str",
    "reflect_int",
    "reflect_float",
    "reflect_bool",
    "reflect_str",
    "reflect_len",
    "reflect_field",
    "reflect_elem",
    "reflect_variant_name",
    "reflect_variant_field",
    "reflect_is_none",
    "reflect_unwrap",
    "reflect_set_field",
];

/// The two type names the reflection layer adds to the type grammar
/// (`TypeInfo`, the opaque runtime type descriptor; `ReflectValue`, the boxed
/// any-value handle). Both are spelled like `Any`: a capitalised builtin type
/// name, identifier-led so `TypeInfo.x` keeps naming a module/struct path.
pub const TYPE_NAMES: &[&str] = &["TypeInfo", "ReflectValue"];

/// Is `name` a reflection builtin? (Calls only — the names stay ordinary
/// identifiers in every other position, exactly like `len`/`any_wrap`.)
pub fn is_builtin(name: &str) -> bool {
    BUILTIN_NAMES.contains(&name)
}

/// Can a call to this reflection builtin set the runtime error slot?
pub fn may_raise(name: &str) -> bool {
    FALLIBLE_BUILTINS.contains(&name)
}

/// Is `name` one of the reflection type names?
pub fn is_type_name(name: &str) -> bool {
    TYPE_NAMES.contains(&name)
}

//! The C-emitting backend (the compiler's only backend since v0.29.0).
//!
//! Walks the typechecked AST and emits ISO C99 text, compiled to a native
//! object by the clang toolchain (first shipped as an experimental backend in
//! v0.27.1; the LLVM backend was removed in v0.29.0 — see
//! docs/llvm-independence-report.md). The mapping rests on two observations
//! from the LLVM backend's discipline:
//!
//! * Aggregates are already "addresses + explicit copies" there, which is
//!   exactly C's struct value semantics — so structs map to C structs and
//!   arrays are wrapped in single-field structs (`typedef struct { T data[N]; }`)
//!   to become C values (copy on assignment / param / return, like LLVM's
//!   pointer+sret ABI but spelled natively).
//! * The used LLVM subset (`nsw` arithmetic, `inbounds` GEP, string ops via
//!   the C runtime) has the same UB and the same runtime as plain C.
//!
//! No C standard header is included: the runtime surface the generated code
//! touches is expressed with clang `__builtin_*` forms, and every other C
//! function is declared in the same Aoxn-`extern` shape the LLVM backend uses
//! (`int` is 8 bytes; pointers arrive as `long long`). This keeps generated
//! declarations conflict-free with Aoxn programs that declare the same
//! functions themselves (e.g. stdlib's `malloc`).
//!
//! Known divergences from the removed LLVM backend (all documented in
//! docs/llvm-independence-report.md): C leaves evaluation order between
//! operands/arguments unspecified (Aoxn's spec does not pin it either), and
//! mangled generic names (`sort.i.8` -> `sort_i_8`) can theoretically collide
//! with a user function of the same spelling.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use crate::ast::*;
use crate::hashing::FastBuild;
use crate::Diag;

type Locals = HashMap<String, Type, FastBuild>;

/// C identifiers that must not be emitted as-is: keywords, the generated
/// entry point, and the C runtime names the backend may reference. User
/// names hitting this list (or starting with the generator's `ax_`/`aoxn_`
/// prefixes) get a `_ax` suffix.
pub(crate) const C_KEYWORDS: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
    "union", "unsigned", "void", "volatile", "while", "_Bool", "_Complex", "_Imaginary",
];

/// C runtime functions the backend itself may call (always reserved so user
/// locals can never shadow them), mirroring `is_len_safe_extern` + the raw
/// names stdlib declares.
const RUNTIME_NAMES: &[&str] = &[
    "malloc", "free", "realloc", "memcpy", "memset", "strlen", "strcmp", "strncmp", "snprintf",
    "printf", "puts", "_setmode", "fopen", "fread", "fwrite", "fseek", "ftell", "fclose",
    "system", "calloc", "CreateThread", "pthread_create",
];

/// Runtime reflection helpers (unreleased, language-gaps A4), emitted only
/// when `used_reflect` is set. No header is included: allocation, copying and
/// formatting go through the same `__builtin_*` surface the rest of the
/// generated C uses. Every fallible lookup reports through the ordinary
/// `ax_err_msg` / `ax_err_pending` slot, so a dynamic field name, index,
/// variant or kind that does not match is a CATCHABLE runtime error — never
/// a misread union or an out-of-bounds read.
const REFLECT_HELPERS: &str = r##"/* runtime reflection helpers: descriptors -> answers.
   Error reporting is FIRST-ERROR-WINS: once a lookup has set the slot, a
   later operation in the same expression must not overwrite the message
   with a derived wrong-kind error (it still returns its safe fallback). */
static void ax_reflect_err(const char* msg) { if (!ax_err_pending) { ax_err_msg = (char*)msg; ax_err_pending = 1; } }
static void ax_reflect_err2(const char* a, const char* b, const char* c) {
    if (ax_err_pending) return;
    unsigned long long la = (unsigned long long)__builtin_strlen(a);
    unsigned long long lb = (unsigned long long)__builtin_strlen(b);
    unsigned long long lc = (unsigned long long)__builtin_strlen(c);
    char* buf = (char*)__builtin_malloc(la + lb + lc + 1);
    __builtin_memcpy(buf, a, la);
    __builtin_memcpy(buf + la, b, lb);
    __builtin_memcpy(buf + la + lb, c, lc);
    buf[la + lb + lc] = 0;
    ax_err_msg = buf; ax_err_pending = 1;
}
static void ax_reflect_err_index(const char* what, long long i, const struct ax_typeinfo* t) {
    if (ax_err_pending) return;
    char* buf = (char*)__builtin_malloc(192);
    __builtin_snprintf(buf, 192, "reflection: %s index %lld is out of range for type %s", what, i, t->name);
    ax_err_msg = buf; ax_err_pending = 1;
}
static void ax_reflect_err_field(const char* name, const struct ax_typeinfo* t) {
    if (ax_err_pending) return;
    char* buf = (char*)__builtin_malloc(256);
    __builtin_snprintf(buf, 256, "reflection: no field '%s' on type %s", name, t->name);
    ax_err_msg = buf; ax_err_pending = 1;
}
static void ax_reflect_err_kind(const char* what, const char* want, const char* got) {
    if (ax_err_pending) return;
    char* buf = (char*)__builtin_malloc(256);
    __builtin_snprintf(buf, 256, "reflection: %s requires a field of kind '%s', found '%s'", what, want, got);
    ax_err_msg = buf; ax_err_pending = 1;
}
static const struct ax_fieldinfo* ax_ti_field_by_name(const struct ax_typeinfo* t, char* name) {
    for (long long i = 0; i < t->field_count; i++)
        if (__builtin_strcmp(t->fields[i].name, name) == 0) return &t->fields[i];
    return 0;
}
static const struct ax_fieldinfo* ax_ti_field_at(const struct ax_typeinfo* t, long long i) {
    if (i < 0 || i >= t->field_count) { ax_reflect_err_index("field", i, t); return 0; }
    return &t->fields[i];
}
static const struct ax_variantinfo* ax_ti_variant_at(const struct ax_typeinfo* t, long long i) {
    if (i < 0 || i >= t->variant_count) { ax_reflect_err_index("variant", i, t); return 0; }
    return &t->variants[i];
}
static const struct ax_fieldinfo* ax_ti_variant_field_at(const struct ax_typeinfo* t, long long vi, long long fi) {
    const struct ax_variantinfo* v = ax_ti_variant_at(t, vi);
    if (!v) return 0;
    if (fi < 0 || fi >= v->field_count) { ax_reflect_err_index("variant field", fi, t); return 0; }
    return &v->fields[fi];
}
static char* ax_ti_name(const struct ax_typeinfo* t) { return t->name; }
static char* ax_ti_kind(const struct ax_typeinfo* t) { return t->kind; }
static long long ax_ti_size(const struct ax_typeinfo* t) { return t->size; }
static long long ax_ti_field_count(const struct ax_typeinfo* t) { return t->field_count; }
static char* ax_ti_field_name(const struct ax_typeinfo* t, long long i) {
    const struct ax_fieldinfo* f = ax_ti_field_at(t, i);
    return f ? f->name : "";
}
static char* ax_ti_field_kind(const struct ax_typeinfo* t, long long i) {
    const struct ax_fieldinfo* f = ax_ti_field_at(t, i);
    return f ? f->type->kind : "";
}
static const struct ax_typeinfo* ax_ti_field_type(const struct ax_typeinfo* t, long long i) {
    const struct ax_fieldinfo* f = ax_ti_field_at(t, i);
    return f ? f->type : t;
}
static long long ax_ti_field_index(const struct ax_typeinfo* t, char* name) {
    const struct ax_fieldinfo* f = ax_ti_field_by_name(t, name);
    return f ? (long long)(f - t->fields) : -1;
}
static long long ax_ti_variant_count(const struct ax_typeinfo* t) { return t->variant_count; }
static char* ax_ti_variant_name(const struct ax_typeinfo* t, long long i) {
    const struct ax_variantinfo* v = ax_ti_variant_at(t, i);
    return v ? v->name : "";
}
static long long ax_ti_variant_arity(const struct ax_typeinfo* t, long long i) {
    const struct ax_variantinfo* v = ax_ti_variant_at(t, i);
    return v ? v->field_count : 0;
}
static char* ax_ti_variant_field_name(const struct ax_typeinfo* t, long long vi, long long fi) {
    const struct ax_fieldinfo* f = ax_ti_variant_field_at(t, vi, fi);
    return f ? f->name : "";
}
static char* ax_ti_variant_field_kind(const struct ax_typeinfo* t, long long vi, long long fi) {
    const struct ax_fieldinfo* f = ax_ti_variant_field_at(t, vi, fi);
    return f ? f->type->kind : "";
}
static const struct ax_typeinfo* ax_ti_variant_field_type(const struct ax_typeinfo* t, long long vi, long long fi) {
    const struct ax_fieldinfo* f = ax_ti_variant_field_at(t, vi, fi);
    return f ? f->type : t;
}
static long long ax_ti_variant_index(const struct ax_typeinfo* t, char* name) {
    for (long long i = 0; i < t->variant_count; i++)
        if (__builtin_strcmp(t->variants[i].name, name) == 0) return i;
    return -1;
}
static const struct ax_typeinfo* ax_ti_elem_type(const struct ax_typeinfo* t) {
    if (!t->elem) {
        ax_reflect_err2("reflection: elem_type requires an array, dict, set or nullable, found kind '", t->kind, "'");
        return t;
    }
    return t->elem;
}
static long long ax_ti_array_len(const struct ax_typeinfo* t) { return t->array_len; }
static long long ax_ti_tuple_len(const struct ax_typeinfo* t) { return t->tuple_len; }
static const struct ax_typeinfo* ax_ti_tuple_type(const struct ax_typeinfo* t, long long i) {
    if (i < 0 || i >= t->tuple_len) {
        if (t->tuple_len == 0) ax_reflect_err2("reflection: tuple_type requires a tuple, found kind '", t->kind, "'");
        else ax_reflect_err_index("tuple element", i, t);
        return t;
    }
    return t->tuple_elems[i];
}
static long long ax_ti_fn_param_count(const struct ax_typeinfo* t) { return t->param_count; }
static const struct ax_typeinfo* ax_ti_fn_param_type(const struct ax_typeinfo* t, long long i) {
    if (i < 0 || i >= t->param_count) {
        if (t->param_count == 0 && !t->ret) ax_reflect_err2("reflection: fn_param_type requires a function type, found kind '", t->kind, "'");
        else ax_reflect_err_index("function parameter", i, t);
        return t;
    }
    return t->param_types[i];
}
static const struct ax_typeinfo* ax_ti_fn_ret_type(const struct ax_typeinfo* t) {
    if (!t->ret) {
        ax_reflect_err2("reflection: fn_ret_type requires a function type, found kind '", t->kind, "'");
        return t;
    }
    return t->ret;
}
static void* ax_ti_field_addr(const struct ax_typeinfo* t, void* base, char* name, const char* what, const char* want_kind) {
    const struct ax_fieldinfo* f = ax_ti_field_by_name(t, name);
    if (!f) { ax_reflect_err_field(name, t); return 0; }
    if (__builtin_strcmp(f->type->kind, want_kind) != 0) { ax_reflect_err_kind(what, want_kind, f->type->kind); return 0; }
    return (void*)((char*)base + f->offset);
}
static long long ax_ti_get_int(const struct ax_typeinfo* t, void* base, char* name, const char* what) {
    void* p = ax_ti_field_addr(t, base, name, what, "int");
    return p ? *(long long*)p : 0;
}
static double ax_ti_get_float(const struct ax_typeinfo* t, void* base, char* name, const char* what) {
    void* p = ax_ti_field_addr(t, base, name, what, "float");
    return p ? *(double*)p : 0.0;
}
static long long ax_ti_get_bool(const struct ax_typeinfo* t, void* base, char* name, const char* what) {
    void* p = ax_ti_field_addr(t, base, name, what, "bool");
    return p ? (long long)(*(int*)p) : 0;
}
static char* ax_ti_get_str(const struct ax_typeinfo* t, void* base, char* name, const char* what) {
    void* p = ax_ti_field_addr(t, base, name, what, "string");
    return p ? *(char**)p : "";
}
static void ax_ti_set_int(const struct ax_typeinfo* t, void* base, char* name, long long v) {
    void* p = ax_ti_field_addr(t, base, name, "set_field_int", "int");
    if (p) *(long long*)p = v;
}
static void ax_ti_set_float(const struct ax_typeinfo* t, void* base, char* name, double v) {
    void* p = ax_ti_field_addr(t, base, name, "set_field_float", "float");
    if (p) *(double*)p = v;
}
static void ax_ti_set_bool(const struct ax_typeinfo* t, void* base, char* name, long long v) {
    void* p = ax_ti_field_addr(t, base, name, "set_field_bool", "bool");
    if (p) *(int*)p = (int)v;
}
static void ax_ti_set_str(const struct ax_typeinfo* t, void* base, char* name, char* v) {
    void* p = ax_ti_field_addr(t, base, name, "set_field_str", "string");
    if (p) *(char**)p = v;
}
static struct ax_reflect* ax_reflect_box(const struct ax_typeinfo* ti, void* src) {
    struct ax_reflect* r = (struct ax_reflect*)__builtin_malloc(sizeof(struct ax_reflect));
    r->ti = ti;
    long long sz = ti->size;
    r->data = __builtin_malloc((unsigned long long)(sz > 0 ? sz : 1));
    if (sz > 0) __builtin_memcpy(r->data, src, (unsigned long long)sz);
    return r;
}
static const struct ax_typeinfo* ax_reflect_type(struct ax_reflect* r) { return r->ti; }
static char* ax_reflect_kind(struct ax_reflect* r) { return r->ti->kind; }
static long long ax_reflect_int(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "int") != 0) {
        ax_reflect_err2("reflection: reflect_int requires an int value, found kind '", r->ti->kind, "'");
        return 0;
    }
    return *(long long*)r->data;
}
static double ax_reflect_float(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "float") != 0) {
        ax_reflect_err2("reflection: reflect_float requires a float value, found kind '", r->ti->kind, "'");
        return 0.0;
    }
    return *(double*)r->data;
}
static long long ax_reflect_bool(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "bool") != 0) {
        ax_reflect_err2("reflection: reflect_bool requires a bool value, found kind '", r->ti->kind, "'");
        return 0;
    }
    return (long long)(*(int*)r->data);
}
static char* ax_reflect_str(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "string") != 0) {
        ax_reflect_err2("reflection: reflect_str requires a string value, found kind '", r->ti->kind, "'");
        return "";
    }
    return *(char**)r->data;
}
static long long ax_reflect_len(struct ax_reflect* r) {
    const struct ax_typeinfo* t = r->ti;
    if (__builtin_strcmp(t->kind, "array") == 0) return t->array_len;
    if (__builtin_strcmp(t->kind, "tuple") == 0) return t->tuple_len;
    if (__builtin_strcmp(t->kind, "string") == 0) return (long long)__builtin_strlen(*(char**)r->data);
    ax_reflect_err2("reflection: reflect_len requires an array, tuple or string, found kind '", t->kind, "'");
    return 0;
}
static long long ax_reflect_variant_index(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "enum") != 0) return -1;
    return *(long long*)(*(void**)r->data);
}
static char* ax_reflect_variant_name(struct ax_reflect* r) {
    const struct ax_typeinfo* t = r->ti;
    if (__builtin_strcmp(t->kind, "enum") != 0) {
        ax_reflect_err2("reflection: reflect_variant_name requires an enum, found kind '", t->kind, "'");
        return "";
    }
    long long tag = *(long long*)(*(void**)r->data);
    if (tag < 0 || tag >= t->variant_count) { ax_reflect_err_index("variant", tag, t); return ""; }
    return t->variants[tag].name;
}
static long long ax_reflect_is_none(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "nullable") != 0) {
        ax_reflect_err2("reflection: reflect_is_none requires a nullable, found kind '", r->ti->kind, "'");
        return 0;
    }
    return (*(int*)((char*)r->data + r->ti->tag_offset) == 0) ? 1 : 0;
}
static struct ax_reflect* ax_reflect_unwrap(struct ax_reflect* r) {
    if (__builtin_strcmp(r->ti->kind, "nullable") != 0) {
        ax_reflect_err2("reflection: reflect_unwrap requires a nullable, found kind '", r->ti->kind, "'");
        return r;
    }
    if (*(int*)((char*)r->data + r->ti->tag_offset) == 0) {
        ax_reflect_err("reflection: unwrap of None");
        return r;
    }
    return ax_reflect_box(r->ti->elem, r->data);
}
static struct ax_reflect* ax_reflect_field(struct ax_reflect* r, char* name) {
    const struct ax_typeinfo* t = r->ti;
    if (__builtin_strcmp(t->kind, "struct") == 0) {
        const struct ax_fieldinfo* f = ax_ti_field_by_name(t, name);
        if (!f) { ax_reflect_err_field(name, t); return r; }
        return ax_reflect_box(f->type, (char*)r->data + f->offset);
    }
    if (__builtin_strcmp(t->kind, "enum") == 0) {
        void* e = *(void**)r->data;
        long long tag = *(long long*)e;
        if (tag < 0 || tag >= t->variant_count) { ax_reflect_err_index("variant", tag, t); return r; }
        const struct ax_variantinfo* v = &t->variants[tag];
        for (long long i = 0; i < v->field_count; i++)
            if (__builtin_strcmp(v->fields[i].name, name) == 0)
                return ax_reflect_box(v->fields[i].type, (char*)e + v->fields[i].offset);
        ax_reflect_err_field(name, t);
        return r;
    }
    ax_reflect_err2("reflection: reflect_field requires a struct or enum, found kind '", t->kind, "'");
    return r;
}
static struct ax_reflect* ax_reflect_elem(struct ax_reflect* r, long long i) {
    const struct ax_typeinfo* t = r->ti;
    if (__builtin_strcmp(t->kind, "array") == 0) {
        if (i < 0 || i >= t->array_len) { ax_reflect_err_index("array element", i, t); return r; }
        return ax_reflect_box(t->elem, (char*)r->data + i * t->elem->size);
    }
    if (__builtin_strcmp(t->kind, "tuple") == 0) {
        if (i < 0 || i >= t->tuple_len) { ax_reflect_err_index("tuple element", i, t); return r; }
        return ax_reflect_box(t->tuple_elems[i], (char*)r->data + t->tuple_offsets[i]);
    }
    ax_reflect_err2("reflection: reflect_elem requires an array or tuple, found kind '", t->kind, "'");
    return r;
}
static struct ax_reflect* ax_reflect_variant_field(struct ax_reflect* r, long long i) {
    const struct ax_typeinfo* t = r->ti;
    if (__builtin_strcmp(t->kind, "enum") != 0) {
        ax_reflect_err2("reflection: reflect_variant_field requires an enum, found kind '", t->kind, "'");
        return r;
    }
    void* e = *(void**)r->data;
    long long tag = *(long long*)e;
    if (tag < 0 || tag >= t->variant_count) { ax_reflect_err_index("variant", tag, t); return r; }
    const struct ax_variantinfo* v = &t->variants[tag];
    if (i < 0 || i >= v->field_count) { ax_reflect_err_index("variant field", i, t); return r; }
    return ax_reflect_box(v->fields[i].type, (char*)e + v->fields[i].offset);
}
static long long ax_reflect_has_field(struct ax_reflect* r, char* name) {
    const struct ax_typeinfo* t = r->ti;
    if (__builtin_strcmp(t->kind, "struct") == 0) return ax_ti_field_by_name(t, name) != 0;
    if (__builtin_strcmp(t->kind, "enum") == 0) {
        void* e = *(void**)r->data;
        long long tag = *(long long*)e;
        if (tag < 0 || tag >= t->variant_count) return 0;
        const struct ax_variantinfo* v = &t->variants[tag];
        for (long long i = 0; i < v->field_count; i++)
            if (__builtin_strcmp(v->fields[i].name, name) == 0) return 1;
    }
    return 0;
}
static void ax_reflect_set_field(struct ax_reflect* r, char* name, struct ax_reflect* v) {
    const struct ax_typeinfo* t = r->ti;
    const struct ax_fieldinfo* f = 0;
    void* base = 0;
    if (__builtin_strcmp(t->kind, "struct") == 0) {
        f = ax_ti_field_by_name(t, name);
        base = (void*)r->data;
    } else if (__builtin_strcmp(t->kind, "enum") == 0) {
        void* e = *(void**)r->data;
        long long tag = *(long long*)e;
        if (tag < 0 || tag >= t->variant_count) { ax_reflect_err_index("variant", tag, t); return; }
        const struct ax_variantinfo* var = &t->variants[tag];
        for (long long i = 0; i < var->field_count; i++)
            if (__builtin_strcmp(var->fields[i].name, name) == 0) f = &var->fields[i];
        base = e;
    } else {
        ax_reflect_err2("reflection: reflect_set_field requires a struct or enum, found kind '", t->kind, "'");
        return;
    }
    if (!f) { ax_reflect_err_field(name, t); return; }
    if (f->type != v->ti) { ax_reflect_err("reflection: reflect_set_field value has a different type than the field"); return; }
    __builtin_memcpy((char*)base + f->offset, v->data, (unsigned long long)f->type->size);
}

"##;

struct FnSig {
    c_name: String,
    ret: Type,
    /// parameter types, kept so a function used as a VALUE can be typed
    /// (`Type::FnPtr`) without re-reading the AST (v0.40.0)
    params: Vec<Type>,
    /// default value expressions, positionally aligned with `params` (v0.51.0).
    /// `None` on a parameter that has none. The C prototype keeps every
    /// parameter; a call site that omits a trailing one emits its default
    /// here, so a program spelling no default emits byte-identical C.
    defaults: Vec<Option<Expr>>,
}

/// does this type mention `generator[T]` anywhere? Used to decide, BEFORE any
/// emission, whether the `ax_gen` runtime typedef must be emitted ahead of the
/// type definitions (a struct field of type `generator[T]` spells `ax_gen*`).
fn mentions_generator(t: &Type) -> bool {
    match t {
        Type::Generator(_) => true,
        Type::Opt(i) | Type::Dict(i) | Type::Set(i) | Type::Ref(i) | Type::Array { elem: i, .. } => mentions_generator(i),
        Type::Tuple(es) => es.iter().any(mentions_generator),
        Type::FnPtr { ret, params } => mentions_generator(ret) || params.iter().any(mentions_generator),
        _ => false,
    }
}

/// which functions can raise, directly or through a callee (v0.40.0)? The
/// payload is a string, so the runtime slot is two statics and the unwind is
/// a `goto` — but every frame between the raise and the handler must check
/// the slot, which needs this set. Keyed by the SOURCE name, so generic
/// instances (whose calls spell the generic's name) resolve naturally.
#[cfg(test)]
fn compute_fn_raises(program: &Program) -> HashSet<String> {
    compute_fn_raises_with(program, &HashSet::new())
}

/// `gen_sites` (unreleased, language-gaps C3): the AST addresses the checker
/// recorded for generator consumption — `Stmt::For` nodes iterating a
/// generator and `next(g)` calls. Stepping a generator runs its body inside
/// the CALLER's frame, so the step may set the error slot; every site is
/// therefore treated as raising (it gets a pending check, and the function
/// gets an unwind target when it has none yet).
fn compute_fn_raises_with(program: &Program, gen_sites: &HashSet<usize>) -> HashSet<String> {
    let mut raises = HashSet::new();
    let mut pending = Vec::new();
    let mut scans = Vec::with_capacity(program.funcs.len());
    // A monomorphized instance is named `base.<slug>` (see typecheck::mangle),
    // but a CALL to it still spells the BASE name in the AST (only the emitter's
    // `call_map` rewrites it at emission time). The self-hosted emitter scans
    // the generic template node under its base name, so the two emitters only
    // agree if a raiser instance registers its base name too (e.g. a generic
    // `binary_search` whose body divides). Register both; callers that name
    // either spelling are then found.
    let register = |set: &mut HashSet<String>, pending: &mut Vec<String>, name: &str| -> bool {
        let mut added = false;
        if set.insert(name.to_string()) {
            pending.push(name.to_string());
            added = true;
        }
        if let Some((base, _)) = name.split_once('.') {
            if set.insert(base.to_string()) {
                pending.push(base.to_string());
                added = true;
            }
        }
        added
    };
    for f in &program.funcs {
        let (direct, calls) = scan_fn_body_with(f, gen_sites);
        if direct {
            register(&mut raises, &mut pending, &f.name);
        }
        // expand method / operator wildcards against every function whose
        // name ends in `.<suffix>`: a method call's target depends on the
        // receiver's static type, and an overloaded operator's on the left
        // operand's type — neither is tracked by this scan. `#proto` means
        // "any `<Type>.<proto>` method" (an operator use; over-approximates
        // when several structs define the same protocol, which at worst adds
        // one untaken pending check).
        let all_names: Vec<String> = program.funcs.iter().map(|g| g.name.clone()).collect();
        let mut expanded = Vec::with_capacity(calls.len());
        for c in calls {
            let wild = c.strip_prefix("*.").or_else(|| c.strip_prefix('#'));
            if let Some(meth) = wild {
                let suffix = format!(".{meth}");
                for n in &all_names {
                    if n.ends_with(&suffix) {
                        expanded.push(n.clone());
                    }
                }
            } else {
                expanded.push(c);
            }
        }
        scans.push((f.name.as_str(), expanded));
    }
    // Most existing programs (including the self-host) have no raisers.
    // Do not construct an unused reverse graph for them.
    if pending.is_empty() {
        return raises;
    }
    let mut callers: HashMap<String, Vec<&str>> = HashMap::new();
    for (caller, calls) in scans {
        for callee in calls {
            callers.entry(callee).or_default().push(caller);
        }
    }
    // Walk reverse call edges once instead of rescanning the entire graph
    // until a fixpoint. The old scan was quadratic on long forward chains,
    // and its cost depended on HashMap's randomized iteration order. Mark on
    // enqueue: recursion, diamonds and duplicate call sites visit each edge
    // at most once. Only set membership is observable by emission.
    while let Some(callee) = pending.pop() {
        if let Some(parents) = callers.get(&callee) {
            for &caller in parents {
                if raises.insert(caller.to_owned()) {
                    pending.push(caller.to_owned());
                }
            }
        }
    }
    raises
}

/// one function body: does it raise (outside a caught `try`), and which
/// names does it call? A raise inside a try body is caught by that try's
/// handler, so it does not make the function a raiser — the handler's own
/// raises do (its body is walked normally).
#[cfg(test)]
fn scan_fn_body(f: &FnDecl) -> (bool, Vec<String>) {
    scan_fn_body_with(f, &HashSet::new())
}

fn scan_fn_body_with(f: &FnDecl, gen_sites: &HashSet<usize>) -> (bool, Vec<String>) {
    fn walk_block(b: &Block, raised: &mut bool, calls: &mut Vec<String>, gen_sites: &HashSet<usize>) {
        for s in &b.stmts {
            walk_stmt(s, raised, calls, gen_sites);
        }
    }
    fn walk_stmt(s: &Stmt, raised: &mut bool, calls: &mut Vec<String>, gen_sites: &HashSet<usize>) {
        match s {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } => walk_expr(expr, raised, calls, gen_sites),
            Stmt::MultiLet { expr, .. } => walk_expr(expr, raised, calls, gen_sites),
            Stmt::ExprStmt { expr } => walk_expr(expr, raised, calls, gen_sites),
            Stmt::Return { expr: Some(e), .. } => walk_expr(e, raised, calls, gen_sites),
            Stmt::Raise { .. } => *raised = true,
            Stmt::If { cond, then_block, else_block, .. } => {
                walk_expr(cond, raised, calls, gen_sites);
                walk_block(then_block, raised, calls, gen_sites);
                if let Some(eb) = else_block {
                    walk_block(eb, raised, calls, gen_sites);
                }
            }
            Stmt::While { cond, body, .. } => {
                walk_expr(cond, raised, calls, gen_sites);
                walk_block(body, raised, calls, gen_sites);
            }
            Stmt::For { iter, body, .. } => {
                match iter {
                    ForIter::Range(args) => {
                        for a in args {
                            walk_expr(a, raised, calls, gen_sites);
                        }
                    }
                    ForIter::Array(e) | ForIter::Dict(e) => {
                        walk_expr(e, raised, calls, gen_sites);
                        // iterating a generator steps its body: it may raise
                        if gen_sites.contains(&(s as *const Stmt as usize)) {
                            *raised = true;
                        }
                    }
                }
                walk_block(body, raised, calls, gen_sites);
            }
            Stmt::Try { handler, .. } => {
                // the body's raises land in the handler; only the handler's
                // own raises escape this function
                walk_block(handler, raised, calls, gen_sites);
            }
            Stmt::With { expr, body, .. } => {
                // the resource expression and the body run in this function;
                // the release call (a `<Type>.close` method chosen by the
                // checker) is emitted by the emitter on every exit path, so
                // record the `#close` wildcard to reach every close method
                calls.push("#close".to_string());
                walk_expr(expr, raised, calls, gen_sites);
                walk_block(body, raised, calls, gen_sites);
            }
            Stmt::Match { scrutinee, arms, .. } => {
                // the scrutinee and each arm body run in this function
                walk_expr(scrutinee, raised, calls, gen_sites);
                for arm in arms {
                    walk_block(&arm.body, raised, calls, gen_sites);
                }
            }
            Stmt::Yield { expr, .. } => walk_expr(expr, raised, calls, gen_sites),
            _ => {}
        }
    }
    fn walk_expr(e: &Expr, raised: &mut bool, calls: &mut Vec<String>, gen_sites: &HashSet<usize>) {
        match e {
            Expr::Call { name, args, .. } => {
                // a `next(g)` step runs the generator's body in this frame
                if gen_sites.contains(&(e as *const Expr as usize)) {
                    *raised = true;
                }
                // a fallible reflection builtin reports through the error
                // slot, so its caller is a raiser (unreleased, A4)
                if crate::reflection::may_raise(name) {
                    *raised = true;
                }
                calls.push(name.clone());
                for a in args {
                    walk_expr(&a.value, raised, calls, gen_sites);
                }
            }
            // `p.norm(...)`: the receiver's type picks `Point.norm`, which
            // this scan cannot know — record a wildcard `*.name` that
            // `compute_fn_raises` expands against every function whose name
            // ends in `.<name>`.
            Expr::MethodCall { recv, name, args, .. } => {
                calls.push(format!("*.{name}"));
                walk_expr(recv, raised, calls, gen_sites);
                for a in args {
                    walk_expr(&a.value, raised, calls, gen_sites);
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                // `/` and `%` are CHECKED now (unreleased, gap D3): a zero
                // divisor sets the error slot through the ax_idiv / ax_imod
                // helper, so a function containing one is a raiser (the
                // float arm ax_fdiv never sets it; over-approximating is
                // harmless — it only adds an untaken pending check).
                if matches!(op, BinOp::Div | BinOp::Mod) {
                    *raised = true;
                }
                // an overloaded operator (unreleased, C5) calls a method
                // chosen by the left operand's type; record the protocol so
                // the fixpoint reaches every `<Type>.op_*` implementation
                if let Some(proto) = op.overload_method() {
                    calls.push(format!("#{proto}"));
                }
                walk_expr(lhs, raised, calls, gen_sites);
                walk_expr(rhs, raised, calls, gen_sites);
            }
            Expr::Unary { op, expr, .. } => {
                if let Some(proto) = op.overload_method() {
                    calls.push(format!("#{proto}"));
                }
                walk_expr(expr, raised, calls, gen_sites);
            }
            Expr::Cast { expr, .. } => walk_expr(expr, raised, calls, gen_sites),
            // `ref a[i()]`: the path to the object is an expression too
            Expr::RefOf { expr, .. } => walk_expr(expr, raised, calls, gen_sites),
            Expr::Index { arr, idx, .. } => {
                walk_expr(arr, raised, calls, gen_sites);
                walk_expr(idx, raised, calls, gen_sites);
            }
            Expr::Slice { base, from, to, .. } => {
                walk_expr(base, raised, calls, gen_sites);
                if let Some(f) = from {
                    walk_expr(f, raised, calls, gen_sites);
                }
                if let Some(t) = to {
                    walk_expr(t, raised, calls, gen_sites);
                }
            }
            Expr::IfExp { then_expr, cond, else_expr, .. } => {
                walk_expr(cond, raised, calls, gen_sites);
                walk_expr(then_expr, raised, calls, gen_sites);
                walk_expr(else_expr, raised, calls, gen_sites);
            }
            Expr::Field { obj, .. } => walk_expr(obj, raised, calls, gen_sites),
            Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } => {
                for e in elems {
                    walk_expr(e, raised, calls, gen_sites);
                }
            }
            Expr::ArrayRep { elem, .. } => walk_expr(elem, raised, calls, gen_sites),
            Expr::DictLit { entries, .. } => {
                for (k, v) in entries {
                    walk_expr(k, raised, calls, gen_sites);
                    walk_expr(v, raised, calls, gen_sites);
                }
            }
            Expr::SetLit { elems, .. } => {
                for e in elems {
                    walk_expr(e, raised, calls, gen_sites);
                }
            }
            Expr::StructLit { fields, .. } => {
                for (_, v) in fields {
                    walk_expr(v, raised, calls, gen_sites);
                }
            }
            // A comprehension lowers to a generated helper, so a raise in its
            // body unwinds THROUGH the enclosing function just like an inline
            // call. Calls named in the body are recorded as usual; a call
            // through the loop variable names an unknown function (it can be a
            // function pointer carried by the source array), so it counts as a
            // direct raise.
            Expr::Comp { key, expr, iter, cond, var, .. } => {
                walk_expr(iter, raised, calls, gen_sites);
                if let Some(k) = key {
                    walk_expr(k, raised, calls, gen_sites);
                }
                walk_expr(expr, raised, calls, gen_sites);
                if let Some(c) = cond {
                    walk_expr(c, raised, calls, gen_sites);
                }
                if expr_calls_name(key.as_deref(), var)
                    || expr_calls_name(Some(expr), var)
                    || expr_calls_name(cond.as_deref(), var)
                {
                    *raised = true;
                }
            }
            // A lambda body is not executed where the lambda is created, so
            // its raises do not make the ENCLOSING function a raiser directly.
            // `any_lambda_may_raise` covers closure calls conservatively.
            Expr::Lambda { .. } => {}
            _ => {}
        }
    }
    let mut raised = false;
    let mut calls = Vec::new();
    walk_block(&f.body, &mut raised, &mut calls, gen_sites);
    // A default value (v0.51.0) is emitted TEXTUALLY at every call site, so a
    // call it makes happens inside THIS function's body. Leaving it out would
    // make the raise fixpoint blind to it: `def g(n: int = boom())` called
    // from a function would unwind with no slot check after the statement.
    // Adding the names here is enough — the fixpoint below closes the chain
    // transitively, because the same rule applies to every function it lands
    // in.
    for p in &f.params {
        if let Some(d) = &p.default {
            walk_expr(d, &mut raised, &mut calls, gen_sites);
        }
    }
    (raised, calls)
}

/// Pre-order walk over every expression node, descending into all of them.
/// Used by the raise analysis for the two questions it cannot answer from
/// names alone (`expr_calls_name` / `expr_has_call`).
fn visit_expr(e: &Expr, f: &mut impl FnMut(&Expr)) {
    f(e);
    match e {
        Expr::Call { args, .. } => {
            for a in args {
                visit_expr(&a.value, f);
            }
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => visit_expr(expr, f),
        Expr::Binary { lhs, rhs, .. } => {
            visit_expr(lhs, f);
            visit_expr(rhs, f);
        }
        Expr::Index { arr, idx, .. } => {
            visit_expr(arr, f);
            visit_expr(idx, f);
        }
        Expr::Slice { base, from, to, .. } => {
            visit_expr(base, f);
            if let Some(x) = from {
                visit_expr(x, f);
            }
            if let Some(x) = to {
                visit_expr(x, f);
            }
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            visit_expr(then_expr, f);
            visit_expr(cond, f);
            visit_expr(else_expr, f);
        }
        Expr::Field { obj, .. } => visit_expr(obj, f),
        Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } => {
            for x in elems {
                visit_expr(x, f);
            }
        }
        Expr::ArrayRep { elem, .. } => visit_expr(elem, f),
        Expr::DictLit { entries, .. } => {
            for (k, v) in entries {
                visit_expr(k, f);
                visit_expr(v, f);
            }
        }
        Expr::SetLit { elems, .. } => {
            for e in elems {
                visit_expr(e, f);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                visit_expr(v, f);
            }
        }
        Expr::Comp { key, expr, iter, cond, .. } => {
            visit_expr(iter, f);
            if let Some(k) = key {
                visit_expr(k, f);
            }
            visit_expr(expr, f);
            if let Some(c) = cond {
                visit_expr(c, f);
            }
        }
        Expr::Lambda { body, .. } => visit_expr(body, f),
        _ => {}
    }
}

/// does `e` (or anything inside it) call `name`?
fn expr_calls_name(e: Option<&Expr>, name: &str) -> bool {
    let mut hit = false;
    if let Some(e) = e {
        visit_expr(e, &mut |x| {
            if matches!(x, Expr::Call { name: n, .. } if n == name) {
                hit = true;
            }
        });
    }
    hit
}

/// does any expression inside `e` make a call at all?
fn expr_has_call(e: &Expr) -> bool {
    let mut hit = false;
    visit_expr(e, &mut |x| {
        if matches!(x, Expr::Call { .. }) {
            hit = true;
        }
    });
    hit
}

/// Does a type mention a closure anywhere? Used to decide whether the
/// uniform `struct ax_closure` definition must be emitted.
fn type_has_closure(t: &Type) -> bool {
    match t {
        Type::Closure { .. } => true,
        Type::Opt(i) | Type::Dict(i) | Type::Set(i) | Type::Ref(i) => type_has_closure(i),
        Type::Array { elem, .. } => type_has_closure(elem),
        Type::Tuple(elems) => elems.iter().any(type_has_closure),
        Type::FnPtr { ret, params } => type_has_closure(ret) || params.iter().any(type_has_closure),
        _ => false,
    }
}

/// Could a lambda body raise through the ordinary error slot? Conservatively
/// yes for any call, indexing, checked arithmetic, comprehension or nested
/// closure. A body of pure arithmetic / literals / fields cannot raise, so
/// closure programs with only pure lambdas keep the ordinary no-error C.
fn lambda_body_may_raise(e: &Expr) -> bool {
    match e {
        Expr::Call { .. } | Expr::MethodCall { .. } | Expr::Index { .. } | Expr::Comp { .. } | Expr::Lambda { .. } => true,
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => lambda_body_may_raise(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            matches!(op, BinOp::Div | BinOp::Mod) || lambda_body_may_raise(lhs) || lambda_body_may_raise(rhs)
        }
        Expr::Slice { base, from, to, .. } => {
            lambda_body_may_raise(base)
                || from.as_deref().is_some_and(lambda_body_may_raise)
                || to.as_deref().is_some_and(lambda_body_may_raise)
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            lambda_body_may_raise(then_expr) || lambda_body_may_raise(cond) || lambda_body_may_raise(else_expr)
        }
        Expr::Field { obj, .. } => lambda_body_may_raise(obj),
        Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } | Expr::SetLit { elems, .. } => {
            elems.iter().any(lambda_body_may_raise)
        }
        Expr::ArrayRep { elem, .. } => lambda_body_may_raise(elem),
        Expr::DictLit { entries, .. } => entries.iter().any(|(k, v)| lambda_body_may_raise(k) || lambda_body_may_raise(v)),
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, v)| lambda_body_may_raise(v)),
        Expr::Int(..) | Expr::Float(..) | Expr::Str(..) | Expr::Bool(..) | Expr::NoneLit(_) | Expr::Var { .. } | Expr::SizeOf { .. } => false,
    }
}

fn expr_has_raising_lambda(e: &Expr) -> bool {
    match e {
        Expr::Lambda { body, .. } => lambda_body_may_raise(body) || expr_has_raising_lambda(body),
        Expr::Call { args, .. } => args.iter().any(|a| expr_has_raising_lambda(&a.value)),
        Expr::MethodCall { recv, args, .. } => expr_has_raising_lambda(recv) || args.iter().any(|a| expr_has_raising_lambda(&a.value)),
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } | Expr::Field { obj: expr, .. } => expr_has_raising_lambda(expr),
        Expr::Binary { lhs, rhs, .. } => expr_has_raising_lambda(lhs) || expr_has_raising_lambda(rhs),
        Expr::Index { arr, idx, .. } => expr_has_raising_lambda(arr) || expr_has_raising_lambda(idx),
        Expr::Slice { base, from, to, .. } => {
            expr_has_raising_lambda(base)
                || from.as_deref().is_some_and(expr_has_raising_lambda)
                || to.as_deref().is_some_and(expr_has_raising_lambda)
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            expr_has_raising_lambda(then_expr) || expr_has_raising_lambda(cond) || expr_has_raising_lambda(else_expr)
        }
        Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } | Expr::SetLit { elems, .. } => elems.iter().any(expr_has_raising_lambda),
        Expr::ArrayRep { elem, .. } => expr_has_raising_lambda(elem),
        Expr::DictLit { entries, .. } => entries.iter().any(|(k, v)| expr_has_raising_lambda(k) || expr_has_raising_lambda(v)),
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, v)| expr_has_raising_lambda(v)),
        Expr::Comp { key, expr, iter, cond, .. } => {
            expr_has_raising_lambda(iter)
                || key.as_deref().is_some_and(expr_has_raising_lambda)
                || expr_has_raising_lambda(expr)
                || cond.as_deref().is_some_and(expr_has_raising_lambda)
        }
        Expr::Int(..) | Expr::Float(..) | Expr::Str(..) | Expr::Bool(..) | Expr::NoneLit(_) | Expr::Var { .. } | Expr::SizeOf { .. } => false,
    }
}

fn block_has_raising_lambda(b: &Block) -> bool {
    b.stmts.iter().any(stmt_has_raising_lambda)
}

fn stmt_has_raising_lambda(s: &Stmt) -> bool {
    match s {
        Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::MultiLet { expr, .. } | Stmt::ExprStmt { expr } => expr_has_raising_lambda(expr),
        Stmt::If { cond, then_block, else_block, .. } => {
            expr_has_raising_lambda(cond) || block_has_raising_lambda(then_block) || else_block.as_ref().is_some_and(block_has_raising_lambda)
        }
        Stmt::While { cond, body, .. } => expr_has_raising_lambda(cond) || block_has_raising_lambda(body),
        Stmt::For { iter, body, .. } => {
            let it = match iter {
                ForIter::Range(args) => args.iter().any(expr_has_raising_lambda),
                ForIter::Array(e) | ForIter::Dict(e) => expr_has_raising_lambda(e),
            };
            it || block_has_raising_lambda(body)
        }
        Stmt::Return { expr: Some(e), .. } => expr_has_raising_lambda(e),
        Stmt::Raise { expr, .. } => expr_has_raising_lambda(expr),
        Stmt::Try { body, handler, .. } => block_has_raising_lambda(body) || block_has_raising_lambda(handler),
        Stmt::With { expr, body, .. } => expr_has_raising_lambda(expr) || block_has_raising_lambda(body),
        Stmt::Match { scrutinee, arms, .. } => expr_has_raising_lambda(scrutinee) || arms.iter().any(|a| block_has_raising_lambda(&a.body)),
        _ => false,
    }
}

/// Any lambda whose body could raise means any closure call could propagate a
/// pending error; the emitter then conservatively gives every function an
/// unwind target and checks after statements.
fn any_lambda_may_raise(program: &Program) -> bool {
    for f in &program.funcs {
        if block_has_raising_lambda(&f.body) {
            return true;
        }
        if f.params.iter().any(|p| p.default.as_deref().is_some_and(expr_has_raising_lambda)) {
            return true;
        }
    }
    false
}

/// The local names an expression reads without binding them. A comprehension
/// helper takes exactly these as parameters (sorted, so two runs of the same
/// compiler emit the same signature). Nested comprehensions bind their own
/// loop variable, which is why the traversal threads a `bound` stack.
fn collect_free(e: &Expr, bound: &mut Vec<String>, locals: &Locals, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var { name, .. } => {
            if !bound.iter().any(|b| b == name) && locals.contains_key(name) {
                out.insert(name.clone());
            }
        }
        Expr::Call { name, args, .. } => {
            // an indirect call spells a LOCAL function pointer as the callee,
            // so that name is a free variable unless the comprehension binds it
            if !bound.iter().any(|b| b == name) && locals.contains_key(name) {
                out.insert(name.clone());
            }
            for a in args {
                collect_free(&a.value, bound, locals, out);
            }
        }
        Expr::MethodCall { recv, args, .. } => {
            // the receiver and the explicit arguments are free names; the
            // method name resolves through the receiver's TYPE, never a local
            collect_free(recv, bound, locals, out);
            for a in args {
                collect_free(&a.value, bound, locals, out);
            }
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => collect_free(expr, bound, locals, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_free(lhs, bound, locals, out);
            collect_free(rhs, bound, locals, out);
        }
        Expr::Index { arr, idx, .. } => {
            collect_free(arr, bound, locals, out);
            collect_free(idx, bound, locals, out);
        }
        Expr::Slice { base, from, to, .. } => {
            collect_free(base, bound, locals, out);
            if let Some(x) = from {
                collect_free(x, bound, locals, out);
            }
            if let Some(x) = to {
                collect_free(x, bound, locals, out);
            }
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            collect_free(then_expr, bound, locals, out);
            collect_free(cond, bound, locals, out);
            collect_free(else_expr, bound, locals, out);
        }
        Expr::Field { obj, .. } => collect_free(obj, bound, locals, out),
        Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } => {
            for x in elems {
                collect_free(x, bound, locals, out);
            }
        }
        Expr::ArrayRep { elem, .. } => collect_free(elem, bound, locals, out),
        Expr::DictLit { entries, .. } => {
            for (k, v) in entries {
                collect_free(k, bound, locals, out);
                collect_free(v, bound, locals, out);
            }
        }
        Expr::SetLit { elems, .. } => {
            for e in elems {
                collect_free(e, bound, locals, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                collect_free(v, bound, locals, out);
            }
        }
        Expr::Comp { key, expr, iter, cond, var, .. } => {
            collect_free(iter, bound, locals, out);
            if let Some(k) = key {
                collect_free(k, bound, locals, out);
            }
            bound.push(var.clone());
            collect_free(expr, bound, locals, out);
            if let Some(c) = cond {
                collect_free(c, bound, locals, out);
            }
            bound.pop();
        }
        // A lambda's own parameters are bound inside it; any other local it
        // reads is a free variable of the enclosing comprehension helper too.
        Expr::Lambda { params, body, .. } => {
            let n = params.len();
            for p in params {
                bound.push(p.name.clone());
            }
            collect_free(body, bound, locals, out);
            for _ in 0..n {
                bound.pop();
            }
        }
        _ => {}
    }
}

/// Compile the typechecked program to a native object file through C text +
/// `clang -c`. The generated C text is written next to the object (kept for
/// debugging when the compile fails) and removed on success.
pub fn generate_to_object(
    program: &Program,
    obj_path: &Path,
    opt_level: u8,
    call_map: &HashMap<usize, String>,
    closure_info: &HashMap<usize, ClosureInfo>,
    gen_sites: &HashSet<usize>,
    hole_types: &HashMap<usize, Type>,
) -> Result<(), Diag> {
    let text = generate_c_text(program, call_map, closure_info, gen_sites, hole_types).map_err(Diag::codegen)?;
    if std::env::var("AOXN_DUMP_C").is_ok() {
        eprintln!("{text}");
    }
    let c_path = obj_path.with_extension("c");
    std::fs::write(&c_path, &text)
        .map_err(|e| Diag::internal(format!("cannot write {}: {}", c_path.display(), crate::io_reason_for(&e, &c_path, crate::IoTarget::File))))?;

    let clang = crate::find_clang()
        .ok_or_else(|| Diag::cc("cannot find clang for the C backend (set AOXN_CLANG or add LLVM to PATH)"))?;
    let mut cmd = std::process::Command::new(&clang);
    // macOS: point clang at the SDK so its linker finds libSystem/frameworks
    // (no-op elsewhere; see platform::macos_sdk_root).
    if let Some(sdk) = crate::platform::macos_sdk_root() {
        cmd.arg("-isysroot").arg(sdk);
    }
    cmd.arg(format!("-O{}", opt_level.min(3)));
    // signed overflow is DEFINED as two's-complement wrap (unreleased, gap
    // D3): `-fwrapv` makes every signed `+`/`-`/`*` wrap instead of UB, so a
    // wrapping hash or counter is a specified program rather than a gamble.
    cmd.arg("-fwrapv");
    // clang's own warnings are off by default: the emitted C is machine text
    // and `-w` keeps it (and the user) quiet. `--cc-warnings` turns them back
    // on, which is how a wrong `extern def` signature becomes visible instead
    // of merely failing at the call site (v0.42.0).
    let cc_warnings = crate::cc_warnings_enabled();
    if !cc_warnings {
        cmd.arg("-w");
    }
    // `--clang-arg` passthrough (v0.42.0): -g, -fsanitize=*, -fno-strict-aliasing, ...
    for a in crate::extra_clang_args() {
        cmd.arg(a);
    }
    // language-gaps A3: inject the header-only conservative GC runtime into
    // the C compile. The emitted C text above is unchanged (so `aoxn c`,
    // emitter parity and the selfhost fixed point stay byte-exact); the
    // runtime redirects malloc/realloc/free and scans roots. `AOXN_NO_GC=1`
    // opts back into the old leaking allocator for experiments.
    if crate::gc_runtime::enabled() {
        let header = crate::gc_runtime::header_path().map_err(Diag::internal)?;
        cmd.arg("-include").arg(header);
    }
    // mirror the LLVM backend's AOXN_CPU handling; clang spells it -march on
    // x86 and -mcpu elsewhere, and unlike the LLVM-C API it does accept
    // "native" (the v0.26.3 C-API limitation does not apply here)
    if let Ok(cpu) = std::env::var("AOXN_CPU") {
        if !cpu.is_empty() {
            if cfg!(target_arch = "x86_64") || cfg!(target_arch = "x86") {
                cmd.arg(format!("-march={cpu}"));
            } else {
                cmd.arg(format!("-mcpu={cpu}"));
            }
        }
    }
    cmd.arg("-c").arg(&c_path).arg("-o").arg(obj_path);
    let out = cmd
        .output()
        .map_err(|e| Diag::cc(format!("failed to spawn {}: {}", clang.display(), crate::io_reason_for(&e, &clang, crate::IoTarget::File))))?;
    if !out.status.success() {
        // keep the generated C around for debugging
        let stderr = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        let start = lines.len().saturating_sub(12);
        return Err(Diag::cc(format!(
            "clang failed with exit code {:?}; generated C kept at {}\n{}",
            out.status.code(),
            c_path.display(),
            lines[start..].join("\n")
        )));
    }
    if cc_warnings {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !stderr.trim().is_empty() {
            eprint!("{stderr}");
        }
    }
    let _ = std::fs::remove_file(&c_path);
    Ok(())
}

pub fn generate_c_text(
    program: &Program,
    call_map: &HashMap<usize, String>,
    closure_info: &HashMap<usize, ClosureInfo>,
    gen_sites: &HashSet<usize>,
    hole_types: &HashMap<usize, Type>,
) -> Result<String, String> {
    let mut g = GenC::new(program, call_map, closure_info, gen_sites, hole_types)?;
    let mut protos: Vec<String> = Vec::new();
    let mut bodies: Vec<String> = Vec::new();
    for f in &program.funcs {
        if f.type_params.is_empty() && !f.is_extern {
            let (proto, body) = g.gen_fn(f)?;
            protos.push(proto);
            bodies.push(body);
        }
    }
    g.assemble(protos, bodies)
}

struct GenC<'a> {
    call_map: &'a HashMap<usize, String>,
    /// per-lambda facts recorded by the checker (unreleased, language-gaps C2)
    closure_info: &'a HashMap<usize, ClosureInfo>,
    /// generator consumption sites recorded by the checker (unreleased,
    /// language-gaps C3). Drives the raise analysis: stepping a generator can
    /// set the error slot.
    gen_sites: &'a HashSet<usize>,
    /// typed-hole call sites -> expected type (recorded by the checker)
    hole_types: &'a HashMap<usize, Type>,
    /// every concrete function (user + monomorphized instances + externs)
    sigs: HashMap<String, FnSig, FastBuild>,
    struct_fields: HashMap<String, Vec<(String, Type)>, FastBuild>,
    struct_names: HashSet<String>,
    /// array wrapper typedefs: name -> (elem, len)
    typedefs: BTreeMap<String, (Type, usize)>,
    /// `T | None` carrier structs: name -> T (v0.40.0). Registered lazily by
    /// `c_type`, emitted with the rest of the type graph in `assemble`
    opt_structs: BTreeMap<String, Type>,
    /// `dict[V]` carrier structs + their runtime helpers: name -> V (v0.40.0)
    dict_structs: BTreeMap<String, Type>,
    /// `set[T]` carrier structs + their runtime helpers (unreleased, E7):
    /// name -> T (one of int/float/bool/string)
    set_structs: BTreeMap<String, Type>,
    /// tuple typedefs: name -> element types (unreleased). Registered lazily by
    /// `c_type`, emitted with the rest of the type graph so element types are
    /// complete first.
    tuple_defs: BTreeMap<String, Vec<Type>>,
    /// user `extern def` declarations, deduped by C name
    extern_decls: BTreeMap<String, String>,
    /// per-replication-site fill helper: ASSIGNED NUMBER -> rendered text.
    /// Keyed by the number rather than by the site so that iterating this map
    /// (in `assemble`) yields first-use order — the order the self-hosted
    /// emitter uses. Keying it by anything derived from a memory address put
    /// the helper definitions in an arbitrary order that changed per process.
    rep_helpers: BTreeMap<usize, String>,
    /// replication site -> the helper number assigned to it: literal id ->
    /// number. This is the "one helper per site" dedupe. It used to be keyed
    /// by the `Expr`'s heap address, which is what made the generated C
    /// differ between two runs of the same compiler.
    rep_sites: BTreeMap<usize, usize>,
    /// next replication helper number (`ax_rep_0`, `ax_rep_1`, ...)
    rep_count: usize,
    /// one helper per comprehension SITE (unreleased): first-use number ->
    /// (prototype, definition). A comprehension is an expression and C has no
    /// statement-expression, so each site becomes a static function taking
    /// the source BY VALUE plus its captured locals. Numbered from a counter
    /// and iterated in numeric order, so the text is reproducible.
    comp_helpers: BTreeMap<usize, (String, String)>,
    comp_count: usize,
    /// one helper group per lambda SITE (unreleased, C2): first-use number ->
    /// (prototypes, definitions). A capturing lambda emits an environment
    /// struct, a thunk `(void* env, args...)`, and a factory that allocates
    /// and fills the environment. A raw-`fn` lambda emits just the function.
    lambda_helpers: BTreeMap<usize, (Vec<String>, String)>,
    lambda_count: usize,
    /// lambda expression AST address -> helper number (dedupe within a run)
    lambda_sites: HashMap<usize, usize>,
    /// raw-fn -> closure wrapper thunks, one per distinct closure signature:
    /// signature key -> (prototype, definition)
    raw_thunks: BTreeMap<String, (String, String)>,
    /// the uniform two-word closure value is used somewhere
    used_closure: bool,
    /// some lambda body can raise (unreleased, C2). When true the program is
    /// compiled with the ordinary error slot and every function has an unwind
    /// target, because any closure call could propagate an error.
    closure_may_raise: bool,
    reserved: HashSet<String>,
    /// variables narrowed by `is None` (v0.40.0): name -> the type the CURRENT
    /// branch sees. Latched while a branch is emitted, popped after it.
    narrowed: HashMap<String, Type>,
    /// functions that can raise, directly or through a callee (v0.40.0).
    /// Drives the exit label, the propagation checks after call-bearing
    /// statements, and the uncaught-error report in `main`
    fn_raises: HashSet<String>,
    /// labels of the enclosing `try` handlers, innermost last
    catch_labels: Vec<String>,
    /// unwind exit of the function being emitted (`raise` outside any try)
    exit_label: Option<String>,
    /// whether any raise/try exists (emits the error-slot statics + main check)
    used_err: bool,
    /// return type of the function being emitted (for nullable coercion)
    cur_ret: Type,
    // per-function emission state
    out: String,
    decls: Vec<String>,
    locals: Locals,
    tmpn: usize,
    // usage flags for the optional runtime helper groups
    used_concat: bool,
    used_str_i: bool,
    used_str_f: bool,
    /// integer `/` and `%` (unreleased, gap D3): the checked helpers
    /// `ax_idiv` / `ax_imod`. A zero divisor raises through the error slot
    /// (catchable with try/except) and MIN / -1 wraps instead of UB.
    used_div: bool,
    /// float `/` (unreleased, gap D3): `ax_fdiv` answers IEEE inf/NaN on a
    /// zero divisor instead of C's undefined behaviour.
    used_fdiv: bool,
    used_raw: bool,
    /// `assert`/`exit` need the exit shim (`void exit(int)` is declared, never
    /// included: the generated C has no standard headers)
    used_exit: bool,
    /// `argc()`/`arg(i)` need the argv globals AND the `main(argc, argv)`
    /// wrapper; a program that does not ask for its arguments keeps the
    /// byte-identical `int main(void)` text (v0.42.0)
    used_argv: bool,
    /// `**` on two ints needs an exact integer power (v0.51.0). The float
    /// arm is `__builtin_pow`, which needs no helper. Emitted only when a
    /// program actually raises an integer to an integer power.
    used_pow_i: bool,
    /// `to_bits` / `from_bits` (unreleased, language-gaps D4): the two
    /// union-pun helpers. Emitted only when a program uses either builtin.
    used_bit_pun: bool,
    /// `s[i]`, `s[a:b]`, `x in s` and `for c in s` (v0.51.2) all ride on the
    /// same three byte-wise string helpers, so they share one flag.
    used_str_seq: bool,
    /// `todo("...")` typed holes: emit the abort helper `ax_todo_trap`
    used_todo: bool,
    /// `x in <array>` (v0.51.2): one linear-scan helper per element type and
    /// length. A `BTreeMap`, not a `HashSet`: the preamble must be byte-
    /// identical across processes (see docs — `c_text_is_stable_across_
    /// processes`), and hash iteration order is not.
    in_helpers: BTreeMap<String, String>,
    /// f-string format specifiers (`f"{x:.2f}"`): one small formatter per
    /// distinct spec, keyed by the reconstructed spec so the preamble is
    /// deterministic and a repeated spec reuses its helper.
    fmt_helpers: BTreeMap<String, (String, String)>,
    fmt_count: usize,
    /// `with` release stack (unreleased, language-gaps C6): (method name,
    /// local variable name) for each active `with` block, innermost last.
    /// A release call is emitted at every exit path that crosses the entry:
    /// normal completion, `return`, `raise`, `break`/`continue` and the
    /// pending-error propagation check.
    withs: Vec<(String, String)>,
    /// `withs.len()` when each enclosing `try` body began — parallel to
    /// `catch_labels`. A jump to that handler only cleans up the `with`s
    /// entered INSIDE the try body.
    try_with_marks: Vec<usize>,
    /// `withs.len()` at each enclosing loop — parallel to the loop nesting.
    /// `break` / `continue` clean the `with`s entered inside that loop.
    loop_with_marks: Vec<usize>,
    /// `enum` declarations (unreleased, language-gaps B1): name -> variants
    /// (in declaration order), each a (name, positional field types) pair.
    /// An enum value is a HEAP HANDLE `struct ax_enum_<name>*` whose first
    /// word is the variant index, so recursion is fine.
    enums: HashMap<String, Vec<(String, Vec<Type>)>, FastBuild>,
    /// enum name -> per-variant field NAMES (parallel to `enums`), kept for
    /// the reflection metadata only: the emitter itself addresses variant
    /// fields positionally (`f0`, `f1`, ...), while reflection reports the
    /// names the declaration spelled.
    enum_field_names: HashMap<String, Vec<Vec<String>>, FastBuild>,
    /// the `ax_any*` runtime helpers are needed (unreleased, B1)
    used_any: bool,
    /// an `enum` value appears (unreleased, B1): emit the ax_enum_* types
    used_enum: bool,
    /// generator functions in this program (unreleased, language-gaps C3):
    /// source name -> lowered to a heap frame + `*_step` function. Populated
    /// from `fn_is_generator` (return type generator[T] + a yield in the body).
    generator_fns: HashSet<String>,
    /// the uniform `ax_gen` runtime typedef + `ax_gen_step` are needed
    used_gen: bool,
    /// while emitting a generator's step function: locals live in the heap
    /// frame (`ax_g->name`) instead of C locals, so they survive a `yield`
    in_gen_frame: bool,
    /// fields of the generator frame being emitted (declarations)
    gen_fields: Vec<String>,
    /// number of `yield` statements emitted in the current generator (= number
    /// of resume points)
    gen_resumes: usize,
    /// frame-struct definitions collected from every generator, emitted before
    /// the prototypes/bodies
    gen_defs: Vec<String>,
    /// `next(g)` helpers, one per element type: key = element type token,
    /// value = the helper's text. A BTreeMap so emission order is deterministic.
    gen_next_helpers: BTreeMap<String, String>,
    /// `trait` declarations (unreleased, C4 residual): name -> the declared
    /// methods in vtable-slot order, each `(name, explicit params after the
    /// receiver, return type)`. Non-empty only in programs that declare a
    /// trait, so a program without one emits byte-identical C.
    traits: BTreeMap<String, Vec<(String, Vec<Type>, Type)>>,
    /// validated `(trait, struct)` impl pairs in declaration order: the list
    /// of vtable/box/shims `trait_defs_text` emits.
    impls: Vec<(String, String)>,
    /// runtime reflection (unreleased, language-gaps A4): a reflection
    /// builtin or the `TypeInfo` / `ReflectValue` type was actually used.
    /// Gates the whole metadata table + helper block, so a program that
    /// never reflects emits byte-identical C (and no error slot).
    used_reflect: bool,
    /// reflection type registry: canonical type key -> descriptor id. Ids are
    /// handed out in first-use order while bodies are emitted, which is
    /// deterministic (AST emission order, no hash iteration).
    reflect_ids: BTreeMap<String, usize>,
    /// descriptor id -> type
    reflect_list: Vec<Type>,
    /// ids boxed by `reflect(x)`: each needs an `ax_reflect_make_<id>` helper
    /// that takes its value BY VALUE (so a temporary needs no address)
    reflect_boxed: BTreeSet<usize>,
    /// struct ids used by `get_field_*`: each needs the four by-value getter
    /// shims (`ax_reflect_get_<kind>_<id>`)
    reflect_getters: BTreeSet<usize>,
}

impl<'a> GenC<'a> {
    fn new(
        program: &Program,
        call_map: &'a HashMap<usize, String>,
        closure_info: &'a HashMap<usize, ClosureInfo>,
        gen_sites: &'a HashSet<usize>,
        hole_types: &'a HashMap<usize, Type>,
    ) -> Result<GenC<'a>, String> {
        let mut generator_fns: HashSet<String> = HashSet::new();
        for f in &program.funcs {
            if fn_is_generator(f) {
                generator_fns.insert(f.name.clone());
            }
        }
        let used_gen = !generator_fns.is_empty()
            || program.funcs.iter().any(|f| {
                f.params.iter().any(|p| mentions_generator(&p.ty)) || mentions_generator(&f.ret)
            })
            || program.structs.iter().any(|s| s.fields.iter().any(|f| mentions_generator(&f.ty)))
            || program.enums.iter().any(|e| e.variants.iter().any(|v| v.fields.iter().any(|f| mentions_generator(&f.ty))));
        let closure_may_raise = any_lambda_may_raise(program);
        let mut g = GenC {
            call_map,
            closure_info,
            gen_sites,
            hole_types,
            sigs: HashMap::default(),
            struct_fields: HashMap::default(),
            struct_names: HashSet::new(),
            typedefs: BTreeMap::new(),
            opt_structs: BTreeMap::new(),
            dict_structs: BTreeMap::new(),
            set_structs: BTreeMap::new(),
            tuple_defs: BTreeMap::new(),
            extern_decls: BTreeMap::new(),
            rep_helpers: BTreeMap::new(),
            rep_sites: BTreeMap::new(),
            rep_count: 0,
            comp_helpers: BTreeMap::new(),
            comp_count: 0,
            lambda_helpers: BTreeMap::new(),
            lambda_count: 0,
            lambda_sites: HashMap::new(),
            raw_thunks: BTreeMap::new(),
            used_closure: false,
            closure_may_raise,
            narrowed: HashMap::default(),
            fn_raises: compute_fn_raises_with(program, gen_sites),
            catch_labels: Vec::new(),
            exit_label: None,
            used_err: closure_may_raise,
            cur_ret: Type::Void,
            reserved: HashSet::new(),
            out: String::new(),
            decls: Vec::new(),
            locals: HashMap::default(),
            tmpn: 0,
            used_concat: false,
            used_str_i: false,
            used_str_f: false,
            used_div: false,
            used_fdiv: false,
            used_raw: false,
            used_exit: false,
            used_argv: false,
            used_pow_i: false,
            used_bit_pun: false,
            used_str_seq: false,
            used_todo: false,
            in_helpers: BTreeMap::new(),
            fmt_helpers: BTreeMap::new(),
            fmt_count: 0,
            withs: Vec::new(),
            try_with_marks: Vec::new(),
            loop_with_marks: Vec::new(),
            enums: HashMap::default(),
            enum_field_names: HashMap::default(),
            used_any: false,
            used_enum: false,
            generator_fns,
            used_gen,
            in_gen_frame: false,
            gen_fields: Vec::new(),
            gen_resumes: 0,
            gen_defs: Vec::new(),
            gen_next_helpers: BTreeMap::new(),
            traits: BTreeMap::new(),
            impls: Vec::new(),
            used_reflect: false,
            reflect_ids: BTreeMap::new(),
            reflect_list: Vec::new(),
            reflect_boxed: BTreeSet::new(),
            reflect_getters: BTreeSet::new(),
        };
        for t in &program.traits {
            // the receiver is parameter 0 (always the trait itself); the
            // vtable/diff signature carries the explicit parameters only
            let methods = t
                .methods
                .iter()
                .map(|m| {
                    (
                        m.name.clone(),
                        m.params.iter().skip(1).map(|p| p.ty.clone()).collect::<Vec<Type>>(),
                        m.ret.clone(),
                    )
                })
                .collect::<Vec<_>>();
            g.traits.insert(t.name.clone(), methods);
        }
        for imp in &program.impls {
            g.impls.push((imp.trait_name.clone(), imp.type_name.clone()));
        }
        for s in &program.structs {
            g.struct_names.insert(s.name.clone());
            let fields: Vec<(String, Type)> = s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect();
            g.struct_fields.insert(s.name.clone(), fields);
        }
        for e in &program.enums {
            let variants: Vec<(String, Vec<Type>)> = e
                .variants
                .iter()
                .map(|v| (v.name.clone(), v.fields.iter().map(|f| f.ty.clone()).collect()))
                .collect();
            g.enums.insert(e.name.clone(), variants);
            let vnames: Vec<Vec<String>> = e
                .variants
                .iter()
                .map(|v| v.fields.iter().map(|f| f.name.clone()).collect())
                .collect();
            g.enum_field_names.insert(e.name.clone(), vnames);
        }
        // stepping a generator can raise inside the consumer's frame (the
        // checker marked those sites in `gen_sites`): the function then gets
        // an unwind target and pending checks, so the error slot must exist
        // even if the program itself writes no `raise` / `try`
        if !gen_sites.is_empty() {
            g.used_err = true;
        }
        // reserved must be complete before any c_ident call renders a name
        for k in C_KEYWORDS {
            g.reserved.insert((*k).to_string());
        }
        for k in RUNTIME_NAMES {
            g.reserved.insert((*k).to_string());
        }
        g.reserved.insert("main".to_string());
        g.reserved.insert("aoxn_main".to_string());
        for f in &program.funcs {
            if f.is_extern {
                g.reserved.insert(f.name.clone());
            }
        }
        for f in &program.funcs {
            if !f.type_params.is_empty() {
                continue; // generic declarations never reach codegen
            }
            if f.is_extern {
                let decl = g.extern_decl_text(f)?;
                if let Some(prev) = g.extern_decls.get(&f.name) {
                    if prev != &decl {
                        return Err(format!(
                            "internal error: conflicting extern declarations for '{}'",
                            f.name
                        ));
                    }
                    continue;
                }
                g.extern_decls.insert(f.name.clone(), decl);
            }
            // externs keep their original spelling: that IS the C symbol they
            // link against. `reserved` still contains their names, so user
            // locals shadowing them get renamed instead (e.g. `system`).
            let c_name = if f.is_extern {
                f.name.clone()
            } else if f.name == "main" {
                "aoxn_main".to_string()
            } else {
                g.c_ident(&f.name)
            };
            g.sigs.insert(
                f.name.clone(),
                FnSig {
                    c_name,
                    ret: f.ret.clone(),
                    params: f.params.iter().map(|p| p.ty.clone()).collect(),
                    defaults: f.params.iter().map(|p| p.default.as_deref().cloned()).collect(),
                },
            );
        }
        // struct field types register their array typedefs up front so the
        // type graph is complete for the topological assembly
        let field_tys: Vec<Type> = g
            .struct_fields
            .values()
            .flat_map(|f| f.iter().map(|(_, t)| t.clone()))
            .collect();
        for ty in &field_tys {
            g.register_type(ty);
        }
        // register every carrier a trait signature mentions BEFORE the type
        // graph is emitted: trait definitions are emitted after `type_defs_text`,
        // so a typedef/nullable/tuple that only a trait signature uses would
        // otherwise be registered too late to appear in the text.
        if !g.traits.is_empty() {
            let methods: Vec<(String, Vec<Type>, Type)> = g.traits.values().flatten().cloned().collect();
            for (_, params, ret) in &methods {
                for p in params {
                    g.c_type(p);
                }
                g.c_type(ret);
            }
        }
        // A closure type can appear in a struct field, an enum field or a
        // function signature before any body calls c_type; scan those now so
        // the uniform `ax_closure` definition is emitted before them.
        let mut mentions_closure = field_tys.iter().any(type_has_closure);
        for sig in g.sigs.values() {
            mentions_closure = mentions_closure
                || sig.params.iter().any(type_has_closure)
                || type_has_closure(&sig.ret);
        }
        for variants in g.enums.values() {
            for (_, fields) in variants {
                mentions_closure = mentions_closure || fields.iter().any(type_has_closure);
            }
        }
        if mentions_closure {
            g.used_closure = true;
        }
        Ok(g)
    }

    // ---- naming / types ----

    /// Render an Aoxn identifier as a C identifier. Names that would collide
    /// with C keywords, the runtime surface, the entry point, or the
    /// generator's own `ax_`/`aoxn_` prefixes get a `_ax` suffix; generic
    /// instance names (`sort.i.8`) are flattened to `sort_i_8`.
    fn c_ident(&self, name: &str) -> String {
        let mut out: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        if out.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            out.insert(0, '_');
        }
        if self.reserved.contains(&out) || out.starts_with("ax_") || out.starts_with("aoxn_") {
            out.push_str("_ax");
        }
        out
    }

    /// Resolve a tuple index the checker has already validated. `-1` is the
    /// last element, mirroring `s[-1]` on strings; anything else answers None
    /// (the checker rejects it first, so None here is a compiler bug).
    fn static_tuple_index(idx: &Expr, len: usize) -> Option<usize> {
        let raw = match idx {
            Expr::Int(v, _) => *v,
            Expr::Unary { op: UnOp::Neg, expr, .. } => match expr.as_ref() {
                Expr::Int(v, _) => -v,
                _ => return None,
            },
            _ => return None,
        };
        let n = if raw < 0 { raw + len as i64 } else { raw };
        if n >= 0 && (n as usize) < len {
            Some(n as usize)
        } else {
            None
        }
    }

    fn type_token(t: &Type) -> String {
        match t {
            Type::Int | Type::Bool => "i".to_string(), // both are C `int`
            Type::Float => "f".to_string(),
            Type::Str => "s".to_string(),
            Type::Void => "v".to_string(),
            Type::None => "z".to_string(),
            Type::Opt(inner) => format!("o{}", Self::type_token(inner)),
            Type::Dict(inner) => format!("d{}", Self::type_token(inner)),
            // `e` for set (unreleased, E7): the token must not collide with
            // the dict's `d` or an array's token
            Type::Set(inner) => format!("e{}", Self::type_token(inner)),
            // `r` + the token of the object type (unreleased, A1). No C type
            // is named after it — a reference is spelled `T*` inline — but
            // the token must exist and must not collide with the others, so
            // a `ref` inside a generic instance key stays distinct.
            Type::Ref(inner) => format!("r{}", Self::type_token(inner)),
            // `y` for Any (unreleased, B1): one runtime representation
            Type::Any => "y".to_string(),
            // `g` for a generator (unreleased, C3): one runtime representation
            // (`ax_gen*`) for every element type
            Type::Generator(inner) => format!("g{}", Self::type_token(inner)),
            // `q` for TypeInfo, `j` for ReflectValue (unreleased, A4): both
            // are pointer handles; the tokens must not collide with the
            // other type tokens (they do not: none uses q or j)
            Type::TypeInfo => "q".to_string(),
            Type::ReflectValue => "j".to_string(),
            Type::Struct(n) => n.clone(),
            // a tuple typedef is named after its element types, so two
            // structurally equal tuples share one C type
            Type::Tuple(elems) => {
                let mut tok = String::from("u");
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        tok.push('_');
                    }
                    tok.push_str(&Self::type_token(e));
                }
                tok
            }
            Type::Array { elem, len } => format!("a{}_{}", Self::type_token(elem), len),
            // the signature is part of the token: two arrays of differently
            // typed function pointers must not share a typedef
            Type::FnPtr { ret, params } => {
                let mut tok = format!("fn{}", Self::type_token(ret));
                for p in params {
                    tok.push('_');
                    tok.push_str(&Self::type_token(p));
                }
                tok
            }
            // closure type token (unreleased, C2): the C representation is
            // uniform (`struct ax_closure`), but the Aoxn type still carries
            // its signature for identity in generic instances / diagnostics.
            Type::Closure { ret, params } => {
                let mut tok = format!("cl{}", Self::type_token(ret));
                for p in params {
                    tok.push('_');
                    tok.push_str(&Self::type_token(p));
                }
                tok
            }
        }
    }

    fn typedef_name(elem: &Type, len: usize) -> String {
        format!("ax_a_{}_{}", Self::type_token(elem), len)
    }

    fn register_type(&mut self, t: &Type) {
        match t {
            Type::Array { elem, len } => {
                if is_generic_len(*len) {
                    return; // unreachable post-monomorphization
                }
                let name = Self::typedef_name(elem, *len);
                if !self.typedefs.contains_key(&name) {
                    self.typedefs.insert(name, ((**elem).clone(), *len));
                    self.register_type(elem);
                }
            }
            Type::Tuple(elems) => {
                for e in elems {
                    self.register_type(e);
                }
            }
            Type::Generator(inner) => {
                self.used_gen = true;
                self.register_type(inner);
            }
            _ => {}
        }
    }

    /// C type token for a value position; array typedefs are registered here.
    fn c_type(&mut self, t: &Type) -> String {
        match t {
            Type::Int => "long long".to_string(),
            Type::Float => "double".to_string(),
            Type::Bool => "int".to_string(),
            Type::Str => "char*".to_string(),
            Type::Void => "void".to_string(),
            // a None VALUE is just the integer 0 on the wire; the tag lives in
            // the Opt struct that holds it (v0.40.0)
            Type::None => "long long".to_string(),
            Type::Opt(inner) => {
                let name = format!("ax_opt_{}", Self::type_token(inner));
                self.opt_structs.insert(name.clone(), (**inner).clone());
                format!("struct {name}")
            }
            // a dict is a HANDLE (v0.40.0): `struct ax_dict_V*` over a heap
            // block holding two parallel arrays plus len/cap. A copy shares
            // the block, so `set`/`del` through any copy is seen by all of
            // them. Passing the 4-word struct BY VALUE was the original
            // spelling and it is unsound: `len`/`cap` live in the copy, so a
            // callee's growth or deletion is invisible to the caller, and the
            // stale `len` walks off the end of a reallocated buffer (UB — it
            // read fine at -O0 and faulted at -O1 and above). Same shape as
            // the UI toolkit's TableModel and the web FileTable.
            Type::Dict(inner) => {
                let name = format!("ax_dict_{}", Self::type_token(inner));
                self.dict_structs.insert(name.clone(), (**inner).clone());
                format!("struct {name}*")
            }
            // a set is a HEAP HANDLE like the dict (unreleased, E7)
            Type::Set(inner) => {
                let name = format!("ax_set_{}", Self::type_token(inner));
                self.set_structs.insert(name.clone(), (**inner).clone());
                format!("struct {name}*")
            }
            // `Any` is a boxed runtime-tagged scalar (unreleased, B1)
            Type::Any => {
                self.used_any = true;
                "struct ax_any*".to_string()
            }
            // a generator is a HEAP HANDLE over a per-generator frame
            // (unreleased, C3): one uniform C type for every element type, so
            // it can sit in variables, parameters, arrays and struct fields
            Type::Generator(_) => {
                self.used_gen = true;
                "ax_gen*".to_string()
            }
            // a trait-typed value is a BOX HANDLE (unreleased, C4 residual):
            // `struct ax_trait_<T>*` points at a heap box whose first word is
            // the vtable pointer. The struct is forward-declared before the
            // type graph and defined after the function prototypes (the
            // vtable slots name the concrete impl functions).
            Type::Struct(n) if self.traits.contains_key(n) => {
                format!("struct ax_trait_{}*", self.c_ident(n))
            }
            // runtime reflection (unreleased, language-gaps A4): an opaque
            // runtime type descriptor handle and a boxed any-value handle.
            // Both are C pointers; entering either type is what turns the
            // metadata block on.
            Type::TypeInfo => {
                self.used_reflect = true;
                "const struct ax_typeinfo*".to_string()
            }
            Type::ReflectValue => {
                self.used_reflect = true;
                "struct ax_reflect*".to_string()
            }
            // an enum is a HEAP HANDLE whose first word is the variant tag
            // (unreleased, B1); the struct is non-recursive by value because
            // every field sits behind the handle
            Type::Struct(n) if self.enums.contains_key(n) => {
                format!("struct ax_enum_{}*", self.c_ident(n))
            }
            Type::Struct(n) => format!("struct {}", self.c_ident(n)),
            // a reference is the C pointer to the object's representation
            // (unreleased, A1): `struct Point*`, `long long*`, `char**` for a
            // `ref string` (the slot that holds the `char*`), the array /
            // tuple typedefs' pointers. The checker keeps `ref` off every
            // type whose C spelling is not a plain declarator (`fn(..)`), so
            // appending `*` is always well formed.
            Type::Ref(inner) => {
                let base = self.c_type(inner);
                format!("{base}*")
            }
            Type::Tuple(elems) => {
                // the C type is a typedef'd anonymous struct, so assignment,
                // parameters and returns copy by value like any struct
                let tok = Self::type_token(&Type::Tuple(elems.clone()));
                let name = format!("ax_tuple_{tok}");
                if !self.tuple_defs.contains_key(&name) {
                    self.tuple_defs.insert(name.clone(), elems.clone());
                    self.register_type(t);
                }
                name
            }
            Type::FnPtr { ret, params } => {
                // a function-pointer TYPE is spelled with the parenthesised
                // declarator, so `c_decl` renders `long long (*)(long long) cb`
                let ps: Vec<String> = params.iter().map(|p| self.c_type(p)).collect();
                let args = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
                format!("{} (*)({})", self.c_type(ret), args)
            }
            // Every closure signature shares ONE two-word C struct: a code
            // pointer (stored as `void (*)(void)` so C permits the cast to the
            // real thunk type at the call) and an opaque environment pointer.
            // The Aoxn signature lives in the type checker, so the C side
            // needs no per-signature typedef.
            Type::Closure { .. } => {
                self.used_closure = true;
                "struct ax_closure".to_string()
            }
            Type::Array { elem, len } => {
                if is_generic_len(*len) {
                    return "void*".to_string(); // unreachable post-monomorphization
                }
                let name = Self::typedef_name(elem, *len);
                if !self.typedefs.contains_key(&name) {
                    self.typedefs.insert(name.clone(), ((**elem).clone(), *len));
                    let elem = (**elem).clone();
                    self.register_type(&elem);
                }
                name
            }
        }
    }

    /// `<type> <ident>` declaration text
    fn c_decl(&mut self, t: &Type, ident: &str) -> String {
        // a function pointer needs the parenthesised NAME inside the
        // declarator: `long long (*cb)(long long)`, not `long long (*)(…) cb`
        if let Type::FnPtr { ret, params } = t {
            let ps: Vec<String> = params.iter().map(|p| self.c_type(p)).collect();
            let args = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
            return format!("{} (*{})({})", self.c_type(ret), ident, args);
        }
        format!("{} {}", self.c_type(t), ident)
    }

    fn extern_decl_text(&mut self, f: &FnDecl) -> Result<String, String> {
        let mut params: Vec<String> = f.params.iter().map(|p| self.c_decl(&p.ty, &self.c_ident(&p.name))).collect();
        if params.is_empty() {
            params.push("void".to_string());
        }
        let declarator = format!("{}({})", f.name, params.join(", "));
        Ok(format!("{};", self.c_decl(&f.ret, &declarator)))
    }

    fn c_string_lit(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for b in s.bytes() {
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                b'\n' => out.push_str("\\n"),
                b'\t' => out.push_str("\\t"),
                b'\r' => out.push_str("\\r"),
                0x20..=0x7e => out.push(b as char),
                // 3-digit octal escapes are unambiguous even when the next
                // byte is a digit (unlike \x)
                other => out.push_str(&format!("\\{other:03o}")),
            }
        }
        out.push('"');
        out
    }

    fn float_lit(v: f64) -> String {
        // Non-finite literals (unreleased, language-gaps D4): no C literal
        // token denotes them, so they are built with clang's header-free
        // builtins. `nan` needs a (const char*) argument; "" is the plain
        // quiet NaN. `-inf` is the unary minus applied to this text.
        if v.is_nan() {
            return "(__builtin_nan(\"\"))".to_string();
        }
        if v.is_infinite() {
            return if v > 0.0 { "(__builtin_inf())".to_string() } else { "(-__builtin_inf())".to_string() };
        }
        let s = format!("{v}");
        if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("nan") {
            s
        } else {
            format!("{s}.0")
        }
    }

    fn fresh_tmp(&mut self) -> String {
        self.tmpn += 1;
        format!("ax_t{}", self.tmpn)
    }

    /// Register (once) a formatter for one distinct format spec and answer
    /// its function name. Names follow FIRST-USE order and the definitions are
    /// emitted in BTreeMap (spec) order; both are content-derived, which is
    /// what keeps the emitted C byte-identical across processes.
    fn fmt_helper(&mut self, key: &str, make: impl FnOnce(&str) -> String) -> String {
        if let Some((name, _)) = self.fmt_helpers.get(key) {
            return name.clone();
        }
        let name = format!("ax_fmt_{}", self.fmt_count);
        self.fmt_count += 1;
        let body = make(&name);
        self.fmt_helpers.insert(key.to_string(), (name.clone(), body));
        name
    }

    // ---- runtime reflection (unreleased, language-gaps A4) ----

    /// A unique, unambiguous key for a type in the reflection registry.
    /// NOT `type_token`: that maps int and bool to the same C token (`i`),
    /// while the metadata table must tell them apart (names, kinds, sizes).
    fn reflect_key(t: &Type) -> String {
        match t {
            Type::Int => "int".into(),
            Type::Float => "float".into(),
            Type::Bool => "bool".into(),
            Type::Str => "string".into(),
            Type::Void => "void".into(),
            Type::None => "none".into(),
            Type::Any => "any".into(),
            Type::Generator(i) => format!("generator({})", Self::reflect_key(i)),
            Type::TypeInfo => "typeinfo".into(),
            Type::ReflectValue => "reflectvalue".into(),
            Type::Struct(n) => format!("struct:{n}"),
            Type::Opt(i) => format!("opt({})", Self::reflect_key(i)),
            Type::Dict(i) => format!("dict({})", Self::reflect_key(i)),
            Type::Set(i) => format!("set({})", Self::reflect_key(i)),
            Type::Array { elem, len } => format!("array({},{len})", Self::reflect_key(elem)),
            Type::Ref(i) => format!("ref({})", Self::reflect_key(i)),
            Type::Tuple(es) => {
                let mut s = String::from("tuple(");
                for (i, e) in es.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push_str(&Self::reflect_key(e));
                }
                s.push(')');
                s
            }
            Type::FnPtr { ret, params } => {
                let mut s = String::from("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push_str(&Self::reflect_key(p));
                }
                s.push_str(")->");
                s.push_str(&Self::reflect_key(ret));
                s
            }
            // closures (unreleased, language-gaps C2) are a distinct type
            // (a callable value carrying an environment), so they get their
            // own key/kind; the signature metadata below still treats them
            // as function-like (parameter types + return type).
            Type::Closure { ret, params } => {
                let mut s = String::from("closure(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push_str(&Self::reflect_key(p));
                }
                s.push_str(")->");
                s.push_str(&Self::reflect_key(ret));
                s
            }
        }
    }

    /// Register `t` and every type its metadata mentions; answer its id.
    ///
    /// Registration runs while function bodies are emitted and forces the C
    /// representation into existence (`c_type` / `register_type`) BEFORE
    /// `assemble` builds `type_defs_text` — the metadata block is emitted
    /// after the type definitions, so a metadata-only mention of an array /
    /// tuple / nullable / dict / set type must already have its typedef or
    /// struct registered.
    ///
    /// Ids are handed out in first-use order. Every later step iterates with
    /// `0..reflect_list.len()` (a Vec), never over a hash map, so the emitted
    /// C is deterministic across runs.
    fn reflect_register(&mut self, t: &Type) -> Result<usize, String> {
        let key = Self::reflect_key(t);
        if let Some(id) = self.reflect_ids.get(&key) {
            return Ok(*id);
        }
        let id = self.reflect_list.len();
        self.reflect_ids.insert(key, id);
        self.reflect_list.push(t.clone());
        let _ = self.c_type(t);
        self.register_type(t);
        match t {
            Type::Struct(n) => {
                if let Some(variants) = self.enums.get(n).cloned() {
                    for (_, fields) in &variants {
                        for ft in fields {
                            self.reflect_register(ft)?;
                        }
                    }
                } else if let Some(fields) = self.struct_fields.get(n).cloned() {
                    for (_, ft) in &fields {
                        self.reflect_register(ft)?;
                    }
                }
            }
            Type::Array { elem, .. } => {
                self.reflect_register(elem)?;
            }
            Type::Tuple(elems) => {
                for e in elems {
                    self.reflect_register(e)?;
                }
            }
            Type::Opt(inner) | Type::Dict(inner) | Type::Set(inner) | Type::Ref(inner) => {
                self.reflect_register(inner)?;
            }
            Type::FnPtr { ret, params } | Type::Closure { ret, params } => {
                self.reflect_register(ret)?;
                for p in params {
                    self.reflect_register(p)?;
                }
            }
            _ => {}
        }
        Ok(id)
    }

    /// The metadata `kind` string for a registered type. Scalars use the
    /// same spelling `any_tag` has always answered ("int", "float", "bool",
    /// "string"); declared types and containers get their structural kind.
    fn reflect_kind_of(&self, t: &Type) -> &'static str {
        match t {
            Type::Int => "int",
            Type::Float => "float",
            Type::Bool => "bool",
            Type::Str => "string",
            Type::Void => "void",
            Type::None => "none",
            Type::Any => "any",
            Type::Generator(_) => "generator",
            Type::TypeInfo => "typeinfo",
            Type::ReflectValue => "reflectvalue",
            Type::Struct(n) => {
                if self.enums.contains_key(n) {
                    "enum"
                } else {
                    "struct"
                }
            }
            Type::Opt(_) => "nullable",
            Type::Dict(_) => "dict",
            Type::Set(_) => "set",
            Type::Array { .. } => "array",
            Type::Tuple(_) => "tuple",
            Type::FnPtr { .. } => "fn",
            Type::Closure { .. } => "closure",
            Type::Ref(_) => "ref",
        }
    }

    /// The C expression for the byte size of a registered type's value
    /// representation (mirrors `sizeof(T)`; the void/None placeholders are
    /// only reachable through a function signature's return type).
    fn reflect_size_expr(&mut self, t: &Type) -> String {
        match t {
            Type::Void => "0".to_string(),
            _ => format!("(long long)sizeof({})", self.c_type(t)),
        }
    }

    /// The lookup id of a type that `reflect_register` has already walked.
    fn reflect_id_of(&self, t: &Type) -> Result<usize, String> {
        let key = Self::reflect_key(t);
        self.reflect_ids
            .get(&key)
            .copied()
            .ok_or_else(|| format!("internal error: reflection type '{key}' was not registered"))
    }

    /// The metadata tables, the runtime helpers and the per-type shims.
    /// Emitted only when `used_reflect` is set; a program that never
    /// reflects emits none of this text and no error slot.
    fn reflect_defs_text(&mut self) -> Result<String, String> {
        let n = self.reflect_list.len();
        let mut out = String::new();
        out.push_str(
            "/* ---- runtime reflection (unreleased, language-gaps A4) ----\n   \
             Metadata lives in static tables, so every query below is a real\n   \
             run-time lookup of a descriptor value — never a compile-time\n   \
             constant pasted into the call site. */\n",
        );
        out.push_str("struct ax_typeinfo;\nstruct ax_fieldinfo;\nstruct ax_variantinfo;\n");
        out.push_str("struct ax_fieldinfo { char* name; const struct ax_typeinfo* type; long long offset; };\n");
        out.push_str("struct ax_variantinfo { char* name; long long field_count; const struct ax_fieldinfo* fields; };\n");
        out.push_str(
            "struct ax_typeinfo {\n    \
             char* name;\n    char* kind;\n    long long size;\n    \
             long long field_count;\n    const struct ax_fieldinfo* fields;\n    \
             long long variant_count;\n    const struct ax_variantinfo* variants;\n    \
             const struct ax_typeinfo* elem;\n    long long array_len;\n    \
             long long tuple_len;\n    const struct ax_typeinfo* const* tuple_elems;\n    \
             const long long* tuple_offsets;\n    long long param_count;\n    \
             const struct ax_typeinfo* const* param_types;\n    \
             const struct ax_typeinfo* ret;\n    long long tag_offset;\n};\n",
        );
        out.push_str("struct ax_reflect { const struct ax_typeinfo* ti; void* data; };\n\n");
        // Tentative definitions first: any descriptor may point at any other
        // (enums are recursive), and a pointer to an incomplete object is a
        // valid static initializer in C. The real definitions follow.
        for id in 0..n {
            out.push_str(&format!("static const struct ax_typeinfo ax_ti_{id};\n"));
        }
        if n > 0 {
            out.push('\n');
        }

        // 1. field tables: struct fields and enum variant fields
        for id in 0..n {
            let t = self.reflect_list[id].clone();
            let Type::Struct(sname) = &t else { continue };
            if let Some(variants) = self.enums.get(sname).cloned() {
                let cname = self.c_ident(sname);
                let field_names = self.enum_field_names.get(sname).cloned().unwrap_or_default();
                for (vi, (_, fields)) in variants.iter().enumerate() {
                    if fields.is_empty() {
                        continue;
                    }
                    let mut entries = Vec::with_capacity(fields.len());
                    for (fi, fty) in fields.iter().enumerate() {
                        let fname = field_names
                            .get(vi)
                            .and_then(|names| names.get(fi))
                            .cloned()
                            .unwrap_or_else(|| format!("f{fi}"));
                        let fid = self.reflect_id_of(fty)?;
                        entries.push(format!(
                            "{{ {}, &ax_ti_{fid}, __builtin_offsetof(struct ax_enum_{cname}, ax_u.v{vi}.f{fi}) }}",
                            Self::c_string_lit(&fname)
                        ));
                    }
                    out.push_str(&format!(
                        "static const struct ax_fieldinfo ax_fi_{id}_v{vi}[] = {{ {} }};\n",
                        entries.join(", ")
                    ));
                }
                let mut ventries = Vec::with_capacity(variants.len());
                for (vi, (vname, fields)) in variants.iter().enumerate() {
                    let arr = if fields.is_empty() { "0".to_string() } else { format!("ax_fi_{id}_v{vi}") };
                    ventries.push(format!("{{ {}, {}, {} }}", Self::c_string_lit(vname), fields.len(), arr));
                }
                out.push_str(&format!(
                    "static const struct ax_variantinfo ax_vi_{id}[] = {{ {} }};\n",
                    ventries.join(", ")
                ));
            } else if let Some(fields) = self.struct_fields.get(sname).cloned() {
                if fields.is_empty() {
                    continue;
                }
                let cname = self.c_ident(sname);
                let mut entries = Vec::with_capacity(fields.len());
                for (fname, fty) in &fields {
                    let fid = self.reflect_id_of(fty)?;
                    let cf = self.c_ident(fname);
                    entries.push(format!(
                        "{{ {}, &ax_ti_{fid}, __builtin_offsetof(struct {cname}, {cf}) }}",
                        Self::c_string_lit(fname)
                    ));
                }
                out.push_str(&format!(
                    "static const struct ax_fieldinfo ax_fi_{id}[] = {{ {} }};\n",
                    entries.join(", ")
                ));
            }
        }

        // 2. tuple element descriptor arrays + byte-offset arrays
        for id in 0..n {
            let t = self.reflect_list[id].clone();
            let Type::Tuple(elems) = &t else { continue };
            let tname = format!("ax_tuple_{}", Self::type_token(&t));
            let mut pents = Vec::with_capacity(elems.len());
            let mut oents = Vec::with_capacity(elems.len());
            for (i, e) in elems.iter().enumerate() {
                let eid = self.reflect_id_of(e)?;
                pents.push(format!("&ax_ti_{eid}"));
                oents.push(format!("__builtin_offsetof({tname}, _{i})"));
            }
            out.push_str(&format!(
                "static const struct ax_typeinfo* const ax_te_{id}[] = {{ {} }};\n",
                pents.join(", ")
            ));
            out.push_str(&format!(
                "static const long long ax_to_{id}[] = {{ {} }};\n",
                oents.join(", ")
            ));
        }

        // 3. function-type parameter descriptor arrays
        for id in 0..n {
            let t = self.reflect_list[id].clone();
            let (Type::FnPtr { params, .. } | Type::Closure { params, .. }) = &t else { continue };
            if params.is_empty() {
                continue;
            }
            let mut pents = Vec::with_capacity(params.len());
            for p in params {
                let pid = self.reflect_id_of(p)?;
                pents.push(format!("&ax_ti_{pid}"));
            }
            out.push_str(&format!(
                "static const struct ax_typeinfo* const ax_fp_{id}[] = {{ {} }};\n",
                pents.join(", ")
            ));
        }

        // 4. the descriptors themselves
        for id in 0..n {
            let t = self.reflect_list[id].clone();
            let name = format!("{t}");
            let kind = self.reflect_kind_of(&t);
            let size = self.reflect_size_expr(&t);
            let mut init = format!(
                ".name = {}, .kind = {}, .size = {size}",
                Self::c_string_lit(&name),
                Self::c_string_lit(kind)
            );
            match &t {
                Type::Struct(sname) if self.enums.contains_key(sname) => {
                    let count = self.enums.get(sname).map(|e| e.len()).unwrap_or(0);
                    init.push_str(&format!(", .variant_count = {count}, .variants = ax_vi_{id}"));
                }
                Type::Struct(sname) => {
                    let count = self.struct_fields.get(sname).map(|f| f.len()).unwrap_or(0);
                    if count > 0 {
                        init.push_str(&format!(", .field_count = {count}, .fields = ax_fi_{id}"));
                    }
                }
                Type::Array { elem, len } => {
                    let eid = self.reflect_id_of(elem)?;
                    init.push_str(&format!(", .elem = &ax_ti_{eid}, .array_len = {len}"));
                }
                Type::Dict(inner) | Type::Set(inner) => {
                    let iid = self.reflect_id_of(inner)?;
                    init.push_str(&format!(", .elem = &ax_ti_{iid}"));
                }
                Type::Opt(inner) => {
                    let iid = self.reflect_id_of(inner)?;
                    let inner_tok = Self::type_token(inner);
                    init.push_str(&format!(
                        ", .elem = &ax_ti_{iid}, .tag_offset = __builtin_offsetof(struct ax_opt_{inner_tok}, has)"
                    ));
                }
                Type::Tuple(elems) => {
                    init.push_str(&format!(
                        ", .tuple_len = {}, .tuple_elems = ax_te_{id}, .tuple_offsets = ax_to_{id}",
                        elems.len()
                    ));
                }
                Type::FnPtr { ret, params } | Type::Closure { ret, params } => {
                    let rid = self.reflect_id_of(ret)?;
                    init.push_str(&format!(", .param_count = {}, .ret = &ax_ti_{rid}", params.len()));
                    if !params.is_empty() {
                        init.push_str(&format!(", .param_types = ax_fp_{id}"));
                    }
                }
                _ => {}
            }
            out.push_str(&format!("static const struct ax_typeinfo ax_ti_{id} = {{ {init} }};\n"));
        }
        out.push('\n');

        // 5. runtime helpers: every lookup validates the runtime index /
        // name / kind and reports through the ordinary catchable error slot.
        out.push_str(REFLECT_HELPERS);

        // 6. per-type by-value box helpers for `reflect(x)`: a C function
        // parameter is a copy, so a struct literal or call result needs no
        // address at the call site.
        let boxed: Vec<usize> = self.reflect_boxed.iter().copied().collect();
        for id in boxed {
            let t = self.reflect_list[id].clone();
            let param = self.c_decl(&t, "v");
            out.push_str(&format!(
                "static struct ax_reflect* ax_reflect_make_{id}({param}) {{\n    return ax_reflect_box(&ax_ti_{id}, (void*)&v);\n}}\n"
            ));
        }
        // 7. per-struct by-value getter shims for `get_field_*`
        let getter_ids: Vec<usize> = self.reflect_getters.iter().copied().collect();
        for id in getter_ids {
            let Type::Struct(sname) = self.reflect_list[id].clone() else {
                return Err("internal error: a getter shim was requested for a non-struct type".into());
            };
            let cname = self.c_ident(&sname);
            out.push_str(&format!(
                "static long long ax_reflect_get_int_{id}(struct {cname} v, char* name) {{ return ax_ti_get_int(&ax_ti_{id}, (void*)&v, name, \"get_field_int\"); }}\n\
                 static double ax_reflect_get_float_{id}(struct {cname} v, char* name) {{ return ax_ti_get_float(&ax_ti_{id}, (void*)&v, name, \"get_field_float\"); }}\n\
                 static long long ax_reflect_get_bool_{id}(struct {cname} v, char* name) {{ return ax_ti_get_bool(&ax_ti_{id}, (void*)&v, name, \"get_field_bool\"); }}\n\
                 static char* ax_reflect_get_str_{id}(struct {cname} v, char* name) {{ return ax_ti_get_str(&ax_ti_{id}, (void*)&v, name, \"get_field_str\"); }}\n"
            ));
        }
        out.push('\n');
        Ok(out)
    }

    // ---- module assembly ----

    fn assemble(mut self, protos: Vec<String>, bodies: Vec<String>) -> Result<String, String> {
        if !self.sigs.contains_key("main") {
            return Err("internal error: main missing at codegen".into());
        }
        // a missing dict key raises, so any program with a dict needs the slot
        if !self.dict_structs.is_empty() {
            self.used_err = true;
        }
        // a checked division (`ax_idiv` / `ax_imod`) reports a zero divisor
        // through the same slot (unreleased, gap D3)
        if self.used_div {
            self.used_err = true;
        }
        // the `ax_any_*` accessors report a wrong-tag read through the slot
        // (unreleased, B1)
        if self.used_any {
            self.used_err = true;
        }
        // runtime reflection (unreleased, A4): the dynamic field/index/kind
        // checks report through the same slot, so the statics and the main
        // wrapper check are needed whenever reflection is in play
        if self.used_reflect {
            self.used_err = true;
        }
        let main_ret = self.sigs["main"].ret.clone();
        let mut s = String::new();
        s.push_str("/* Generated by the Aoxn C backend. Do not edit.\n");
        s.push_str("   No C standard headers: the runtime surface uses __builtin_* forms\n");
        s.push_str("   and every other C function is an Aoxn `extern def` declaration. */\n\n");

        if crate::platform::target_os_name() == "macos" {
            // Match Darwin's modern inode layout without changing user extern names.
            s.push_str("#if defined(__x86_64__)\n#pragma redefine_extname stat stat$INODE64\n#pragma redefine_extname lstat lstat$INODE64\n#pragma redefine_extname fstat fstat$INODE64\n#pragma redefine_extname readdir readdir$INODE64\n#pragma redefine_extname opendir opendir$INODE64\n#endif\n\n");
        }
        for decl in self.extern_decls.values() {
            s.push_str(decl);
            s.push('\n');
        }
        if !self.extern_decls.is_empty() {
            s.push('\n');
        }

        // generators (unreleased, language-gaps C3): one uniform heap handle
        // for every generator function. A generator's C function allocates a
        // per-function FRAME (declared in gen_defs below) whose first member is
        // this header; `ax_step` is the generator's resumable state machine and
        // `ax_state` is its program counter (-1 = done). The typedef must come
        // before the type definitions because a struct field may be
        // `generator[T]` (= `ax_gen*`).
        if self.used_gen {
            s.push_str(
                "/* generators (unreleased, language-gaps C3): a lazy handle over a heap frame.\n   ax_step returns 1 and copies the next value through ax_out, or 0 at the end. */\n\
                 typedef struct ax_gen ax_gen;\n\
                 struct ax_gen { int (*ax_step)(ax_gen* ax_self, void* ax_out); int ax_state; };\n\
                 static int ax_gen_step(ax_gen* ax_g, void* ax_out) { return ax_g->ax_step(ax_g, ax_out); }\n\n",
            );
        }

        // the exception slot (v0.40.0) must exist before anything that reads
        // or writes it — including the generated dict helpers, which report a
        // missing key through it. Two statics, no headers, no unwinder.
        if self.used_err {
            s.push_str("static long long ax_err_pending = 0;\nstatic char* ax_err_msg = 0;\n\n");
        }

        // trait handles are called out by pointer in struct fields, array
        // typedefs, nullable carriers and function prototypes, so the opaque
        // struct name is forward-declared before the type graph. The full
        // definition (vtable struct + boxes) is emitted after the function
        // prototypes, where the shims can name the concrete impl functions.
        if !self.traits.is_empty() {
            let names: Vec<String> = self.traits.keys().cloned().collect();
            for n in &names {
                s.push_str(&format!("struct ax_trait_{};\n", self.c_ident(n)));
            }
            s.push('\n');
        }
        s.push_str(&self.type_defs_text()?);
        s.push('\n');
        if !self.enums.is_empty() {
            s.push_str(&self.enum_defs_text()?);
            s.push('\n');
        }
        if self.used_any {
            // `Any` (unreleased, language-gaps B1): a heap handle whose first
            // word is the runtime tag (1 int / 2 float / 3 bool / 4 string)
            // and whose payload is a union. `any_wrap` tags, the accessors
            // read (an accessor for the wrong tag aborts through the ordinary
            // error machinery, so a mistyped Any is a runtime report rather
            // than a misread union).
            s.push_str(
                "struct ax_any { long long ax_tag; union { long long i; double f; int b; char* s; } ax_v; };\n\
                 static struct ax_any* ax_any_new(long long tag) {\n    \
                 struct ax_any* a = (struct ax_any*)__builtin_malloc(sizeof(struct ax_any));\n    \
                 a->ax_tag = tag; a->ax_v.i = 0;\n    \
                 return a;\n}\n\
                 static struct ax_any* ax_any_wrap_i(long long x) { struct ax_any* a = ax_any_new(1); a->ax_v.i = x; return a; }\n\
                 static struct ax_any* ax_any_wrap_f(double x) { struct ax_any* a = ax_any_new(2); a->ax_v.f = x; return a; }\n\
                 static struct ax_any* ax_any_wrap_b(long long x) { struct ax_any* a = ax_any_new(3); a->ax_v.b = (int)x; return a; }\n\
                 static struct ax_any* ax_any_wrap_s(char* x) { struct ax_any* a = ax_any_new(4); a->ax_v.s = x; return a; }\n\
                 static char* ax_any_tag(struct ax_any* a) {\n    \
                 if (a->ax_tag == 1) return \"int\";\n    if (a->ax_tag == 2) return \"float\";\n    \
                 if (a->ax_tag == 3) return \"bool\";\n    if (a->ax_tag == 4) return \"string\";\n    \
                 return \"unknown\";\n}\n\
                 static long long ax_any_int(struct ax_any* a) {\n    \
                 if (a->ax_tag != 1) { ax_err_msg = ax_any_tag(a); ax_err_pending = 1; return 0; }\n    \
                 return a->ax_v.i;\n}\n\
                 static double ax_any_float(struct ax_any* a) {\n    \
                 if (a->ax_tag != 2) { ax_err_msg = ax_any_tag(a); ax_err_pending = 1; return 0.0; }\n    \
                 return a->ax_v.f;\n}\n\
                 static long long ax_any_bool(struct ax_any* a) {\n    \
                 if (a->ax_tag != 3) { ax_err_msg = ax_any_tag(a); ax_err_pending = 1; return 0; }\n    \
                 return (long long)a->ax_v.b;\n}\n\
                 static char* ax_any_str(struct ax_any* a) {\n    \
                 if (a->ax_tag != 4) { ax_err_msg = ax_any_tag(a); ax_err_pending = 1; return \"\"; }\n    \
                 return a->ax_v.s;\n}\n\n",
            );
            self.used_err = true;
        }

        // `next(g)` helpers, one per element type (unreleased, C3): each steps
        // the handle into a local of the element type and answers `T | None`.
        // Emitted after the type definitions / enum definitions / Any box they
        // name, and in BTreeMap order so the text is reproducible.
        for body in self.gen_next_helpers.values() {
            s.push_str(body);
            s.push('\n');
        }

        if self.used_reflect {
            // runtime reflection (unreleased, language-gaps A4): the metadata
            // tables, helpers and per-type shims. Emitted only when used, so
            // a program without reflection emits byte-identical C and no
            // error slot.
            let rtext = self.reflect_defs_text()?;
            s.push_str(&rtext);
            s.push('\n');
        }

        // closure helpers (unreleased, C2) may be called from any later
        // helper or user body, so every prototype is emitted before the
        // runtime helper definitions. Definitions follow after the
        // comprehension helpers, where all prototypes are already in scope.
        let has_lambda_helpers = !self.lambda_helpers.is_empty() || !self.raw_thunks.is_empty();
        if has_lambda_helpers {
            for (_, (protos, _)) in &self.lambda_helpers {
                for p in protos {
                    s.push_str(p);
                    s.push('\n');
                }
            }
            for (_, (proto, _)) in &self.raw_thunks {
                s.push_str(proto);
                s.push('\n');
            }
            s.push('\n');
        }

        if self.used_concat {
            s.push_str(
                "static char* ax_concat(const char* a, const char* b) {\n    \
                 long long la = (long long)__builtin_strlen(a);\n    \
                 long long lb = (long long)__builtin_strlen(b);\n    \
                 char* buf = (char*)__builtin_malloc((unsigned long long)(la + lb + 1));\n    \
                 __builtin_memcpy(buf, a, (unsigned long long)la);\n    \
                 __builtin_memcpy(buf + la, b, (unsigned long long)lb);\n    \
                 buf[la + lb] = 0;\n    \
                 return buf;\n}\n\n",
            );
        }
        if self.used_str_i {
            s.push_str(
                "static char* ax_str_i(long long v) {\n    \
                 char* buf = (char*)__builtin_malloc(32);\n    \
                 __builtin_snprintf(buf, 32, \"%lld\", v);\n    \
                 return buf;\n}\n\n",
            );
        }
        if self.used_str_f {
            s.push_str(
                "static char* ax_str_f(double v) {\n    \
                 char* buf = (char*)__builtin_malloc(64);\n    \
                 __builtin_snprintf(buf, 64, \"%f\", v);\n    \
                 return buf;\n}\n\n",
            );
        }
        // integer `/` and `%` (unreleased, gap D3): a zero divisor raises
        // through the error slot (catchable with try/except; uncaught = the
        // main wrapper's report + exit 1) and INT64_MIN / -1 wraps instead of
        // being UB. The float helper answers IEEE inf/NaN on a zero divisor
        // (sign from the operands' sign bits, 0/0 = NaN), so float division is
        // defined for every input too.
        if self.used_div {
            s.push_str(
                "static long long ax_idiv(long long a, long long b) {\n    \
                 if (b == 0) { ax_err_msg = \"division by zero\"; ax_err_pending = 1; return 0; }\n    \
                 if (a == (-9223372036854775807LL - 1) && b == -1) return a;\n    \
                 return a / b;\n}\n\
                 static long long ax_imod(long long a, long long b) {\n    \
                 if (b == 0) { ax_err_msg = \"modulo by zero\"; ax_err_pending = 1; return 0; }\n    \
                 if (a == (-9223372036854775807LL - 1) && b == -1) return 0;\n    \
                 return a % b;\n}\n\n",
            );
        }
        if self.used_fdiv {
            s.push_str(
                "static double ax_fdiv(double a, double b) {\n    \
                 if (b == 0.0) {\n        \
                 if (a != a) return a;\n        \
                 if (a == 0.0) return __builtin_nan(\"\");\n        \
                 int neg = (__builtin_signbit(a) != 0) != (__builtin_signbit(b) != 0);\n        \
                 return neg ? -__builtin_inf() : __builtin_inf();\n    }\n    \
                 return a / b;\n}\n\n",
            );
        }
        // f-string format specifiers: one formatter per distinct spec, in
        // BTreeMap order (content-derived, so the text is reproducible
        // across processes). The C format inside each body was REBUILT from
        // the parsed spec, never copied from the program.
        for (_, (_, body)) in &self.fmt_helpers {
            s.push_str(body);
            s.push('\n');
        }
        // exact integer power for `**` on two ints (v0.51.0). Exponentiation
        // by squaring with a sign-correct tail loop: Python returns a float
        // for a negative exponent, which an int cannot hold, so this answers
        // 0 (and 1 for a base of 1 or -1, whose powers alternate) instead of
        // wrapping. The float arm is `__builtin_pow` and needs no helper.
        if self.used_pow_i {
            s.push_str(
                "static long long ax_pow_int(long long b, long long e) {\n    \
                 if (e < 0) return (b == 1 || b == -1) ? (e % 2 == 0 ? 1 : b) : 0;\n    \
                 long long r = 1;\n    \
                 while (e > 0) {\n        \
                 if ((e & 1) != 0) r *= b;\n        \
                 e >>= 1;\n        \
                 if (e > 0) b *= b;\n    }\n    \
                 return r;\n}\n\n",
            );
        }
        if self.used_bit_pun {
            // union pun: write one member, read the other (C99 6.5.2.3p3) —
            // no header, no UB, exact bits including NaN payloads and -0.0.
            s.push_str(
                "static long long ax_f2bits(double v) {\n    \
                 union { double d; long long i; } u;\n    \
                 u.d = v;\n    \
                 return u.i;\n}\n\
                 static double ax_bits2f(long long v) {\n    \
                 union { double d; long long i; } u;\n    \
                 u.i = v;\n    \
                 return u.d;\n}\n\n",
            );
        }
        if self.used_str_seq {
            // Byte-wise string sequence ops (v0.51.2): `s[i]`, `s[a:b]`,
            // `x in s`, `for c in s`. Aoxn strings are byte sequences and
            // `len(s)` is strlen, so ONE BYTE is what every one of these
            // deals in -- `s[i]` yields a one-BYTE string, and a multi-byte
            // UTF-8 character is several of them. Indices count from the end
            // when negative, and an out-of-range index yields "" rather than
            // reading past the terminator: Aoxn indexing is unchecked C-style
            // everywhere else, but there the caller already owns the bytes,
            // while here a bad index would be OUR out-of-bounds read.
            //
            // The two sentinels mark an OPEN slice end (`s[:3]`, `s[2:]`).
            // They are the two most negative i64 values, which no real bound
            // can be (a string longer than 2^63 bytes is not a string).
            s.push_str(
                "#define AX_NOLO (-9223372036854775807LL - 1)\n\
                 #define AX_NOHI (-9223372036854775807LL)\n\
                 static char* ax_str_at(const char* s, long long i) {\n    \
                 long long n = (long long)__builtin_strlen(s);\n    \
                 if (i < 0) i = i + n;\n    \
                 if (i < 0 || i >= n) { char* e = (char*)__builtin_malloc(1); e[0] = 0; return e; }\n    \
                 char* buf = (char*)__builtin_malloc(2);\n    \
                 buf[0] = s[i];\n    buf[1] = 0;\n    return buf;\n}\n\
                 static char* ax_str_slice(const char* s, long long lo, long long hi) {\n    \
                 long long n = (long long)__builtin_strlen(s);\n    \
                 if (lo == AX_NOLO) lo = 0;\n    if (hi == AX_NOHI) hi = n;\n    \
                 if (lo < 0) lo = lo + n;\n    if (hi < 0) hi = hi + n;\n    \
                 if (lo < 0) lo = 0;\n    if (hi > n) hi = n;\n    if (hi < lo) hi = lo;\n    \
                 char* buf = (char*)__builtin_malloc((unsigned long long)(hi - lo + 1));\n    \
                 __builtin_memcpy(buf, s + lo, (unsigned long long)(hi - lo));\n    \
                 buf[hi - lo] = 0;\n    return buf;\n}\n\
                 static long long ax_str_in(const char* h, const char* n) {\n    \
                 long long lh = (long long)__builtin_strlen(h);\n    \
                 long long ln = (long long)__builtin_strlen(n);\n    \
                 if (ln == 0) return 1;\n    if (ln > lh) return 0;\n    \
                 for (long long i = 0; i + ln <= lh; i++) {\n        \
                 long long j = 0;\n        \
                 while (j < ln && h[i + j] == n[j]) j++;\n        \
                 if (j == ln) return 1;\n    }\n    return 0;\n}\n\n",
            );
        }
        // `x in <array>` (v0.51.2). The array is taken BY VALUE, which is the
        // language's array contract anyway (an array is `[T; N]`, a C struct,
        // and passing one to a function copies) -- so this costs one extra
        // copy on top of the scan and introduces no new aliasing rule.
        for (name, body) in &self.in_helpers {
            s.push_str(body);
            let _ = name;
        }
        if self.used_raw {
            s.push_str(
                "static long long ax_load_i64(long long a) { long long v; __builtin_memcpy(&v, (const void*)a, 8); return v; }\n\
                 static double ax_load_f64(long long a) { double v; __builtin_memcpy(&v, (const void*)a, 8); return v; }\n\
                 static long long ax_load_u8(long long a) { return (long long)*(const unsigned char*)a; }\n\
                 static void ax_store_i64(long long a, long long v) { __builtin_memcpy((void*)a, &v, 8); }\n\
                 static void ax_store_f64(long long a, double v) { __builtin_memcpy((void*)a, &v, 8); }\n\
                 static void ax_store_u8(long long a, long long v) { *(unsigned char*)a = (unsigned char)v; }\n\n",
            );
        }
        for helper in self.rep_helpers.values() {
            s.push_str(helper);
            s.push('\n');
        }
        if !self.rep_helpers.is_empty() {
            s.push('\n');
        }

        // assert/exit (v0.42.0): the generated C never includes a header, so
        // the one libc function they need is declared here. `exit` is a real
        // C symbol with a fixed signature; the shim keeps the call site typed
        // and gives `assert` a single place to abort from.
        if self.used_exit {
            s.push_str(
                "void exit(int);\n\
                 static void ax_exit(long long code) { exit((int)code); }\n\n",
            );
        }
        if self.used_todo {
            // typed holes: print the message + source line and abort. Uses
            // __builtin_printf (no headers) and ax_exit (emitted because
            // used_exit is set alongside used_todo).
            s.push_str(
                "static long long ax_todo_trap(long long line, const char* msg) {\n    \
                 __builtin_printf(\"TODO: line %lld: %s\\n\", line, msg);\n    \
                 ax_exit(70);\n    \
                 return 0;\n}\n\n",
            );
        }
        // argc()/arg(i) (v0.42.0): the wrapper `main` fills these; `ax_arg`
        // returns "" past the end instead of reading out of bounds.
        if self.used_argv {
            s.push_str(
                "static long long ax_argc = 0;\n\
                 static char** ax_argv = 0;\n\
                 static const char* ax_arg(long long i) { return (i >= 0 && i < ax_argc) ? ax_argv[i + 1] : \"\"; }\n\n",
            );
        }

        // generator frame structs (unreleased, C3): field types may name any
        // user struct/enum/array typedef, so they come after the type graph and
        // before the functions that use them.
        for d in &self.gen_defs {
            s.push_str(d);
            s.push('\n');
        }
        for p in &protos {
            s.push_str(p);
            s.push_str(";\n");
        }
        s.push('\n');
        // trait vtables, boxes, shims and dispatch helpers (unreleased, C4
        // residual). Emitted after the prototypes (the shims call the concrete
        // impl functions directly) and before every body (bodies use the
        // dispatch helpers and box constructors). Empty for a program that
        // declares no trait, so its C text is unchanged.
        if !self.traits.is_empty() {
            s.push_str(&self.trait_defs_text()?);
            s.push('\n');
        }
        // comprehension helpers (unreleased) go after the program prototypes
        // (their bodies call user functions) and before the bodies. Every
        // PROTOTYPE is emitted before every DEFINITION: a nested comprehension
        // registers its own helper while the outer one is being built, so the
        // outer body may name a helper defined after it.
        for (_, (proto, _)) in &self.comp_helpers {
            s.push_str(proto);
            s.push('\n');
        }
        if !self.comp_helpers.is_empty() {
            s.push('\n');
        }
        for (_, (_, body)) in &self.comp_helpers {
            s.push_str(body);
            s.push('\n');
        }
        for (_, (_, def)) in &self.lambda_helpers {
            s.push_str(def);
            s.push('\n');
        }
        for (_, (_, def)) in &self.raw_thunks {
            s.push_str(def);
            s.push('\n');
        }
        for b in &bodies {
            s.push_str(b);
            s.push('\n');
        }

        let main_call = if self.used_err {
            // uncaught exceptions surface here: one report, exit 1 (v0.40.0)
            if main_ret == Type::Int {
                "    long long r = aoxn_main();\n    if (ax_err_pending) {\n        __builtin_printf(\"Uncaught exception: %s\\n\", ax_err_msg);\n        return 1;\n    }\n    return (int)r;\n".to_string()
            } else {
                "    aoxn_main();\n    if (ax_err_pending) {\n        __builtin_printf(\"Uncaught exception: %s\\n\", ax_err_msg);\n        return 1;\n    }\n    return 0;\n".to_string()
            }
        } else if main_ret == Type::Int {
            "    return (int)aoxn_main();\n".to_string()
        } else {
            "    aoxn_main();\n    return 0;\n".to_string()
        };
        // The wrapper main takes `argc`/`argv` only when the program asked for
        // its arguments (v0.42.0). That keeps every other program's C text —
        // and therefore the self-host fixed point — byte-identical, and it
        // means the second compiler only has to learn argv when it learns the
        // two builtins.
        let (main_sig, main_prologue) = if self.used_argv {
            (
                "int main(int argc, char** argv) {",
                "    ax_argc = (long long)(argc - 1);\n    ax_argv = argv;\n",
            )
        } else {
            ("int main(void) {", "")
        };
        s.push_str(&format!(
            "#ifdef _WIN32\nlong long _setmode(long long, long long);\n#endif\n\n\
             {main_sig}\n\
             {main_prologue}\
             #ifdef _WIN32\n    _setmode(1, 0x8000);\n#endif\n\
             {main_call}}}\n"
        ));
        Ok(s)
    }

    /// Emit the `ax_enum_*` type definitions and per-variant factories
    /// (unreleased, language-gaps B1). One struct per enum: the variant tag
    /// (its index in declaration order) plus a union of per-variant payload
    /// structs. `Shape.Circle(1.5)` lowers to `ax_enum_Shape_Circle(1.5)`.
    /// The tags are small integers chosen by the declaration order, so the
    /// emitted text is deterministic (no addresses, no hash order).
    fn enum_defs_text(&mut self) -> Result<String, String> {
        let mut out = String::new();
        let names: Vec<String> = self.enums.keys().cloned().collect();
        for name in names {
            let variants = self.enums.get(&name).cloned().unwrap_or_default();
            let cname = self.c_ident(&name);
            out.push_str(&format!("struct ax_enum_{cname} {{\n    long long ax_tag;\n    union {{\n"));
            let mut field_types: Vec<Vec<(Type, String)>> = Vec::new();
            for (vi, (vname, fields)) in variants.iter().enumerate() {
                let ftypes: Vec<(Type, String)> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let ft = self.c_type(t);
                        (t.clone(), format!("{ft} f{i}"))
                    })
                    .collect();
                if ftypes.is_empty() {
                    // a zero-field variant still needs a member so the union
                    // is non-empty (C forbids an empty union)
                    out.push_str(&format!("        char v{vi};\n"));
                } else {
                    out.push_str("        struct {\n");
                    for (_, decl) in &ftypes {
                        out.push_str(&format!("            {decl};\n"));
                    }
                    out.push_str(&format!("        }} v{vi};\n"));
                }
                let _ = vname;
                field_types.push(ftypes);
            }
            out.push_str("    } ax_u;\n};\n");
            // one factory per variant: allocates, sets the tag, stores fields
            for (vi, (vname, fields)) in variants.iter().enumerate() {
                let vc = self.c_ident(vname);
                let params: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let ft = self.c_type(t);
                        format!("{ft} ax_{i}")
                    })
                    .collect();
                let mut f = format!(
                    "static struct ax_enum_{cname}* ax_enum_{cname}_{vc}({}) {{\n    \
                     struct ax_enum_{cname}* e = (struct ax_enum_{cname}*)__builtin_malloc(sizeof(struct ax_enum_{cname}));\n    \
                     __builtin_memset(e, 0, sizeof(struct ax_enum_{cname}));\n    \
                     e->ax_tag = {vi}LL;\n",
                    if params.is_empty() { "void".to_string() } else { params.join(", ") }
                );
                for (i, _) in fields.iter().enumerate() {
                    f.push_str(&format!("    e->ax_u.v{vi}.f{i} = ax_{i};\n"));
                }
                f.push_str("    return e;\n}\n");
                out.push_str(&f);
            }
            out.push('\n');
        }
        Ok(out)
    }

    /// Topological emission of struct definitions and array typedefs: a struct
    /// needs every by-value member type complete, and an array typedef needs
    /// its element type complete. By-value cycles are impossible in a sound
    /// program (infinite size) and are reported as internal errors.
    fn type_defs_text(&mut self) -> Result<String, String> {
        let mut out = String::new();
        let mut done: HashSet<String> = HashSet::new();
        let mut visiting: HashSet<String> = HashSet::new();
        // The uniform closure value (unreleased, C2) has no dependencies on
        // other types, so it is always safe to define first. It is emitted
        // only when some type/expression actually mentions a closure, which
        // keeps every closure-free program's C byte-identical.
        if self.used_closure {
            out.push_str("struct ax_closure { void (*fn)(void); void* env; };\n");
        }

        let mut roots: Vec<String> = Vec::new();
        for name in &self.struct_names {
            roots.push(format!("s:{name}"));
        }
        for name in self.typedefs.keys() {
            roots.push(format!("t:{name}"));
        }
        for name in self.opt_structs.keys() {
            roots.push(format!("o:{name}"));
        }
        for name in self.dict_structs.keys() {
            roots.push(format!("d:{name}"));
        }
        for name in self.set_structs.keys() {
            roots.push(format!("e:{name}"));
        }
        for name in self.tuple_defs.keys() {
            roots.push(format!("x:{name}"));
        }
        roots.sort();

        for root in roots {
            self.visit_type_node(&root, &mut done, &mut visiting, &mut out)?;
        }
        Ok(out)
    }

    fn type_dep_ids(&self, t: &Type, out: &mut Vec<String>) {
        match t {
            Type::Array { elem, len } if !is_generic_len(*len) => {
                out.push(format!("t:{}", Self::typedef_name(elem, *len)));
                self.type_dep_ids(elem, out);
            }
            // a nullable carries its own struct; it must exist before any
            // typedef or field that mentions it (v0.40.0)
            Type::Opt(inner) => {
                out.push(format!("o:ax_opt_{}", Self::type_token(inner)));
                self.type_dep_ids(inner, out);
            }
            // a TRAIT is forward-declared as an opaque handle; it has no
            // struct definition to emit (unreleased, C4 residual)
            Type::Struct(n) if self.traits.contains_key(n) => {}
            Type::Struct(n) => out.push(format!("s:{n}")),
            Type::Tuple(elems) => {
                out.push(format!("x:ax_tuple_{}", Self::type_token(&Type::Tuple(elems.clone()))));
                for e in elems {
                    self.type_dep_ids(e, out);
                }
            }
            _ => {}
        }
    }

    fn visit_type_node(
        &mut self,
        id: &str,
        done: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        out: &mut String,
    ) -> Result<(), String> {
        if done.contains(id) {
            return Ok(());
        }
        if !visiting.insert(id.to_string()) {
            return Err("internal error: recursive aggregate type at codegen".into());
        }
        if let Some(rest) = id.strip_prefix("s:") {
            let fields: Vec<(String, Type)> = self.struct_fields.get(rest).cloned().unwrap_or_default();
            let mut deps = Vec::new();
            for (_, ty) in &fields {
                self.type_dep_ids(ty, &mut deps);
            }
            for d in deps {
                self.visit_type_node(&d, done, visiting, out)?;
            }
            let name = self.c_ident(rest);
            out.push_str(&format!("struct {name} {{\n"));
            for (fname, fty) in &fields {
                let decl = self.c_decl(fty, &self.c_ident(fname));
                out.push_str(&format!("    {decl};\n"));
            }
            out.push_str("};\n");
        } else if let Some(tname) = id.strip_prefix("t:") {
            let (elem, len) = self.typedefs.get(tname).cloned().ok_or_else(|| {
                format!("internal error: typedef '{tname}' referenced but never registered")
            })?;
            let mut deps = Vec::new();
            self.type_dep_ids(&elem, &mut deps);
            for d in deps {
                self.visit_type_node(&d, done, visiting, out)?;
            }
            let decl = self.c_decl(&elem, &format!("data[{len}]"));
            out.push_str(&format!("typedef struct {{\n    {decl};\n}} {tname};\n"));
        } else if let Some(dname) = id.strip_prefix("d:") {
            // `dict[V]` (v0.40.0): two parallel arrays (keys are `char*`,
            // values are V) plus len/cap, kept in INSERTION order so
            // `for k in d` and `dict_del`'s shift behave as they always
            // have. Lookups go through a separate open-addressing index
            // (FNV-1a hash, linear probing) holding index+1 into those
            // arrays, so a lookup is O(1) average instead of a scan.
            let inner = self
                .dict_structs
                .get(dname)
                .cloned()
                .ok_or_else(|| format!("internal error: dict '{dname}' referenced but never registered"))?;
            let mut deps = Vec::new();
            self.type_dep_ids(&inner, &mut deps);
            for d in deps {
                self.visit_type_node(&d, done, visiting, out)?;
            }
            let vt = self.c_type(&inner);
            let tok = Self::type_token(&inner);
            // a missing key raises, but the accessor still has to RETURN
            // something the (already-emitted) statement can hold: a C string
            // gets the empty string rather than a null pointer, so a
            // `print(d["nope"])` in the raising statement cannot print
            // "(null)" and pretend it produced a value.
            let missing = if inner == Type::Str {
                "return \"\";".to_string()
            } else {
                format!("{vt} zero; __builtin_memset(&zero, 0, sizeof(zero)); return zero;")
            };
            out.push_str(&format!(
                "struct {dname} {{
    char** keys;
    {vt}* vals;
    long long len;
    long long cap;
    long long* idx;
    long long icap;
}};
"
            ));
            out.push_str(&format!(
                "static struct {dname}* ax_dict_new_{tok}(void) {{
    struct {dname}* d = (struct {dname}*)__builtin_malloc(sizeof(struct {dname}));
    d->keys = 0; d->vals = 0; d->len = 0; d->cap = 0; d->idx = 0; d->icap = 0;
    return d;
}}
                 static unsigned long long ax_dict_hash_{tok}(char* k) {{
    unsigned long long h = 14695981039346656037ULL;
    while (*k) {{ h = (h ^ (unsigned long long)(unsigned char)(*k)) * 1099511628211ULL; k = k + 1; }}
    return h;
}}
                 static void ax_dict_reindex_{tok}(struct {dname}* d, long long need) {{
    long long ncap = 8;
    while (ncap < need * 2) ncap = ncap * 2;
    d->idx = (long long*)__builtin_realloc(d->idx, (unsigned long long)ncap * (unsigned long long)sizeof(long long));
    for (long long i = 0; i < ncap; i++) d->idx[i] = 0;
    d->icap = ncap;
    for (long long i = 0; i < d->len; i++) {{
        unsigned long long h = ax_dict_hash_{tok}(d->keys[i]) & (unsigned long long)(ncap - 1);
        while (d->idx[h]) h = (h + 1) & (unsigned long long)(ncap - 1);
        d->idx[h] = i + 1;
    }}
}}
                 static long long ax_dict_find_{tok}(struct {dname}* d, char* k) {{
    if (!d->icap) return -1;
    unsigned long long mask = (unsigned long long)(d->icap - 1);
    unsigned long long h = ax_dict_hash_{tok}(k) & mask;
    for (;;) {{
        long long e = d->idx[h];
        if (!e) return -1;
        if (!__builtin_strcmp(d->keys[e - 1], k)) return e - 1;
        h = (h + 1) & mask;
    }}
}}
                 static void ax_dict_set_{tok}(struct {dname}* d, char* k, {vt} v) {{
    long long i = ax_dict_find_{tok}(d, k);
    if (i >= 0) {{ d->vals[i] = v; return; }}
    if (d->len == d->cap) {{
        long long ncap = d->cap ? d->cap * 2 : 4;
        d->keys = (char**)__builtin_realloc(d->keys, (unsigned long long)ncap * (unsigned long long)sizeof(char*));
        d->vals = ({vt}*)__builtin_realloc(d->vals, (unsigned long long)ncap * (unsigned long long)sizeof({vt}));
        d->cap = ncap;
    }}
    if (!d->icap || (d->len + 1) * 2 > d->icap) ax_dict_reindex_{tok}(d, d->len + 1);
    d->keys[d->len] = k;
    d->vals[d->len] = v;
    d->len = d->len + 1;
    unsigned long long mask = (unsigned long long)(d->icap - 1);
    unsigned long long h = ax_dict_hash_{tok}(k) & mask;
    while (d->idx[h]) h = (h + 1) & mask;
    d->idx[h] = d->len;
}}
                 static {vt} ax_dict_get_{tok}(struct {dname}* d, char* k) {{
    long long i = ax_dict_find_{tok}(d, k);
    if (i < 0) {{
        ax_err_msg = \"dict key not found\";
        ax_err_pending = 1;
        {missing}
    }}
    return d->vals[i];
}}
                 static char* ax_dict_del_{tok}(struct {dname}* d, char* k) {{
    long long i = ax_dict_find_{tok}(d, k);
    if (i < 0) return 0;
    d->len = d->len - 1;
    for (long long j = i; j < d->len; j++) {{ d->keys[j] = d->keys[j + 1]; d->vals[j] = d->vals[j + 1]; }}
    if (d->icap) ax_dict_reindex_{tok}(d, d->len);
    return k;
}}

"
            ));
        } else if let Some(sname) = id.strip_prefix("e:") {
            // `set[T]` (unreleased, language-gaps E7): one array of elements
            // in INSERTION order plus an open-addressing index (FNV-1a /
            // mix64, linear probing, slots hold index+1), exactly like the
            // dict's key table without values. T is one of int / float /
            // bool / string (the checker enforces it), each with its own
            // hash + equality snippet.
            let elem = self
                .set_structs
                .get(sname)
                .cloned()
                .ok_or_else(|| format!("internal error: set '{sname}' referenced but never registered"))?;
            let vt = self.c_type(&elem);
            let tok = Self::type_token(&elem);
            let hash_body = match elem {
                Type::Str => format!(
                    "    unsigned long long h = 14695981039346656037ULL;\n    \
                     const char* p = x;\n    \
                     while (*p) {{ h = (h ^ (unsigned long long)(unsigned char)(*p)) * 1099511628211ULL; p = p + 1; }}\n    \
                     return h;\n"
                ),
                Type::Float => "    union { double d; unsigned long long u; } p;\n    \
                     p.d = x;\n    \
                     unsigned long long h = p.u;\n    \
                     h ^= h >> 33; h *= 0xff51afd7ed558ccdULL; h ^= h >> 33;\n    \
                     return h;\n".to_string(),
                _ => "    unsigned long long h = (unsigned long long)x;\n    \
                     h ^= h >> 33; h *= 0xff51afd7ed558ccdULL; h ^= h >> 33;\n    \
                     return h;\n".to_string(),
            };
            let eq_expr = if elem == Type::Str {
                "!__builtin_strcmp(a[e - 1], x)".to_string()
            } else {
                "a[e - 1] == x".to_string()
            };
            out.push_str(&format!(
                "struct {sname} {{\n    {vt}* items;\n    long long len;\n    long long cap;\n    long long* idx;\n    long long icap;\n}};\n"
            ));
            out.push_str(&format!(
                "static struct {sname}* ax_set_new_{tok}(void) {{\n    \
                 struct {sname}* s = (struct {sname}*)__builtin_malloc(sizeof(struct {sname}));\n    \
                 s->items = 0; s->len = 0; s->cap = 0; s->idx = 0; s->icap = 0;\n    \
                 return s;\n}}\n\
                 static unsigned long long ax_set_hash_{tok}({vt} x) {{\n{hash_body}}}\n\
                 static void ax_set_reindex_{tok}(struct {sname}* s, long long need) {{\n    \
                 long long ncap = 8;\n    while (ncap < need * 2) ncap = ncap * 2;\n    \
                 s->idx = (long long*)__builtin_realloc(s->idx, (unsigned long long)ncap * (unsigned long long)sizeof(long long));\n    \
                 for (long long i = 0; i < ncap; i++) s->idx[i] = 0;\n    \
                 s->icap = ncap;\n    \
                 for (long long i = 0; i < s->len; i++) {{\n        \
                 unsigned long long h = ax_set_hash_{tok}(s->items[i]) & (unsigned long long)(ncap - 1);\n        \
                 while (s->idx[h]) h = (h + 1) & (unsigned long long)(ncap - 1);\n        \
                 s->idx[h] = i + 1;\n    }}\n}}\n\
                 static long long ax_set_find_{tok}(struct {sname}* s, {vt} x) {{\n    \
                 if (!s->icap) return -1;\n    \
                 unsigned long long mask = (unsigned long long)(s->icap - 1);\n    \
                 unsigned long long h = ax_set_hash_{tok}(x) & mask;\n    \
                 for (;;) {{\n        \
                 long long e = s->idx[h];\n        \
                 if (!e) return -1;\n        \
                 {vt}* a = s->items;\n        \
                 if ({eq_expr}) return e - 1;\n        \
                 h = (h + 1) & mask;\n    }}\n}}\n\
                 static long long ax_set_add_{tok}(struct {sname}* s, {vt} x) {{\n    \
                 if (ax_set_find_{tok}(s, x) >= 0) return 0;\n    \
                 if (s->len == s->cap) {{\n        \
                 long long ncap = s->cap ? s->cap * 2 : 4;\n        \
                 s->items = ({vt}*)__builtin_realloc(s->items, (unsigned long long)ncap * (unsigned long long)sizeof({vt}));\n        \
                 s->cap = ncap;\n    }}\n    \
                 if (!s->icap || (s->len + 1) * 2 > s->icap) ax_set_reindex_{tok}(s, s->len + 1);\n    \
                 s->items[s->len] = x;\n    s->len = s->len + 1;\n    \
                 unsigned long long mask = (unsigned long long)(s->icap - 1);\n    \
                 unsigned long long h = ax_set_hash_{tok}(x) & mask;\n    \
                 while (s->idx[h]) h = (h + 1) & mask;\n    \
                 s->idx[h] = s->len;\n    return 1;\n}}\n\
                 static long long ax_set_has_{tok}(struct {sname}* s, {vt} x) {{ return ax_set_find_{tok}(s, x) >= 0; }}\n\
                 static long long ax_set_del_{tok}(struct {sname}* s, {vt} x) {{\n    \
                 long long i = ax_set_find_{tok}(s, x);\n    if (i < 0) return 0;\n    \
                 s->len = s->len - 1;\n    \
                 for (long long j = i; j < s->len; j++) s->items[j] = s->items[j + 1];\n    \
                 if (s->icap) ax_set_reindex_{tok}(s, s->len);\n    return 1;\n}}\n\
                 static void ax_set_clear_{tok}(struct {sname}* s) {{\n    \
                 s->len = 0;\n    \
                 for (long long i = 0; i < s->icap; i++) s->idx[i] = 0;\n}}\n\
                 static struct {sname}* ax_set_union_{tok}(struct {sname}* a, struct {sname}* b) {{\n    \
                 struct {sname}* r = ax_set_new_{tok}();\n    \
                 for (long long i = 0; i < a->len; i++) ax_set_add_{tok}(r, a->items[i]);\n    \
                 for (long long i = 0; i < b->len; i++) ax_set_add_{tok}(r, b->items[i]);\n    \
                 return r;\n}}\n\
                 static struct {sname}* ax_set_intersect_{tok}(struct {sname}* a, struct {sname}* b) {{\n    \
                 struct {sname}* r = ax_set_new_{tok}();\n    \
                 for (long long i = 0; i < a->len; i++) if (ax_set_has_{tok}(b, a->items[i])) ax_set_add_{tok}(r, a->items[i]);\n    \
                 return r;\n}}\n\
                 static struct {sname}* ax_set_diff_{tok}(struct {sname}* a, struct {sname}* b) {{\n    \
                 struct {sname}* r = ax_set_new_{tok}();\n    \
                 for (long long i = 0; i < a->len; i++) if (!ax_set_has_{tok}(b, a->items[i])) ax_set_add_{tok}(r, a->items[i]);\n    \
                 return r;\n}}\n\n"
            ));
        } else if let Some(oname) = id.strip_prefix("o:") {
            // `T | None` (v0.40.0): the value plus a presence tag. Structs
            // are laid out the same way the language copies them — by value.
            let inner = self
                .opt_structs
                .get(oname)
                .cloned()
                .ok_or_else(|| format!("internal error: nullable '{oname}' referenced but never registered"))?;
            let mut deps = Vec::new();
            self.type_dep_ids(&inner, &mut deps);
            for d in deps {
                self.visit_type_node(&d, done, visiting, out)?;
            }
            let decl = self.c_decl(&inner, "value");
            out.push_str(&format!("struct {oname} {{\n    {decl};\n    int has;\n}};\n"));
        } else if let Some(xname) = id.strip_prefix("x:") {
            // a tuple (unreleased): an anonymous struct whose members are
            // `_0.._n-1` in declaration order, so the C copy semantics and
            // the aggregate sret ABI apply unchanged
            let elems = self
                .tuple_defs
                .get(xname)
                .cloned()
                .ok_or_else(|| format!("internal error: tuple '{xname}' referenced but never registered"))?;
            let mut deps = Vec::new();
            for e in &elems {
                self.type_dep_ids(e, &mut deps);
            }
            for d in deps {
                self.visit_type_node(&d, done, visiting, out)?;
            }
            out.push_str("typedef struct {\n");
            for (i, e) in elems.iter().enumerate() {
                let decl = self.c_decl(e, &format!("_{i}"));
                out.push_str(&format!("    {decl};\n"));
            }
            out.push_str(&format!("}} {xname};\n"));
        }
        visiting.remove(id);
        done.insert(id.to_string());
        Ok(())
    }

    // ---- traits / interfaces (unreleased, C4 residual) ----

    /// If `want` is a trait type and `actual` a concrete struct with a
    /// validated `impl want for actual:`, the boxing constructor that widens
    /// the value to the trait handle; `None` otherwise.
    fn trait_box_fn(&self, want: &Type, actual: &Type) -> Option<String> {
        let Type::Struct(t) = want else { return None };
        if !self.traits.contains_key(t) {
            return None;
        }
        let Type::Struct(s) = actual else { return None };
        if self.impls.iter().any(|(it, is)| it == t && is == s) {
            Some(format!("ax_box_{}_{}", self.c_ident(t), self.c_ident(s)))
        } else {
            None
        }
    }

    /// The common type of two array-literal element types: mirror of the
    /// checker's `join_types`. Identical types stay themselves; a concrete
    /// struct and a trait it implements join at the trait.
    fn trait_join(&self, a: &Type, b: &Type) -> Option<Type> {
        if a == b {
            return Some(a.clone());
        }
        if self.trait_box_fn(a, b).is_some() {
            return Some(a.clone());
        }
        if self.trait_box_fn(b, a).is_some() {
            return Some(b.clone());
        }
        None
    }

    /// Decode a `@trait:<Trait>:<method>` call_map marker into
    /// `(trait, method, explicit parameter types, return type)`.
    fn trait_target(&self, marker: &str) -> Option<(String, String, Vec<Type>, Type)> {
        let rest = marker.strip_prefix("@trait:")?;
        let (t, m) = rest.split_once(':')?;
        let methods = self.traits.get(t)?;
        let (_, params, ret) = methods.iter().find(|(n, _, _)| n == m)?;
        Some((t.to_string(), m.to_string(), params.clone(), ret.clone()))
    }

    /// Emit everything a trait needs at runtime (unreleased, C4 residual), in
    /// a deterministic order:
    ///
    ///   * per trait: the vtable struct (one typed function-pointer slot per
    ///     declared method, in declaration order), the trait-value struct
    ///     (`struct ax_trait_T { struct ax_vt_T* vt; }`), and one dispatch
    ///     helper `ax_call_T_m` that loads the slot and calls it;
    ///   * per validated `impl T for S`: the box struct (vtable pointer +
    ///     the concrete value), one shim per method that unwraps the box and
    ///     calls the ordinary `<S>.<m>` function, the static vtable, and the
    ///     boxing constructor `ax_box_T_S(v)` used at every concrete->trait
    ///     coercion.
    ///
    /// Called only when the program declares at least one trait, so a
    /// program that does not use the feature keeps byte-identical C. Placed
    /// after the function prototypes: the shims call `<S>.<m>` directly and
    /// the dispatch helpers are called from the function bodies emitted
    /// later.
    fn trait_defs_text(&mut self) -> Result<String, String> {
        let mut out = String::new();
        let names: Vec<String> = self.traits.keys().cloned().collect();
        for tname in &names {
            let methods = self.traits.get(tname).cloned().unwrap_or_default();
            let tc = self.c_ident(tname);
            // vtable struct: one slot per method, in declaration order
            let mut slots: Vec<String> = Vec::new();
            for (mname, params, ret) in &methods {
                let mc = self.c_ident(mname);
                let mut ps: Vec<String> = vec![format!("struct ax_trait_{tc}* ax_self")];
                for (i, p) in params.iter().enumerate() {
                    let ct = self.c_type(p);
                    ps.push(format!("{ct} ax_a{i}"));
                }
                let rt = self.c_type(ret);
                slots.push(format!("    {rt} (*{mc})({});", ps.join(", ")));
            }
            out.push_str(&format!("struct ax_vt_{tc} {{\n{}\n}};\n", slots.join("\n")));
            out.push_str(&format!("struct ax_trait_{tc} {{ struct ax_vt_{tc}* vt; }};\n"));
            // dispatch helper per method: `ax_call_T_m(self, args...)`
            for (mname, params, ret) in &methods {
                let mc = self.c_ident(mname);
                let rt = self.c_type(ret);
                let mut ps: Vec<String> = vec![format!("struct ax_trait_{tc}* ax_self")];
                let mut args: Vec<String> = vec!["ax_self".to_string()];
                for (i, p) in params.iter().enumerate() {
                    let ct = self.c_type(p);
                    ps.push(format!("{ct} ax_a{i}"));
                    args.push(format!("ax_a{i}"));
                }
                let call = format!("ax_self->vt->{mc}({})", args.join(", "));
                let body = if *ret == Type::Void {
                    format!("    {call};\n")
                } else {
                    format!("    return {call};\n")
                };
                out.push_str(&format!("static {rt} ax_call_{tc}_{mc}({}) {{\n{body}}}\n", ps.join(", ")));
            }
            out.push('\n');
        }
        let impls = self.impls.clone();
        for (tname, sname) in impls {
            let methods = self
                .traits
                .get(&tname)
                .cloned()
                .ok_or_else(|| format!("internal error: impl of unknown trait '{tname}' at codegen"))?;
            let tc = self.c_ident(&tname);
            let sc = self.c_ident(&sname);
            let value_ty = self.c_type(&Type::Struct(sname.clone()));
            out.push_str(&format!(
                "struct ax_box_{tc}_{sc} {{ struct ax_vt_{tc}* vt; {value_ty} value; }};\n"
            ));
            let mut shims: Vec<String> = Vec::new();
            for (mname, params, ret) in &methods {
                let mc = self.c_ident(mname);
                let fname = format!("{sname}.{mname}");
                let c_fn = match self.sigs.get(&fname) {
                    Some(sig) => sig.c_name.clone(),
                    None => return Err(format!("internal error: trait impl method '{fname}' missing at codegen")),
                };
                let rt = self.c_type(ret);
                let mut ps: Vec<String> = vec![format!("struct ax_trait_{tc}* ax_self")];
                let mut call_args: Vec<String> = vec!["ax_b->value".to_string()];
                for (i, p) in params.iter().enumerate() {
                    let ct = self.c_type(p);
                    ps.push(format!("{ct} ax_a{i}"));
                    call_args.push(format!("ax_a{i}"));
                }
                let call = format!("{c_fn}({})", call_args.join(", "));
                let body = if *ret == Type::Void {
                    format!("    {call};\n")
                } else {
                    format!("    return {call};\n")
                };
                out.push_str(&format!(
                    "static {rt} ax_shim_{tc}_{sc}_{mc}({}) {{\n    struct ax_box_{tc}_{sc}* ax_b = (struct ax_box_{tc}_{sc}*)ax_self;\n{body}}}\n",
                    ps.join(", ")
                ));
                shims.push(format!("ax_shim_{tc}_{sc}_{mc}"));
            }
            out.push_str(&format!(
                "static struct ax_vt_{tc} ax_vt_{tc}_{sc} = {{ {} }};\n",
                shims.join(", ")
            ));
            out.push_str(&format!(
                "static struct ax_trait_{tc}* ax_box_{tc}_{sc}({value_ty} ax_v) {{\n    \
                 struct ax_box_{tc}_{sc}* ax_b = (struct ax_box_{tc}_{sc}*)__builtin_malloc(sizeof(struct ax_box_{tc}_{sc}));\n    \
                 ax_b->vt = &ax_vt_{tc}_{sc};\n    ax_b->value = ax_v;\n    \
                 return (struct ax_trait_{tc}*)ax_b;\n}}\n\n"
            ));
        }
        Ok(out)
    }

    // ---- function emission ----

    fn gen_fn(&mut self, f: &FnDecl) -> Result<(String, String), String> {
        // generators (unreleased, language-gaps C3): a function that declares
        // `-> generator[T]` AND writes `yield` is lowered to a heap frame + a
        // resumable step function; its C entry point becomes the factory.
        if self.generator_fns.contains(&f.name) {
            return self.gen_gen_fn(f);
        }
        let sig = match self.sigs.get(&f.name) {
            Some(s) => (s.c_name.clone(), s.ret.clone()),
            None => return Err(format!("internal error: unknown function '{}' at codegen", f.name)),
        };
        self.out.clear();
        self.decls.clear();
        self.locals.clear();
        self.narrowed.clear();
        self.withs.clear();
        self.try_with_marks.clear();
        self.loop_with_marks.clear();
        self.tmpn = 0;
        for p in &f.params {
            self.locals.insert(p.name.clone(), p.ty.clone());
        }
        self.cur_ret = f.ret.clone();
        self.exit_label = None;
        if self.fn_raises.contains(&f.name) || self.closure_may_raise {
            // unwind exit: `raise` outside any try lands here and returns a
            // zero value, which the caller never reads (its check jumps first)
            let n = self.tmpn;
            self.tmpn += 1;
            self.exit_label = Some(format!("ax_exit_{n}"));
        }
        self.emit_block(&f.body, 1)?;
        let mut unwind = String::new();
        if let Some(label) = self.exit_label.clone() {
            let zero = self.zero_value(&sig.1);
            let ret_text = if sig.1 == Type::Void { "return;".to_string() } else { format!("return {zero};") };
            unwind = format!("    {label}:;\n    {ret_text}\n");
        }
        self.exit_label = None;
        let decls = std::mem::take(&mut self.decls);
        let body = std::mem::take(&mut self.out);

        let mut params: Vec<String> = f.params.iter().map(|p| self.c_decl(&p.ty, &self.c_ident(&p.name))).collect();
        if params.is_empty() {
            params.push("void".to_string());
        }
        // Insert the whole function declarator into the return type. For a
        // function-pointer return this gives `R (*factory(args))(cb_args)`,
        // not the invalid `R (*)(cb_args) factory(args)`.
        let declarator = format!("{}({})", sig.0, params.join(", "));
        let header = self.c_decl(&sig.1, &declarator);
        let proto = header.clone();
        let mut text = format!("{header} {{\n");
        for d in &decls {
            text.push_str(&format!("    {d}\n"));
        }
        text.push_str(&body);
        text.push_str(&unwind);
        text.push_str("}\n");
        Ok((proto, text))
    }

    /// Lower a GENERATOR function (unreleased, language-gaps C3) to three
    /// pieces of C:
    ///
    ///   * `struct ax_gen_frame_<c>` — the heap frame: the uniform `ax_gen`
    ///     header, then ONE FIELD PER PARAMETER AND LOCAL, so every value
    ///     survives the C `return` that suspends the generator;
    ///   * `static int ax_gen_step_<c>(ax_gen* self, void* out)` — the
    ///     resumable state machine. A `switch` on the saved state jumps to the
    ///     label right after the `yield` that suspended it; each `yield` copies
    ///     its value through `out`, saves the next resume point and returns 1;
    ///     falling off the body (or a bare `return`) answers 0, which is "done";
    ///   * `ax_gen* <c>(params...)` — the ordinary C entry point of the source
    ///     function: allocate + zero the frame, seed the parameters, return the
    ///     handle. THE BODY DOES NOT RUN HERE: nothing executes until the first
    ///     step, which is what makes the iteration lazy.
    ///
    /// `goto` into the middle of loops/if-blocks is why the loop counters of a
    /// `for` inside a generator are frame fields too (see `emit_for`): jumping
    /// back into a loop must find its state intact.
    fn gen_gen_fn(&mut self, f: &FnDecl) -> Result<(String, String), String> {
        let sig = match self.sigs.get(&f.name) {
            Some(s) => (s.c_name.clone(), s.ret.clone()),
            None => return Err(format!("internal error: unknown function '{}' at codegen", f.name)),
        };
        let Type::Generator(_) = &sig.1 else {
            return Err(format!("internal error: '{}' is not a generator at codegen", f.name));
        };
        let frame = format!("ax_gen_frame_{}", sig.0);
        let step = format!("ax_gen_step_{}", sig.0);
        self.out.clear();
        self.decls.clear();
        self.locals.clear();
        self.narrowed.clear();
        self.withs.clear();
        self.try_with_marks.clear();
        self.loop_with_marks.clear();
        self.tmpn = 0;
        self.gen_fields.clear();
        self.gen_resumes = 0;
        self.in_gen_frame = true;
        for p in &f.params {
            // a parameter is a frame field, seeded by the entry function
            self.declare(&p.name, &p.ty);
        }
        self.cur_ret = sig.1.clone();
        self.exit_label = if self.fn_raises.contains(&f.name) {
            let n = self.tmpn;
            self.tmpn += 1;
            Some(format!("ax_exit_{n}"))
        } else {
            None
        };
        self.emit_block(&f.body, 1)?;
        self.in_gen_frame = false;
        let decls = std::mem::take(&mut self.decls);
        let body = std::mem::take(&mut self.out);
        let fields = std::mem::take(&mut self.gen_fields);
        let resumes = self.gen_resumes;
        let exit_label = self.exit_label.take();

        // --- frame struct ---
        let mut fdef = format!("/* generator frame for '{}' (unreleased, C3) */\nstruct {frame} {{\n    ax_gen ax_h;\n", f.name);
        // a frame with no locals at all is still non-empty (the header)
        for d in &fields {
            fdef.push_str(&format!("    {d};\n"));
        }
        fdef.push_str("};\n");
        self.gen_defs.push(fdef);

        // --- resumable step function ---
        let mut st = format!(
            "static int {step}(ax_gen* ax_self, void* ax_out) {{\n    struct {frame}* ax_g = (struct {frame}*)ax_self;\n"
        );
        for d in &decls {
            st.push_str(&format!("    {d}\n"));
        }
        if resumes > 0 {
            st.push_str("    switch (ax_g->ax_h.ax_state) {\n    case 0: break;\n");
            for k in 1..=resumes {
                st.push_str(&format!("    case {k}: goto ax_resume_{k};\n"));
            }
            st.push_str("    default: return 0;\n    }\n");
        }
        st.push_str(&body);
        st.push_str("    ax_g->ax_h.ax_state = -1;\n    return 0;\n");
        if let Some(label) = exit_label {
            // a raise inside the generator unwinds to here: the handle is
            // finished and the caller's pending check propagates the error
            st.push_str(&format!("    {label}:;\n    ax_g->ax_h.ax_state = -1;\n    return 0;\n"));
        }
        st.push_str("}\n");

        // --- the entry point: allocate, seed, return the handle ---
        let mut params: Vec<String> = f.params.iter().map(|p| self.c_decl(&p.ty, &self.c_ident(&p.name))).collect();
        if params.is_empty() {
            params.push("void".to_string());
        }
        let declarator = format!("{}({})", sig.0, params.join(", "));
        let header = self.c_decl(&sig.1, &declarator);
        let mut fac = format!(
            "{header} {{\n    struct {frame}* ax_g = (struct {frame}*)__builtin_malloc(sizeof(struct {frame}));\n    __builtin_memset(ax_g, 0, sizeof(struct {frame}));\n    ax_g->ax_h.ax_step = {step};\n    ax_g->ax_h.ax_state = 0;\n"
        );
        for p in &f.params {
            let id = self.c_ident(&p.name);
            fac.push_str(&format!("    ax_g->{id} = {id};\n"));
        }
        fac.push_str("    return (ax_gen*)ax_g;\n}\n");
        let proto = header;
        Ok((proto, format!("{st}\n{fac}")))
    }

    fn line(&mut self, indent: usize, text: &str) {
        for _ in 0..indent {
            self.out.push_str("    ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// declare a binding in the function's declaration block on first use
    fn declare(&mut self, name: &str, ty: &Type) {
        if !self.locals.contains_key(name) {
            let decl = self.c_decl(ty, &self.c_ident(name));
            if self.in_gen_frame {
                // a generator local lives in the heap FRAME: its value must
                // survive a `yield` (a C local would not)
                self.gen_fields.push(decl);
            } else {
                self.decls.push(format!("{decl};"));
            }
            self.locals.insert(name.to_string(), ty.clone());
        }
    }

    /// The C expression that names a local variable: `name` in an ordinary
    /// function, `ax_g->name` while emitting a generator's state-machine step
    /// (the frame field holds the value across yields).
    fn var_ref(&self, name: &str) -> String {
        let id = self.c_ident(name);
        if self.in_gen_frame {
            format!("ax_g->{id}")
        } else {
            id
        }
    }

    /// A fresh temporary that must survive a `yield`: a frame field while
    /// emitting a generator (returned as `ax_g->name`), otherwise an ordinary
    /// function-scope C local (returned as its name). Used by the generator
    /// `for` loops and `with`'s hidden resource slot.
    fn persistent_temp(&mut self, ty: &Type) -> String {
        let n = self.tmpn;
        self.tmpn += 1;
        let ident = format!("ax_gt{n}");
        let decl = self.c_decl(ty, &ident);
        if self.in_gen_frame {
            self.gen_fields.push(decl);
            format!("ax_g->{ident}")
        } else {
            self.decls.push(format!("{decl};"));
            ident
        }
    }

    /// emit `e` so it initializes a slot of type `want` (v0.40.0): a plain
    /// `T` widens into `T | None` (tag set), a `None` literal into the same
    /// struct (tag clear). Everything else passes through untouched.
    ///
    /// The unreleased C4 residual adds a second widening: a concrete struct
    /// implementing `trait T` boxes into a `T` handle (`ax_box_T_S(value)`)
    /// wherever a `T` (or `T | None`) is expected. The checker proved the
    /// impl exists; the box carries the pointer to the concrete type's
    /// vtable. Everything else still passes through untouched.
    fn emit_coerced(&mut self, e: &Expr, want: &Type) -> Result<Type, String> {
        // an array literal initialized into an annotated array type
        // (unreleased, C4 residual): each element is coerced against the
        // ANNOTATION's element type — which is how a heterogeneous
        // `[Circle(...), Rect(...)]` becomes a `[Shape; 2]` (and how a list of
        // plain values becomes `[int | None; N]`). This runs BEFORE `hint(e)`:
        // a heterogeneous literal has no inferred element type at all, so the
        // annotation is the only thing that can type it. When the inferred and
        // annotated element types already agree this emits exactly the text
        // the plain literal path did.
        if let Type::Array { elem: welem, len: wlen } = want {
            if let Expr::ArrayLit { elems, .. } = e {
                if elems.len() == *wlen {
                    let ct = self.c_type(want);
                    self.out.push_str(&format!("({ct}){{.data = {{"));
                    for (i, el) in elems.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str(", ");
                        }
                        let t = self.emit_coerced(el, welem)?;
                        if t != **welem {
                            return Err("internal error: mixed element types in array literal".into());
                        }
                    }
                    self.out.push_str("}}");
                    return Ok(want.clone());
                }
            }
        }
        let t = self.hint(e)?;
        if let Type::Opt(inner) = want {
            if t == **inner {
                let name = format!("ax_opt_{}", Self::type_token(inner));
                self.out.push_str(&format!("(struct {name}){{ .value = "));
                self.emit_expr_inner(e)?;
                self.out.push_str(", .has = 1 }");
                return Ok(want.clone());
            }
            if t == Type::None {
                let name = format!("ax_opt_{}", Self::type_token(inner));
                let z = self.zero_value(inner);
                self.out.push_str(&format!("(struct {name}){{ .value = {z}, .has = 0 }}"));
                return Ok(want.clone());
            }
            // `Trait | None` initialized from a concrete struct: box, then tag
            if **inner != Type::None {
                if let Some(boxf) = self.trait_box_fn(inner, &t) {
                    let name = format!("ax_opt_{}", Self::type_token(inner));
                    self.out.push_str(&format!("(struct {name}){{ .value = {boxf}("));
                    self.emit_expr_inner(e)?;
                    self.out.push_str("), .has = 1 }");
                    return Ok(want.clone());
                }
            }
        }
        // concrete struct -> trait handle: heap-box the value with its vtable
        if let Some(boxf) = self.trait_box_fn(want, &t) {
            self.out.push_str(&boxf);
            self.out.push('(');
            self.emit_expr_inner(e)?;
            self.out.push(')');
            return Ok(want.clone());
        }
        // A raw function pointer coerces to a closure of the same signature
        // (unreleased, C2): wrap it in a thunk that receives the pointer from
        // the `env` slot and calls it.
        if let (Type::Closure { .. }, Type::FnPtr { .. }) = (want, &t) {
            let ct = self.c_type(want);
            let thunk = self.ensure_raw_thunk(want)?;
            self.out.push_str(&format!("(({ct}){{ (void (*)(void)){thunk}, (void*)(long long)("));
            self.emit_expr_inner(e)?;
            self.out.push_str(") })");
            return Ok(want.clone());
        }
        self.emit_expr_inner(e)
    }

    /// `emit_coerced` with the emitted text split off (the `emit_expr` shape)
    fn emit_coerced_expr(&mut self, e: &Expr, want: &Type) -> Result<(String, Type), String> {
        let start = self.out.len();
        let t = self.emit_coerced(e, want)?;
        let text = self.out.split_off(start);
        Ok((text, t))
    }

    /// zero value of a type, for the `.value` slot of a `None` carrier
    fn zero_value(&mut self, t: &Type) -> String {
        match t {
            // a trait value is a box handle: its zero is the null pointer
            Type::Struct(n) if self.traits.contains_key(n) => "0".to_string(),
            Type::Struct(n) => format!("(struct {}){{0}}", self.c_ident(n)),
            Type::Array { .. } | Type::Tuple(_) => format!("({}){{0}}", self.c_type(t)),
            Type::Closure { .. } => "(struct ax_closure){0, 0}".to_string(),
            _ => "0".to_string(),
        }
    }

/// the element type of an array literal, mirroring the checker's join:
/// `[1, None, 3]` is `[int | None; 3]` (v0.40.0); a concrete struct and a
/// trait it implements join at the trait (unreleased, C4 residual)
    fn array_elem_type(g: &mut GenC, elems: &[Expr]) -> Result<Type, String> {
        let first = g.hint(&elems[0])?;
        if elems.len() == 1 {
            return Ok(first);
        }
        let mut saw_none = first == Type::None;
        let mut inner: Option<Type> = if first == Type::None { None } else { Some(first) };
        for e in &elems[1..] {
            let t = g.hint(e)?;
            if t == Type::None {
                saw_none = true;
            } else if let Some(prev) = &inner {
                if *prev != t {
                    match g.trait_join(prev, &t) {
                        Some(w) => inner = Some(w),
                        None => return Err("internal error: mixed element types in array literal".into()),
                    }
                }
            } else {
                inner = Some(t);
            }
        }
        Ok(match (saw_none, inner) {
            (true, Some(t)) => Type::Opt(Box::new(t)),
            (true, None) => Type::None,
            (false, Some(t)) => t,
            (false, None) => unreachable!(),
        })
    }

    /// the codegen mirror of the checker's `block_returns_all`: did every path
/// through this block leave it? It IS the checker's function, not a second
/// copy. The latch in the `Stmt::If` arm decides which narrowed type the code
/// after an `if` reads, and the checker types that same code with its own
/// verdict — so the two may never disagree. This copy used to count a
/// top-level `return` only ("`raise` joins later"), and an arm that left by
/// `raise`, by a nested `if` or by a `try` read as falling through: the
/// checker accepted `p.x` on the narrowed type and the emitter then had a
/// `P | None` in hand ("internal error: field access on P | None in type
/// hint", or a struct in arithmetic for clang to reject). Mirrored by
/// `c_block_returns_all` in `selfhost/codegen.ax`, which now calls the
/// self-hosted checker's `block_returns_all` the same way.
fn block_returns_all(block: &Block) -> bool {
    crate::typecheck::block_returns_all(block)
}

/// the codegen mirror of the checker's `narrow_target`: does this
/// condition narrow a variable, and what does each branch see?
    fn narrow_target(&self, cond: &Expr) -> Option<(String, Type, Type)> {
        let Expr::Binary { op, lhs, rhs, .. } = cond else { return None };
        let is_not = match op {
            BinOp::Is => false,
            BinOp::IsNot => true,
            _ => return None,
        };
        let (var_expr, other) = (lhs.as_ref(), rhs.as_ref());
        let (var_expr, _other) = if matches!(other, Expr::NoneLit(_)) {
            (var_expr, other)
        } else if matches!(var_expr, Expr::NoneLit(_)) {
            (other, var_expr)
        } else {
            return None;
        };
        let Expr::Var { name, .. } = var_expr else { return None };
        let Type::Opt(inner) = self.locals.get(name)?.clone() else { return None };
        let (then_ty, else_ty) = if is_not {
            ((*inner).clone(), Type::None)
        } else {
            (Type::None, (*inner).clone())
        };
        Some((name.clone(), then_ty, else_ty))
    }

    fn emit_block(&mut self, block: &Block, indent: usize) -> Result<(), String> {
        for stmt in &block.stmts {
            self.emit_stmt(stmt, indent)?;
        }
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt, indent: usize) -> Result<(), String> {
        self.emit_stmt_inner(stmt, indent)?;
        // propagation check (v0.40.0): a statement that called a raiser
        // leaves the slot set; every frame hops to its nearest handler or
        // its unwind exit. Raise/Try manage their own control flow and a
        // Return hands the flag to the caller's check.
        // `Yield` handles its own pending check (the raise must propagate
        // BEFORE the value is copied out and the step returns 1)
        let skip = matches!(stmt, Stmt::Try { .. } | Stmt::Raise { .. } | Stmt::Return { .. } | Stmt::Yield { .. });
        if !skip {
            // Test for an unwind target BEFORE walking the statement. With no
            // target the check below can never emit anything, so walking first
            // was a second full traversal of every expression in the program:
            // pure waste for the many programs with no `raise` and no `try`,
            // where both lists stay empty for the whole function (and
            // `fn_raises` is only consulted inside `expr_may_raise`). The
            // condition is unchanged, so the line is emitted on exactly the
            // same statements as before.
            if let Some(target) = self.catch_labels.last().cloned().or_else(|| self.exit_label.clone()) {
                if self.stmt_may_raise(stmt) {
                    let mark = self.target_with_mark();
                    if mark < self.withs.len() {
                        // `with` resources entered inside this unwind region
                        // are released before the jump (unreleased, C6)
                        self.line(indent, "if (ax_err_pending) {");
                        self.emit_with_cleanups(indent + 1, mark, &crate::typecheck::stmt_pos(stmt))?;
                        self.line(indent + 1, &format!("goto {target};"));
                        self.line(indent, "}");
                    } else {
                        self.line(indent, &format!("if (ax_err_pending) {{ goto {target}; }}"));
                    }
                }
            }
        }
        Ok(())
    }

    /// the `withs` index of the unwind target currently in force: the
    /// nearest `try` handler's mark, or 0 for the function's unwind exit
    fn target_with_mark(&self) -> usize {
        self.try_with_marks.last().copied().unwrap_or(0)
    }

    /// Emit the `close` calls for every active `with` resource entered at or
    /// after index `from`, innermost first (unreleased, language-gaps C6).
    /// The entry stores a HIDDEN temp that holds the acquired resource, not
    /// the user's binding name: when the body re-assigns `name`, the release
    /// must still close the resource that was acquired on entry.
    fn emit_with_cleanups(&mut self, indent: usize, from: usize, pos: &Pos) -> Result<(), String> {
        let _ = pos;
        let active: Vec<(String, String)> = self.withs[from.min(self.withs.len())..].to_vec();
        for (mname, slot) in active.iter().rev() {
            let c_name = self
                .sigs
                .get(mname)
                .map(|s| s.c_name.clone())
                .ok_or_else(|| format!("internal error: `with` release method '{mname}' missing at codegen"))?;
            self.line(indent, &format!("{c_name}({slot});"));
        }
        Ok(())
    }

    /// does this statement (or any expression in it) reach a call that may
    /// raise? Direct calls consult `fn_raises`; a call through a function
    /// pointer may target anything, so it always counts.
    fn stmt_may_raise(&self, s: &Stmt) -> bool {
        match s {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::ExprStmt { expr } => self.expr_may_raise(expr),
            Stmt::MultiLet { expr, .. } => self.expr_may_raise(expr),
            Stmt::If { cond, .. } | Stmt::While { cond, .. } => self.expr_may_raise(cond),
            Stmt::For { iter, .. } => match iter {
                ForIter::Range(args) => args.iter().any(|a| self.expr_may_raise(a)),
                // a `for` over a GENERATOR steps its body inside this frame:
                // the checker marked the site, so it may raise
                ForIter::Array(e) | ForIter::Dict(e) => {
                    self.gen_sites.contains(&(s as *const Stmt as usize)) || self.expr_may_raise(e)
                }
            },
            // a `with` statement's own emitted lines (the resource evaluation,
            // the body statements, the release call) manage their own
            // propagation checks; the statement-level check would duplicate one
            Stmt::With { .. } => false,
            _ => false,
        }
    }

    fn expr_may_raise(&self, e: &Expr) -> bool {
        // A closure call can target any lambda in the program. When some lambda
        // body can raise, conservatively mark every expression as potentially
        // raising so every frame carries an unwind target and checks the slot.
        if self.closure_may_raise {
            return true;
        }
        match e {
            Expr::Call { name, args, .. } => {
                // `next(g)` steps a generator in this frame: may raise
                if self.gen_sites.contains(&(e as *const Expr as usize)) {
                    return true;
                }
                if crate::reflection::may_raise(name) {
                    return true;
                }
                if self.fn_raises.contains(name) || matches!(self.locals.get(name), Some(Type::FnPtr { .. })) {
                    return true;
                }
                args.iter().any(|a| self.expr_may_raise(&a.value))
            }
            // `p.m()` calls `<Type>.m`: a method that raises makes the call
            // raise. The receiver's type is not tracked here, so ask the
            // call_map (the checker recorded the flat method name) and, when
            // absent, only look at the argument expressions.
            Expr::MethodCall { recv, args, .. } => {
                let node = e as *const Expr as usize;
                if let Some(mname) = self.call_map.get(&node) {
                    // a dynamic trait dispatch may reach any impl of that
                    // method; `compute_fn_raises` already marks the calling
                    // function as a raiser when one of them raises, so treat
                    // the call itself as potentially raising (a harmless
                    // over-approximation: only functions with a real unwind
                    // target emit a check)
                    if mname.starts_with("@trait:") || self.fn_raises.contains(mname) {
                        return true;
                    }
                }
                self.expr_may_raise(recv) || args.iter().any(|a| self.expr_may_raise(&a.value))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                if matches!(op, BinOp::Div | BinOp::Mod) {
                    return true;
                }
                // an overloaded operator (unreleased, C5) calls the protocol
                // method the checker recorded under this node's address; that
                // method may raise
                let node = e as *const Expr as usize;
                if let Some(mname) = self.call_map.get(&node) {
                    if self.fn_raises.contains(mname) {
                        return true;
                    }
                }
                self.expr_may_raise(lhs) || self.expr_may_raise(rhs)
            }
            Expr::Unary { op, expr, .. } => {
                if op.overload_method().is_some() {
                    let node = e as *const Expr as usize;
                    if let Some(mname) = self.call_map.get(&node) {
                        if self.fn_raises.contains(mname) {
                            return true;
                        }
                    }
                }
                self.expr_may_raise(expr)
            }
            Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => self.expr_may_raise(expr),
            Expr::Index { arr, idx, .. } => self.expr_may_raise(arr) || self.expr_may_raise(idx),
            Expr::Slice { base, from, to, .. } => {
                self.expr_may_raise(base)
                    || from.as_deref().is_some_and(|e| self.expr_may_raise(e))
                    || to.as_deref().is_some_and(|e| self.expr_may_raise(e))
            }
            Expr::IfExp { then_expr, cond, else_expr, .. } => {
                self.expr_may_raise(cond) || self.expr_may_raise(then_expr) || self.expr_may_raise(else_expr)
            }
            Expr::Field { obj, .. } => self.expr_may_raise(obj),
            Expr::ArrayLit { elems, .. } => elems.iter().any(|e| self.expr_may_raise(e)),
            Expr::TupleLit { elems, .. } => elems.iter().any(|e| self.expr_may_raise(e)),
            Expr::ArrayRep { elem, .. } => self.expr_may_raise(elem),
            Expr::DictLit { entries, .. } => entries
                .iter()
                .any(|(k, v)| self.expr_may_raise(k) || self.expr_may_raise(v)),
            Expr::SetLit { elems, .. } => elems.iter().any(|e| self.expr_may_raise(e)),
            Expr::StructLit { fields, .. } => fields.iter().any(|(_, v)| self.expr_may_raise(v)),
            // A comprehension becomes a helper CALL. Any call inside its body
            // is treated as raising: the loop variable is bound only inside
            // the helper, so a call spelled with it (`[f(x) for f in fs]`) is
            // invisible to this scan and could target any function pointer.
            // Over-approximating only adds a `if (ax_err_pending) goto` after
            // such a statement, which is always safe.
            Expr::Comp { key, expr, iter, cond, .. } => {
                self.expr_may_raise(iter)
                    || key.as_deref().is_some_and(|k| self.expr_may_raise(k))
                    || self.expr_may_raise(expr)
                    || cond.as_deref().is_some_and(|c| self.expr_may_raise(c))
                    || expr_has_call(expr)
                    || key.as_deref().is_some_and(expr_has_call)
                    || cond.as_deref().is_some_and(expr_has_call)
            }
            _ => false,
        }
    }

    /// `{"k": v, ...}` as a STATEMENT: the literal is lowered to an empty
    /// dict plus one `ax_dict_set` per entry, and the result lands in `into`.
    /// (Expression position is rejected: the chain needs statements.)
    fn emit_dict_literal_into(&mut self, entries: &[(Expr, Expr)], dty: &Type, into: &str, indent: usize) -> Result<(), String> {
        let Type::Dict(val) = dty else {
            return Err("internal error: dict literal bound to a non-dict".into());
        };
        let vt = (**val).clone();
        let tok = Self::type_token(&vt);
        let tmp = self.fresh_tmp();
        let decl = self.c_decl(&dty, &tmp);
        self.decls.push(format!("{decl};"));
        self.line(indent, &format!("{tmp} = ax_dict_new_{tok}();"));
        for (k, v) in entries {
            let kt = self.hint(k)?;
            debug_assert_eq!(kt, Type::Str, "dict key type drift");
            let (ktext, _) = self.emit_expr(k)?;
            let (vtext, _) = self.emit_expr(v)?;
            self.line(indent, &format!("ax_dict_set_{tok}({tmp}, {ktext}, {vtext});"));
        }
        if into != tmp {
            self.line(indent, &format!("{into} = {tmp};"));
        }
        Ok(())
    }

    /// `{a, b, ...}` / `set(...)` literal as a STATEMENT (unreleased, E7):
    /// an empty set handle plus one `ax_set_add_T` per element, landing in
    /// `into`. An EMPTY literal (`s: set[int] = {}`) emits only the handle.
    fn emit_set_literal_into(&mut self, elems: &[Expr], sty: &Type, into: &str, indent: usize) -> Result<(), String> {
        let Type::Set(elem) = sty else {
            return Err("internal error: set literal bound to a non-set".into());
        };
        let et = (**elem).clone();
        let tok = Self::type_token(&et);
        let tmp = self.fresh_tmp();
        let decl = self.c_decl(sty, &tmp);
        self.decls.push(format!("{decl};"));
        self.line(indent, &format!("{tmp} = ax_set_new_{tok}();"));
        for e in elems {
            let (etext, _) = self.emit_expr(e)?;
            self.line(indent, &format!("ax_set_add_{tok}({tmp}, {etext});"));
        }
        if into != tmp {
            self.line(indent, &format!("{into} = {tmp};"));
        }
        Ok(())
    }

    /// `[e for v in src]` / `{k: e for v in src [if c]}` (unreleased).
    ///
    /// A comprehension is an EXPRESSION and C has no statement-expression, so
    /// the loop becomes a generated static helper: the source is taken BY
    /// VALUE (an array copy is the language's own contract) plus one
    /// parameter per captured local, sorted by name so the C text is
    /// reproducible across processes. The CALL is emitted where the
    /// comprehension appears, so evaluation order, short-circuiting and
    /// untaken conditional branches behave exactly as written -- hoisting the
    /// loop above the statement would run it under branches that were not
    /// taken.
    fn build_comp(
        &mut self,
        dict: bool,
        key: Option<&Expr>,
        val: &Expr,
        var: &str,
        iter: &Expr,
        cond: Option<&Expr>,
    ) -> Result<Type, String> {
        // 1. source type and text, both resolved in the ENCLOSING scope
        let src_ty = self.hint(iter)?;
        let elem_ty = match &src_ty {
            Type::Array { elem, .. } => (**elem).clone(),
            Type::Dict(_) | Type::Str if dict => Type::Str,
            other => return Err(format!("internal error: a comprehension iterates {other} at codegen")),
        };
        let (src_text, _) = self.emit_expr(iter)?;

        // 2. captured locals: the free names of the body, minus the loop variable
        let mut free = BTreeSet::new();
        let mut bound: Vec<String> = vec![var.to_string()];
        if let Some(k) = key {
            collect_free(k, &mut bound, &self.locals, &mut free);
        }
        collect_free(val, &mut bound, &self.locals, &mut free);
        if let Some(c) = cond {
            collect_free(c, &mut bound, &self.locals, &mut free);
        }
        let mut caps: Vec<(String, Type, String)> = Vec::new();
        for name in &free {
            let t = self
                .locals
                .get(name)
                .cloned()
                .ok_or_else(|| format!("internal error: comprehension capture '{name}' is not a local"))?;
            // a narrowed Opt is captured as the value the branch SEES
            let (cap_ty, arg) = match (self.narrowed.get(name), &t) {
                (Some(nt), Type::Opt(_)) if *nt == Type::None => (Type::None, "0LL".to_string()),
                (Some(nt), Type::Opt(_)) => (nt.clone(), format!("{}.value", self.var_ref(name))),
                _ => (t, self.var_ref(name)),
            };
            caps.push((name.clone(), cap_ty, arg));
        }

        // 3. emit the body in the helper's scope: captures + loop variable
        // (the helper is a SEPARATE C function, so its locals are plain helper
        // parameters even when the comprehension sits inside a generator)
        let mut helper_locals: Locals = HashMap::default();
        for (name, ty, _) in &caps {
            helper_locals.insert(name.clone(), ty.clone());
        }
        helper_locals.insert(var.to_string(), elem_ty.clone());
        let saved_locals = std::mem::replace(&mut self.locals, helper_locals);
        let saved_narrow = std::mem::take(&mut self.narrowed);
        let saved_gen = std::mem::replace(&mut self.in_gen_frame, false);
        let built = (|| -> Result<(String, String, String, Type, bool, bool), String> {
            let key_text = match key {
                Some(k) => {
                    let (t, kt) = self.emit_expr(k)?;
                    if kt != Type::Str {
                        return Err(format!("internal error: dict comprehension key is {kt} at codegen"));
                    }
                    t
                }
                None => String::new(),
            };
            let (val_text, vt) = self.emit_expr(val)?;
            let cond_text = match cond {
                Some(c) => self.emit_expr(c)?.0,
                None => String::new(),
            };
            // The pending-error early return reads `ax_err_pending`, which
            // exists only when the program can raise (a raise statement, a
            // dict read, or a call to a raiser). A program with none of those
            // has no slot to test, so the check follows the slot's own
            // condition instead of the (conservative) may-raise scan.
            let slot = self.used_err
                || !self.fn_raises.is_empty()
                || !self.dict_structs.is_empty()
                || self.used_div;
            let cond_raise = cond.is_some_and(|c| self.expr_may_raise(c)) && slot;
            let body_raise = cond_raise
                || (self.expr_may_raise(val) || key.is_some_and(|k| self.expr_may_raise(k))) && slot;
            let ret_ty = if dict {
                Type::Dict(Box::new(vt))
            } else {
                match &src_ty {
                    Type::Array { len, .. } => Type::Array { elem: Box::new(vt), len: *len },
                    _ => return Err("internal error: list comprehension over a non-array at codegen".into()),
                }
            };
            Ok((key_text, val_text, cond_text, ret_ty, body_raise, cond_raise))
        })();
        self.locals = saved_locals;
        self.narrowed = saved_narrow;
        self.in_gen_frame = saved_gen;
        let (key_text, val_text, cond_text, ret_ty, body_raise, cond_raise) = built?;

        // 4. the helper itself
        let n = self.comp_count;
        self.comp_count = n + 1;
        let fname = format!("ax_comp_{n}");
        let mut params = vec![self.c_decl(&src_ty, "ax_src")];
        for (name, ty, _) in &caps {
            let ident = self.c_ident(name);
            params.push(self.c_decl(ty, &ident));
        }
        let decl = self.c_decl(&ret_ty, &fname);
        let rdecl = self.c_decl(&ret_ty, "ax_r");
        let vident = self.c_ident(var);
        let vdecl = self.c_decl(&elem_ty, &vident);
        let tok = match &ret_ty {
            Type::Dict(v) => Self::type_token(v),
            _ => String::new(),
        };
        let mut body = format!("static {decl}({}) {{\n    {rdecl};\n", params.join(", "));
        if dict {
            body.push_str(&format!("    ax_r = ax_dict_new_{tok}();\n"));
        }
        body.push_str(&format!("    long long ax_i;\n    {vdecl};\n"));
        let (bound_expr, elem_text) = match &src_ty {
            Type::Array { len, .. } => (format!("{len}LL"), "ax_src.data[ax_i]".to_string()),
            Type::Dict(_) => ("ax_src->len".to_string(), "ax_src->keys[ax_i]".to_string()),
            Type::Str => {
                self.used_str_seq = true;
                body.push_str("    long long ax_n = (long long)__builtin_strlen(ax_src);\n");
                ("ax_n".to_string(), "ax_str_at(ax_src, ax_i)".to_string())
            }
            other => return Err(format!("internal error: iterating {other} in a comprehension")),
        };
        body.push_str(&format!("    for (ax_i = 0; ax_i < {bound_expr}; ax_i++) {{\n"));
        body.push_str(&format!("        {vident} = {elem_text};\n"));
        if cond.is_some() {
            body.push_str(&format!("        int ax_ok = {cond_text};\n"));
            if cond_raise {
                body.push_str("        if (ax_err_pending) { return ax_r; }\n");
            }
            body.push_str("        if (!ax_ok) { continue; }\n");
        }
        if dict {
            body.push_str(&format!("        ax_dict_set_{tok}(ax_r, {key_text}, {val_text});\n"));
        } else {
            body.push_str(&format!("        ax_r.data[ax_i] = {val_text};\n"));
        }
        if body_raise {
            body.push_str("        if (ax_err_pending) { return ax_r; }\n");
        }
        body.push_str("    }\n    return ax_r;\n}\n");
        let proto = format!("static {decl}({});", params.join(", "));
        self.comp_helpers.insert(n, (proto, body));

        // 5. the CALL, at the expression's own position
        self.out.push_str(&format!("{fname}({src_text}"));
        for (_, _, arg) in &caps {
            self.out.push_str(", ");
            self.out.push_str(arg);
        }
        self.out.push(')');
        Ok(ret_ty)
    }

    /// Emit one `lambda` expression (unreleased, language-gaps C2) and build
    /// its generated helper the first time the site is seen.
    fn emit_lambda(&mut self, expr: &Expr) -> Result<Type, String> {
        let Expr::Lambda { params, body, .. } = expr else {
            return Err("internal error: emit_lambda on a non-lambda expression".into());
        };
        let site = expr as *const Expr as usize;
        let info = self
            .closure_info
            .get(&site)
            .cloned()
            .ok_or_else(|| format!("internal error: lambda at line {} has no checker info", expr.pos().line))?;
        let n = if let Some(&n) = self.lambda_sites.get(&site) {
            n
        } else {
            let n = self.lambda_count;
            self.lambda_count += 1;
            self.lambda_sites.insert(site, n);
            n
        };

        // Capture arguments are evaluated in the ENCLOSING scope. A narrowed
        // nullable captures the payload the branch sees; a `ref` variable
        // captures the object it currently names (by value).
        let mut cap_args: Vec<String> = Vec::new();
        if !info.raw {
            for (name, _cap_ty) in &info.captures {
                // `var_ref`: inside a generator a captured local lives in the
                // frame (`ax_g->name`), so the capture argument must read there
                let id = self.var_ref(name);
                let text = match (self.narrowed.get(name).cloned(), self.locals.get(name).cloned()) {
                    (Some(nt), Some(Type::Opt(_))) => {
                        if nt == Type::None {
                            "0LL".to_string()
                        } else {
                            format!("{id}.value")
                        }
                    }
                    (_, Some(Type::Ref(_))) => format!("(*{id})"),
                    _ => id,
                };
                cap_args.push(text);
            }
        }

        if !self.lambda_helpers.contains_key(&n) {
            // Emit the body in a clean helper-local scope. `emit_coerced_expr`
            // splits its text off `self.out`, so the enclosing expression
            // prefix is not disturbed.
            let saved_locals = std::mem::take(&mut self.locals);
            let saved_narrowed = std::mem::take(&mut self.narrowed);
            let saved_ret = std::mem::replace(&mut self.cur_ret, info.ret.clone());
            // the lambda helper is a SEPARATE C function: its parameters and
            // captures are plain C locals even when the lambda sits inside a
            // generator body (unreleased, C3 x C2)
            let saved_gen = std::mem::replace(&mut self.in_gen_frame, false);
            let mut helper_locals: Locals = HashMap::default();
            for (p, ty) in params.iter().zip(info.params.iter()) {
                helper_locals.insert(p.name.clone(), ty.clone());
            }
            for (name, ty) in &info.captures {
                helper_locals.insert(name.clone(), ty.clone());
            }
            self.locals = helper_locals;
            let built = self.emit_coerced_expr(body, &info.ret);
            self.locals = saved_locals;
            self.narrowed = saved_narrowed;
            self.cur_ret = saved_ret;
            self.in_gen_frame = saved_gen;
            let (body_text, _) = built?;

            if info.raw {
                let mut pdecls: Vec<String> = params
                    .iter()
                    .zip(info.params.iter())
                    .map(|(p, ty)| self.c_decl(ty, &self.c_ident(&p.name)))
                    .collect();
                if pdecls.is_empty() {
                    pdecls.push("void".to_string());
                }
                let decl = self.c_decl(&info.ret, &format!("ax_lam_{n}({})", pdecls.join(", ")));
                let ret_stmt = if info.ret == Type::Void {
                    format!("    {body_text};\n    return;\n")
                } else {
                    format!("    return {body_text};\n")
                };
                let proto = format!("static {decl};");
                let def = format!("static {decl} {{\n{ret_stmt}}}\n");
                self.lambda_helpers.insert(n, (vec![proto], def));
            } else {
                self.used_closure = true;
                let env_name = format!("ax_lam_env_{n}");
                let mut defs = String::new();
                if !info.captures.is_empty() {
                    defs.push_str(&format!("struct {env_name} {{\n"));
                    for (name, ty) in &info.captures {
                        let id = self.c_ident(name);
                        let d = self.c_decl(ty, &id);
                        defs.push_str(&format!("    {d};\n"));
                    }
                    defs.push_str("};\n");
                }
                // The thunk's hidden env pointer and roll-call locals must not
                // collide with user parameter/capture identifiers.
                let mut used_names: Vec<String> = params.iter().map(|p| self.c_ident(&p.name)).collect();
                used_names.extend(info.captures.iter().map(|(name, _)| self.c_ident(name)));
                let mut env_v = format!("ax_lam_env_v_{n}");
                while used_names.contains(&env_v) {
                    env_v.push('_');
                }
                let mut env_p = format!("ax_lam_env_p_{n}");
                while used_names.contains(&env_p) || env_p == env_v {
                    env_p.push('_');
                }
                let mut thunk_params = vec![format!("void* {env_v}")];
                for (p, ty) in params.iter().zip(info.params.iter()) {
                    thunk_params.push(self.c_decl(ty, &self.c_ident(&p.name)));
                }
                let thunk_decl = self.c_decl(&info.ret, &format!("ax_lam_{n}({})", thunk_params.join(", ")));
                let mut tb = String::new();
                if !info.captures.is_empty() {
                    tb.push_str(&format!("    struct {env_name}* {env_p} = (struct {env_name}*){env_v};\n"));
                    for (name, ty) in &info.captures {
                        let id = self.c_ident(name);
                        let d = self.c_decl(ty, &id);
                        tb.push_str(&format!("    {d} = {env_p}->{id};\n"));
                    }
                }
                if info.ret == Type::Void {
                    tb.push_str(&format!("    {body_text};\n    return;\n"));
                } else {
                    tb.push_str(&format!("    return {body_text};\n"));
                }
                let thunk_proto = format!("static {thunk_decl};");
                defs.push_str(&format!("static {thunk_decl} {{\n{tb}}}\n"));

                // The factory takes the captured VALUES and builds the env.
                // Its parameter names are synthetic, so a capture can never
                // collide with a local.
                let mut fparams = Vec::new();
                for (i, (_, ty)) in info.captures.iter().enumerate() {
                    fparams.push(self.c_decl(ty, &format!("ax_lam_p_{n}_{i}")));
                }
                let fparam_text = if fparams.is_empty() { "void".to_string() } else { fparams.join(", ") };
                let fdecl = format!("static struct ax_closure ax_make_lam_{n}({fparam_text})");
                let fe = format!("ax_lam_e_{n}");
                let fc = format!("ax_lam_c_{n}");
                let mut fb = String::new();
                if !info.captures.is_empty() {
                    fb.push_str(&format!(
                        "    struct {env_name}* {fe} = (struct {env_name}*)__builtin_malloc(sizeof(struct {env_name}));\n"
                    ));
                    for (i, (name, _)) in info.captures.iter().enumerate() {
                        let id = self.c_ident(name);
                        fb.push_str(&format!("    {fe}->{id} = ax_lam_p_{n}_{i};\n"));
                    }
                }
                fb.push_str(&format!("    struct ax_closure {fc};\n"));
                fb.push_str(&format!("    {fc}.fn = (void (*)(void))ax_lam_{n};\n"));
                if info.captures.is_empty() {
                    fb.push_str(&format!("    {fc}.env = 0;\n"));
                } else {
                    fb.push_str(&format!("    {fc}.env = (void*){fe};\n"));
                }
                fb.push_str(&format!("    return {fc};\n"));
                let factory_proto = format!("{fdecl};");
                defs.push_str(&format!("{fdecl} {{\n{fb}}}\n"));
                self.lambda_helpers.insert(n, (vec![thunk_proto, factory_proto], defs));
            }
        }

        if info.raw {
            self.out.push_str(&format!("ax_lam_{n}"));
        } else {
            self.out.push_str(&format!("ax_make_lam_{n}("));
            for (i, arg) in cap_args.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.out.push_str(arg);
            }
            self.out.push(')');
        }
        Ok(info.ty.clone())
    }

    /// One wrapper thunk per distinct closure signature, turning a raw C
    /// function pointer into a closure whose `env` slot holds that pointer.
    fn ensure_raw_thunk(&mut self, closure_ty: &Type) -> Result<String, String> {
        let Type::Closure { ret, params } = closure_ty else {
            return Err("internal error: raw-thunk wrapper for a non-closure type".into());
        };
        let key = Self::type_token(closure_ty);
        let fname = format!("ax_raw_thunk_{key}");
        if self.raw_thunks.contains_key(&key) {
            return Ok(fname);
        }
        let ps: Vec<String> = params.iter().map(|p| self.c_type(p)).collect();
        let args_ty = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        let rt = self.c_type(ret);
        let mut pdecls = vec!["void* ax_raw_env".to_string()];
        for (i, t) in params.iter().enumerate() {
            pdecls.push(self.c_decl(t, &format!("ax_raw_p_{i}")));
        }
        let header = self.c_decl(ret, &format!("{fname}({})", pdecls.join(", ")));
        let call_args: Vec<String> = (0..params.len()).map(|i| format!("ax_raw_p_{i}")).collect();
        let call = format!("(({rt} (*)({args_ty}))ax_raw_env)({})", call_args.join(", "));
        let body = if **ret == Type::Void {
            format!("    {call};\n    return;\n")
        } else {
            format!("    return {call};\n")
        };
        let proto = format!("static {header};");
        let def = format!("static {header} {{\n{body}}}\n");
        self.raw_thunks.insert(key, (proto, def));
        Ok(fname)
    }

    fn emit_stmt_inner(&mut self, stmt: &Stmt, indent: usize) -> Result<(), String> {
        match stmt {
            Stmt::Let { name, ty, expr, .. } => {
                // `r = ref p` (unreleased, language-gaps A1): bind or re-bind
                // a REFERENCE. The right side is an address, not a value, so
                // the pointer slot itself is assigned; the object it names
                // lives in this frame or in one that outlives it (the checker
                // allows no other source), which is why nothing here needs a
                // lifetime.
                if let Expr::RefOf { expr: target, .. } = expr {
                    let rt = match self.locals.get(name).cloned() {
                        Some(t) => t,
                        None => match ty.clone() {
                            Some(t) => t,
                            None => self.hint(expr)?,
                        },
                    };
                    let (text, _) = self.emit_ref_text(target)?;
                    self.declare(name, &rt);
                    self.line(indent, &format!("{} = {text};", self.var_ref(name)));
                    return Ok(());
                }
                // the binding type comes from a prior binding, else the
                // annotation, else the initializer itself. `hint` is asked
                // for LAZILY: an empty dict literal (`d: dict[int] = {}`) has
                // no entry to infer from and errors inside `hint`, yet the
                // annotation already answers the question.
                //
                // `slot` is where the value goes: the variable itself, or —
                // for a reference variable — the object it names (`p = e`
                // writes THROUGH `p`; re-binding it needs `ref` on the right).
                let (bind_ty, slot) = match self.locals.get(name).cloned() {
                    Some(Type::Ref(inner)) => (*inner, format!("(*{})", self.var_ref(name))),
                    Some(t) => (t, self.var_ref(name)),
                    None => match ty.clone() {
                        // the checker rejects `r: ref T = <value>`: a pointer
                        // cannot start life by storing a value through itself
                        Some(Type::Ref(_)) => {
                            return Err(format!(
                                "internal error: reference binding '{name}' initialized with a value at line {}",
                                expr.pos().line
                            ));
                        }
                        Some(t) => (t, self.var_ref(name)),
                        None => {
                            let t = self.hint(expr)?;
                            (t, self.var_ref(name))
                        }
                    },
                };
                self.declare(name, &bind_ty);
                if let Expr::DictLit { entries, .. } = expr {
                    // `s: set[T] = {}` is the EMPTY SET literal (unreleased,
                    // E7): the checker read the annotation and typed it
                    // set[T], so the statement emits a set handle, not a dict.
                    if matches!(bind_ty, Type::Set(_)) {
                        self.emit_set_literal_into(&[], &bind_ty, &slot, indent)?;
                    } else {
                        self.emit_dict_literal_into(entries, &bind_ty, &slot, indent)?;
                    }
                    // the view update below still applies to the binding
                    if self.narrowed.contains_key(name) {
                        self.narrowed.remove(name);
                    }
                    return Ok(());
                }
                if let Expr::SetLit { elems, .. } = expr {
                    self.emit_set_literal_into(elems, &bind_ty, &slot, indent)?;
                    if self.narrowed.contains_key(name) {
                        self.narrowed.remove(name);
                    }
                    return Ok(());
                }
                let (rhs, t) = self.emit_coerced_expr(expr, &bind_ty)?;
                debug_assert_eq!(t, bind_ty, "let binding type drift");
                self.line(indent, &format!("{slot} = {rhs};"));
                // re-narrow the view after a (re-)binding (mirror of the
                // checker): `b = None` is a Let, and the branch now sees None
                if self.narrowed.contains_key(name) {
                    let hint = self.hint(expr)?;
                    if hint == Type::None || matches!(&bind_ty, Type::Opt(inner) if **inner == hint) {
                        self.narrowed.insert(name.clone(), hint);
                    } else {
                        self.narrowed.remove(name);
                    }
                }
            }
            Stmt::MultiLet { names, expr, .. } => {
                // `a, b = f()` (unreleased): evaluate the tuple ONCE into a
                // named slot, then copy each element out — the expression may
                // have effects, and a compound literal read twice would run
                // them twice
                let tty = self.hint(expr)?;
                let Type::Tuple(elems) = tty.clone() else {
                    return Err("internal error: multiple assignment from a non-tuple at codegen".into());
                };
                let tmp = self.fresh_tmp();
                let decl = self.c_decl(&tty, &tmp);
                self.decls.push(format!("{decl};"));
                let (rhs, _) = self.emit_expr(expr)?;
                self.line(indent, &format!("{tmp} = {rhs};"));
                for (i, name) in names.iter().enumerate() {
                    let et = elems[i].clone();
                    self.declare(name, &et);
                    self.line(indent, &format!("{} = {tmp}._{i};", self.var_ref(name)));
                    self.narrowed.remove(name);
                }
            }
            Stmt::Assign { target, expr, .. } => {
                // lvalue text first, then the RHS (same order the LLVM
                // backend evaluates them in)
                let assigned = self.hint(expr)?;
                // dict insert/overwrite mutates through the handle, so it is
                // a plain call statement, not a whole-dict value
                // assignment: `d["k"] = v` becomes `ax_dict_set_T(d, k, v);`
                if let Expr::Index { arr, idx, .. } = target {
                    let start = self.out.len();
                    let base_ty = if arr.is_lvalue() {
                        self.emit_lvalue(arr)?
                    } else {
                        self.emit_expr_inner(arr)?
                    };
                    // The base was emitted SPECULATIVELY to see whether it is a
                    // dict, so it is taken back unconditionally: the non-dict
                    // fallthrough re-emits the whole target below, and leaving
                    // the orphan in `self.out` would splice `m.data[1]` into
                    // the front of the statement (a bare expression that
                    // clang rejects).
                    let dtext = self.out.split_off(start);
                    if let Type::Dict(val) = &base_ty {
                        let tok = Self::type_token(val);
                        let (ktext, _) = self.emit_expr(idx)?;
                        // the value goes through the same coercion as any other
                        // assignment target (T widens into T | None)
                        let vstart = self.out.len();
                        self.emit_coerced(expr, val)?;
                        let vtext = self.out.split_off(vstart);
                        self.line(indent, &format!("ax_dict_set_{tok}({dtext}, {ktext}, {vtext});"));
                        return Ok(());
                    }
                }
                let (lhs, t) = self.emit_lvalue_text(target)?;
                let (rhs, t2) = self.emit_coerced_expr(expr, &t)?;
                debug_assert_eq!(t, t2, "assignment type drift");
                self.line(indent, &format!("{lhs} = {rhs};"));
                // re-narrow the view after a write (mirror of the checker):
                // the variable now provably holds a value of type `assigned`
                if let Expr::Var { name, .. } = target {
                    if self.narrowed.contains_key(name) {
                        if assigned == Type::None || matches!(&t, Type::Opt(inner) if **inner == assigned) {
                            self.narrowed.insert(name.clone(), assigned);
                        } else {
                            self.narrowed.remove(name);
                        }
                    }
                }
            }
            Stmt::If { cond, then_block, else_block, .. } => {
                // nullable narrowing (v0.40.0), mirroring the checker's
                // narrow_target: latch the branch type while each block is
                // emitted so reads yield `.value`, then restore. A then-branch
                // that always returns keeps the else narrowing latched after
                // the `if`, exactly like the checker.
                let narrow = self.narrow_target(cond);
                let (c, _) = self.emit_expr(cond)?;
                self.line(indent, &format!("if ({c}) {{"));
                match &narrow {
                    Some((var, then_ty, _)) => {
                        let saved = self.narrowed.get(var).cloned();
                        self.narrowed.insert(var.clone(), then_ty.clone());
                        self.emit_block(then_block, indent + 1)?;
                        match saved {
                            Some(t) => {
                                self.narrowed.insert(var.clone(), t);
                            }
                            None => {
                                self.narrowed.remove(var);
                            }
                        }
                    }
                    None => self.emit_block(then_block, indent + 1)?,
                }
                let then_exits = Self::block_returns_all(then_block);
                match else_block {
                    Some(eb) => {
                        self.line(indent, "} else {");
                        match &narrow {
                            Some((var, _, else_ty)) => {
                                let saved = self.narrowed.get(var).cloned();
                                self.narrowed.insert(var.clone(), else_ty.clone());
                                self.emit_block(eb, indent + 1)?;
                                match saved {
                                    Some(t) => {
                                        self.narrowed.insert(var.clone(), t);
                                    }
                                    None => {
                                        self.narrowed.remove(var);
                                    }
                                }
                                if then_exits {
                                    self.narrowed.insert(var.clone(), else_ty.clone());
                                }
                            }
                            None => self.emit_block(eb, indent + 1)?,
                        }
                        self.line(indent, "}");
                    }
                    None => {
                        self.line(indent, "}");
                        if let Some((var, _, else_ty)) = &narrow {
                            if then_exits {
                                self.narrowed.insert(var.clone(), else_ty.clone());
                            }
                        }
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                let (c, _) = self.emit_expr(cond)?;
                self.line(indent, &format!("while ({c}) {{"));
                self.loop_with_marks.push(self.withs.len());
                self.emit_block(body, indent + 1)?;
                self.loop_with_marks.pop();
                self.line(indent, "}");
            }
            Stmt::For { var, iter, body, .. } => {
                self.loop_with_marks.push(self.withs.len());
                let r = self.emit_for(var, iter, body, indent);
                self.loop_with_marks.pop();
                r?;
            }
            Stmt::Break { .. } => {
                if let Some(&m) = self.loop_with_marks.last() {
                    self.emit_with_cleanups(indent, m, &crate::typecheck::stmt_pos(stmt))?;
                }
                self.line(indent, "break;");
            }
            Stmt::Continue { .. } => {
                if let Some(&m) = self.loop_with_marks.last() {
                    self.emit_with_cleanups(indent, m, &crate::typecheck::stmt_pos(stmt))?;
                }
                self.line(indent, "continue;");
            }
            Stmt::Return { expr, .. } => {
                // a generator's `return` (the checker allows only a bare one)
                // ENDS the iteration: release any active `with` resources and
                // answer "done" on the next step. The state is set to -1 so a
                // later step never re-enters the frame.
                if self.in_gen_frame {
                    let pos = crate::typecheck::stmt_pos(stmt);
                    if !self.withs.is_empty() {
                        self.emit_with_cleanups(indent, 0, &pos)?;
                    }
                    self.line(indent, "ax_g->ax_h.ax_state = -1;");
                    self.line(indent, "return 0;");
                    return Ok(());
                }
                if self.withs.is_empty() {
                    // unchanged fast path (byte-identical C for programs
                    // without `with`, which the self-host fixed point needs)
                    match expr {
                        None => self.line(indent, "return;"),
                        Some(e) => {
                            // the function's return type decides the coercion
                            let want = self.cur_ret.clone();
                            let (r, _) = self.emit_coerced_expr(e, &want)?;
                            self.line(indent, &format!("return {r};"));
                        }
                    }
                } else {
                    // `with` release on a return (unreleased, C6): evaluate
                    // the result FIRST (its effects and raises happen), hold
                    // it in a temp, release every active resource innermost-
                    // first, then return the temp.
                    let pos = crate::typecheck::stmt_pos(stmt);
                    match expr {
                        None => {
                            self.emit_with_cleanups(indent, 0, &pos)?;
                            self.line(indent, "return;");
                        }
                        Some(e) => {
                            let want = self.cur_ret.clone();
                            let (r, _) = self.emit_coerced_expr(e, &want)?;
                            let t = self.fresh_tmp();
                            let decl = self.c_decl(&want, &t);
                            self.decls.push(format!("{decl};"));
                            self.line(indent, &format!("{t} = {r};"));
                            self.emit_with_cleanups(indent, 0, &pos)?;
                            self.line(indent, &format!("return {t};"));
                        }
                    }
                }
            }
            Stmt::Yield { expr, .. } => {
                // `yield <expr>` (unreleased, language-gaps C3): the value is
                // coerced into the generator's element type, copied through
                // `ax_out`, the NEXT resume point is saved and the step function
                // returns 1. On the next call the `switch` at the top of the
                // step function jumps straight to the label after the yield.
                let Type::Generator(elem) = self.cur_ret.clone() else {
                    return Err(format!(
                        "internal error: `yield` outside a generator at codegen (line {})",
                        crate::typecheck::stmt_pos(stmt).line
                    ));
                };
                let (val, _) = self.emit_coerced_expr(expr, &elem)?;
                // a step-local (decls) holds the value long enough to copy it;
                // it never spans a yield itself
                let t = self.fresh_tmp();
                let decl = self.c_decl(&elem, &t);
                self.decls.push(format!("{decl};"));
                self.line(indent, &format!("{t} = {val};"));
                // if the yielded expression itself raised, the error must
                // propagate from the CALLER'S frame: jumping to the handler /
                // unwind exit here returns 0 without yielding a value, so the
                // pending check after the consumer's step sees it. Releases any
                // `with` entered in the same unwind region first, like every
                // other raising statement.
                if self.expr_may_raise(expr) {
                    if let Some(target) = self.catch_labels.last().cloned().or_else(|| self.exit_label.clone()) {
                        let mark = self.target_with_mark();
                        if mark < self.withs.len() {
                            self.line(indent, "if (ax_err_pending) {");
                            self.emit_with_cleanups(indent + 1, mark, &crate::typecheck::stmt_pos(stmt))?;
                            self.line(indent + 1, &format!("goto {target};"));
                            self.line(indent, "}");
                        } else {
                            self.line(indent, &format!("if (ax_err_pending) {{ goto {target}; }}"));
                        }
                    }
                }
                self.line(indent, &format!("__builtin_memcpy(ax_out, &{t}, sizeof({t}));"));
                let k = self.gen_resumes + 1;
                self.gen_resumes = k;
                self.line(indent, &format!("ax_g->ax_h.ax_state = {k};"));
                self.line(indent, "return 1;");
                self.line(indent, &format!("ax_resume_{k}:;"));
            }
            Stmt::Raise { expr, .. } => {
                self.used_err = true;
                // land in the nearest handler, else unwind out of the fn
                let target = self
                    .catch_labels
                    .last()
                    .cloned()
                    .or_else(|| self.exit_label.clone())
                    .ok_or_else(|| "internal error: raise without an unwind target".to_string())?;
                let (msg, t) = self.emit_expr(expr)?;
                debug_assert_eq!(t, Type::Str, "raise payload type drift");
                // the unwind target's `with` region: resources entered inside
                // it are released before the jump (unreleased, C6); with none
                // active this emits nothing and the C is unchanged
                let mark = self.target_with_mark();
                self.line(indent, &format!("ax_err_msg = {msg};"));
                self.line(indent, "ax_err_pending = 1;");
                self.emit_with_cleanups(indent, mark, &crate::typecheck::stmt_pos(stmt))?;
                self.line(indent, &format!("goto {target};"));
            }
            Stmt::Try { body, err_name, handler, .. } => {
                self.used_err = true;
                let n = self.tmpn;
                self.tmpn += 1;
                let catch = format!("ax_catch_{n}");
                let end = format!("ax_end_{n}");
                self.line(indent, "ax_err_pending = 0;");
                self.catch_labels.push(catch.clone());
                self.try_with_marks.push(self.withs.len());
                self.emit_block(body, indent)?;
                self.try_with_marks.pop();
                self.catch_labels.pop();
                // belt and braces: every raising statement inside already
                // jumped; this catches anything the analysis under-counted
                self.line(indent, &format!("if (ax_err_pending) {{ goto {catch}; }}"));
                self.line(indent, &format!("goto {end};"));
                self.line(indent, &format!("{catch}:;"));
                match err_name {
                    Some(name) => {
                        self.declare(name, &Type::Str);
                        self.line(indent, &format!("{} = ax_err_msg; ax_err_pending = 0;", self.var_ref(name)));
                    }
                    None => {
                        self.line(indent, "ax_err_msg = 0; ax_err_pending = 0;");
                    }
                }
                self.emit_block(handler, indent)?;
                self.line(indent, &format!("{end}:;"));
            }
            Stmt::With { expr, name, body, .. } => {
                // `with <resource> as <name>:` (unreleased, C6). The resource
                // is evaluated once into the fresh local `name`; the close
                // call is emitted on EVERY exit path (the normal fall-through
                // below, `return`, `raise`, `break`/`continue`, a pending
                // error propagation). The checker proved `Type.close(self:
                // Type)` exists; `hint(expr)` is the value's struct type.
                let rty = self.hint(expr)?;
                let Type::Struct(s) = &rty else {
                    return Err(format!("internal error: `with` resource is not a struct at codegen ({rty})"));
                };
                let mname = format!("{s}.close");
                let (val, _) = self.emit_expr(expr)?;
                // the resource is captured in a HIDDEN slot the release reads:
                // the body may re-assign the user's binding, and the release
                // must still close what was acquired on entry
                // (inside a generator the slot must survive a `yield` in the
                // body, so it is a frame field rather than a C local)
                let slot = if self.in_gen_frame {
                    self.persistent_temp(&rty)
                } else {
                    let s = self.fresh_tmp();
                    let sdecl = self.c_decl(&rty, &s);
                    self.decls.push(format!("{sdecl};"));
                    s
                };
                self.line(indent, &format!("{slot} = {val};"));
                self.declare(name, &rty);
                self.line(indent, &format!("{} = {slot};", self.var_ref(name)));
                // if the resource expression itself raised, the resource was
                // never acquired: propagate without running the body or a
                // release (the release call would read an uninitialised slot),
                // closing any OUTER `with` entered in the same unwind region
                if self.expr_may_raise(expr) {
                    let mark = self.target_with_mark();
                    if let Some(target) = self.catch_labels.last().cloned().or_else(|| self.exit_label.clone()) {
                        self.line(indent, "if (ax_err_pending) {");
                        self.emit_with_cleanups(indent + 1, mark, &crate::typecheck::stmt_pos(stmt))?;
                        self.line(indent + 1, &format!("goto {target};"));
                        self.line(indent, "}");
                    }
                }
                self.withs.push((mname.clone(), slot.clone()));
                let r = self.emit_block(body, indent);
                self.withs.pop();
                let mark = self.withs.len();
                r?;
                // normal completion: release this resource (the hidden slot)
                let vpos = crate::typecheck::stmt_pos(stmt);
                let c_name = self
                    .sigs
                    .get(&mname)
                    .map(|s| s.c_name.clone())
                    .ok_or_else(|| format!("internal error: `with` release method '{mname}' missing at codegen"))?;
                self.line(indent, &format!("{c_name}({slot});"));
                // a release that raises propagates like any other call; outer
                // `with`s in the same unwind region release first
                if self.fn_raises.contains(&mname) {
                    if let Some(target) = self.catch_labels.last().cloned().or_else(|| self.exit_label.clone()) {
                        self.line(indent, "if (ax_err_pending) {");
                        self.emit_with_cleanups(indent + 1, mark, &vpos)?;
                        self.line(indent + 1, &format!("goto {target};"));
                        self.line(indent, "}");
                    }
                }
            }
            Stmt::Pass => {}
            Stmt::ExprStmt { expr } => {
                let (e, _) = self.emit_expr(expr)?;
                self.line(indent, &format!("{e};"));
            }
            Stmt::Match { scrutinee, arms, .. } => {
                // `match <expr>:` with `case Variant(a, b):` arms
                // (unreleased, language-gaps B1). The scrutinee is an enum
                // handle; its `ax_tag` selects the arm, and the arm's
                // bindings copy the variant's payload fields.
                let (stext, st) = self.emit_expr(scrutinee)?;
                let Type::Struct(ename) = st else {
                    return Err(format!("internal error: `match` scrutinee is not an enum at codegen ({st})"));
                };
                let variants = self
                    .enums
                    .get(&ename)
                    .cloned()
                    .ok_or_else(|| format!("internal error: `match` scrutinee '{ename}' is not an enum"))?;
                let cname = self.c_ident(&ename);
                let tmp = self.fresh_tmp();
                self.decls.push(format!("struct ax_enum_{cname}* {tmp};"));
                self.line(indent, &format!("{tmp} = {stext};"));
                // an arm body that always leaves marks the if/else chain as
                // leaving too; a `match` whose arms all leave satisfies the
                // checker's all-paths-return without needing a trailing block
                // the chain is `if (...) { ... } else if (...) { ... }` with
                // one closing `}` after the last arm
                for (ai, arm) in arms.iter().enumerate() {
                    let vname = arm.variant.rsplit('.').next().unwrap_or(&arm.variant);
                    let vi = variants
                        .iter()
                        .position(|(n, _)| n == vname)
                        .ok_or_else(|| format!("internal error: enum '{ename}' has no variant '{vname}'"))?;
                    let open = if ai == 0 { "if" } else { "} else if" };
                    self.line(indent, &format!("{open} ({tmp}->ax_tag == {vi}LL) {{"));
                    // bind the payload fields (by value: a copy, like every
                    // other binding in the language)
                    let fields = &variants[vi].1;
                    for (i, b) in arm.bindings.iter().enumerate() {
                        let ft = fields[i].clone();
                        self.declare(b, &ft);
                        self.line(indent + 1, &format!("{} = {tmp}->ax_u.v{vi}.f{i};", self.var_ref(b)));
                    }
                    self.emit_block(&arm.body, indent + 1)?;
                }
                self.line(indent, "}");
            }
        }
        Ok(())
    }

    /// `for var in range(...)` / `for var in array:` — start/end/step and the
    /// array source are evaluated once at loop entry (Python semantics); the
    /// loop variable is a function-scoped binding (same flat slot discipline
    /// as the LLVM backend), and array elements are copied into it per
    /// iteration.
    fn emit_for(&mut self, var: &str, iter: &ForIter, body: &Block, indent: usize) -> Result<(), String> {
        // inside a GENERATOR every loop counter must live in the heap frame so
        // a `yield` in the body can suspend and resume the loop (unreleased,
        // language-gaps C3). The ordinary path below is left byte-identical.
        if self.in_gen_frame {
            return self.emit_for_gen(var, iter, body, indent);
        }
        match iter {
            ForIter::Range(args) => {
                // range(n) -> 0..n, range(a, b) -> a..b, range(a, b, step)
                let (s_text, e_text, st_text) = match args.len() {
                    1 => {
                        let (e, _) = self.emit_expr(&args[0])?;
                        ("0LL".to_string(), e, "1LL".to_string())
                    }
                    2 => {
                        let (s, _) = self.emit_expr(&args[0])?;
                        let (e, _) = self.emit_expr(&args[1])?;
                        (s, e, "1LL".to_string())
                    }
                    _ => {
                        let (s, _) = self.emit_expr(&args[0])?;
                        let (e, _) = self.emit_expr(&args[1])?;
                        let (st, _) = self.emit_expr(&args[2])?;
                        (s, e, st)
                    }
                };
                self.declare(var, &Type::Int);
                let tv = self.fresh_tmp();
                let te = self.fresh_tmp();
                let ts = self.fresh_tmp();
                let vi = self.c_ident(var);
                self.line(indent, "{");
                self.line(indent + 1, &format!("long long {tv} = {s_text};"));
                self.line(indent + 1, &format!("long long {te} = {e_text};"));
                self.line(indent + 1, &format!("long long {ts} = {st_text};"));
                self.line(
                    indent + 1,
                    &format!("for ({vi} = {tv}; ({ts} > 0) ? ({vi} < {te}) : ({vi} > {te}); {vi} = {vi} + {ts}) {{"),
                );
                self.emit_block(body, indent + 2)?;
                self.line(indent + 1, "}");
                self.line(indent, "}");
            }
            ForIter::Array(e) | ForIter::Dict(e) => {
                let ty = self.hint(e)?;
                // `for x in g` (unreleased, language-gaps C3): pull one value
                // per step from the generator handle; the source is evaluated
                // once at loop entry, like every other `for` source.
                if let Type::Generator(elem) = &ty {
                    return self.emit_for_generator(var, &(**elem).clone(), e, body, indent);
                }
                if let Type::Set(elem) = &ty {
                    // `for x in s` walks the ELEMENT array in insertion order
                    // (unreleased, E7)
                    let tmp = self.fresh_tmp();
                    let decl = self.c_decl(&ty, &tmp);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{decl} = {val};"));
                    self.declare(var, &(**elem).clone());
                    let idx = self.fresh_tmp();
                    let vi = self.c_ident(var);
                    self.line(indent, "{");
                    self.line(indent + 1, &format!("for (long long {idx} = 0; {idx} < {tmp}->len; {idx}++) {{"));
                    self.line(indent + 2, &format!("{vi} = {tmp}->items[{idx}];"));
                    self.emit_block(body, indent + 2)?;
                    self.line(indent + 1, "}");
                    self.line(indent, "}");
                    return Ok(());
                }
                if let Type::Dict(_) = &ty {
                    // `for k in d` walks the KEY array in insertion order.
                    // The handle is captured before the loop, so a value write
                    // inside is fine; inserting during iteration re-reads
                    // ->len each step by design.
                    let tmp = self.fresh_tmp();
                    let decl = self.c_decl(&ty, &tmp);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{decl} = {val};"));
                    self.declare(var, &Type::Str);
                    let idx = self.fresh_tmp();
                    let vi = self.c_ident(var);
                    self.line(indent, "{");
                    self.line(indent + 1, &format!("for (long long {idx} = 0; {idx} < {tmp}->len; {idx}++) {{"));
                    self.line(indent + 2, &format!("{vi} = {tmp}->keys[{idx}];"));
                    self.emit_block(body, indent + 2)?;
                    self.line(indent + 1, "}");
                    self.line(indent, "}");
                    return Ok(());
                }
                if ty == Type::Str {
                    // `for c in s` walks the string's BYTES, handing the body
                    // a one-byte string each (v0.51.2). The source is captured
                    // BEFORE the loop and its length read once, so a body that
                    // appends cannot change how far the loop runs -- growing
                    // the string from inside the loop is otherwise how a
                    // `for c in s` never terminates.
                    self.used_str_seq = true;
                    let tmp = self.fresh_tmp();
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("char* {tmp} = {val};"));
                    self.declare(var, &Type::Str);
                    let len = self.fresh_tmp();
                    let idx = self.fresh_tmp();
                    let vi = self.c_ident(var);
                    self.line(indent, "{");
                    self.line(indent + 1, &format!("long long {len} = (long long)__builtin_strlen({tmp});"));
                    self.line(indent + 1, &format!("for (long long {idx} = 0; {idx} < {len}; {idx}++) {{"));
                    self.line(indent + 2, &format!("{vi} = ax_str_at({tmp}, {idx});"));
                    self.emit_block(body, indent + 2)?;
                    self.line(indent + 1, "}");
                    self.line(indent, "}");
                    return Ok(());
                }
                let (elem, len) = match &ty {
                    Type::Array { elem, len } => ((**elem).clone(), *len),
                    other => return Err(format!("internal error: iterating {other} at codegen")),
                };
                let base = if e.is_lvalue() {
                    let (text, _) = self.emit_lvalue_text(e)?;
                    text
                } else {
                    // non-lvalue source: materialize once (evaluated exactly
                    // once, like the LLVM backend's entry-hoisted temp)
                    let tmp = self.fresh_tmp();
                    let decl = self.c_decl(&ty, &tmp);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{decl} = {val};"));
                    tmp
                };
                self.declare(var, &elem);
                let idx = self.fresh_tmp();
                let vi = self.c_ident(var);
                self.line(indent, "{");
                self.line(
                    indent + 1,
                    &format!("for (long long {idx} = 0; {idx} < {len}LL; {idx}++) {{"),
                );
                self.line(indent + 2, &format!("{vi} = {base}.data[{idx}];"));
                self.emit_block(body, indent + 2)?;
                self.line(indent + 1, "}");
                self.line(indent, "}");
            }
        }
        Ok(())
    }

    /// `for x in <generator>:` (unreleased, language-gaps C3). Works in an
    /// ordinary function and inside a generator alike: the handle and the
    /// current element are persistent temporaries (frame fields when emitting
    /// a step function), and the loop is a plain `while (ax_gen_step(...))`.
    /// The source expression is evaluated ONCE, before the first step.
    /// A step that raises returns 0 and leaves `ax_err_pending` set; the
    /// statement-level propagation check (the checker marked this For node in
    /// `gen_sites`) jumps to the handler / unwind exit after the loop ends.
    fn emit_for_generator(
        &mut self,
        var: &str,
        elem: &Type,
        e: &Expr,
        body: &Block,
        indent: usize,
    ) -> Result<(), String> {
        self.used_gen = true;
        let h = self.persistent_temp(&Type::Generator(Box::new(elem.clone())));
        let v = self.persistent_temp(elem);
        let (val, _) = self.emit_expr(e)?;
        self.line(indent, "{");
        self.line(indent + 1, &format!("{h} = {val};"));
        self.declare(var, elem);
        let vi = self.var_ref(var);
        self.line(indent + 1, &format!("while (ax_gen_step({h}, &{v})) {{"));
        self.line(indent + 2, &format!("{vi} = {v};"));
        self.emit_block(body, indent + 2)?;
        self.line(indent + 1, "}");
        self.line(indent, "}");
        Ok(())
    }

    /// The `for` loop inside a GENERATOR function (unreleased, language-gaps
    /// C3): identical semantics to [`Self::emit_for`], but the loop counters are
    /// frame fields (`ax_g->ax_gtN`) because a `yield` in the body returns from
    /// the C step function and the next step `goto`s back into the loop — a C
    /// block local would be gone. Non-lvalue sources are materialized into a
    /// frame field as well (evaluated exactly once).
    fn emit_for_gen(&mut self, var: &str, iter: &ForIter, body: &Block, indent: usize) -> Result<(), String> {
        match iter {
            ForIter::Range(args) => {
                let (s_text, e_text, st_text) = match args.len() {
                    1 => {
                        let (e, _) = self.emit_expr(&args[0])?;
                        ("0LL".to_string(), e, "1LL".to_string())
                    }
                    2 => {
                        let (s, _) = self.emit_expr(&args[0])?;
                        let (e, _) = self.emit_expr(&args[1])?;
                        (s, e, "1LL".to_string())
                    }
                    _ => {
                        let (s, _) = self.emit_expr(&args[0])?;
                        let (e, _) = self.emit_expr(&args[1])?;
                        let (st, _) = self.emit_expr(&args[2])?;
                        (s, e, st)
                    }
                };
                self.declare(var, &Type::Int);
                let tv = self.persistent_temp(&Type::Int);
                let te = self.persistent_temp(&Type::Int);
                let ts = self.persistent_temp(&Type::Int);
                let vi = self.var_ref(var);
                self.line(indent, "{");
                self.line(indent + 1, &format!("{tv} = {s_text};"));
                self.line(indent + 1, &format!("{te} = {e_text};"));
                self.line(indent + 1, &format!("{ts} = {st_text};"));
                self.line(
                    indent + 1,
                    &format!("for ({vi} = {tv}; ({ts} > 0) ? ({vi} < {te}) : ({vi} > {te}); {vi} = {vi} + {ts}) {{"),
                );
                self.emit_block(body, indent + 2)?;
                self.line(indent + 1, "}");
                self.line(indent, "}");
            }
            ForIter::Array(e) | ForIter::Dict(e) => {
                let ty = self.hint(e)?;
                if let Type::Generator(elem) = &ty {
                    return self.emit_for_generator(var, &(**elem).clone(), e, body, indent);
                }
                if let Type::Set(elem) = &ty {
                    let tmp = self.persistent_temp(&ty);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{tmp} = {val};"));
                    self.declare(var, &(**elem).clone());
                    let idx = self.persistent_temp(&Type::Int);
                    let vi = self.var_ref(var);
                    self.line(indent, "{");
                    self.line(indent + 1, &format!("for ({idx} = 0; {idx} < {tmp}->len; {idx}++) {{"));
                    self.line(indent + 2, &format!("{vi} = {tmp}->items[{idx}];"));
                    self.emit_block(body, indent + 2)?;
                    self.line(indent + 1, "}");
                    self.line(indent, "}");
                    return Ok(());
                }
                if let Type::Dict(_) = &ty {
                    let tmp = self.persistent_temp(&ty);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{tmp} = {val};"));
                    self.declare(var, &Type::Str);
                    let idx = self.persistent_temp(&Type::Int);
                    let vi = self.var_ref(var);
                    self.line(indent, "{");
                    self.line(indent + 1, &format!("for ({idx} = 0; {idx} < {tmp}->len; {idx}++) {{"));
                    self.line(indent + 2, &format!("{vi} = {tmp}->keys[{idx}];"));
                    self.emit_block(body, indent + 2)?;
                    self.line(indent + 1, "}");
                    self.line(indent, "}");
                    return Ok(());
                }
                if ty == Type::Str {
                    self.used_str_seq = true;
                    let tmp = self.persistent_temp(&Type::Str);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{tmp} = {val};"));
                    self.declare(var, &Type::Str);
                    let len = self.persistent_temp(&Type::Int);
                    let idx = self.persistent_temp(&Type::Int);
                    let vi = self.var_ref(var);
                    self.line(indent, "{");
                    self.line(indent + 1, &format!("{len} = (long long)__builtin_strlen({tmp});"));
                    self.line(indent + 1, &format!("for ({idx} = 0; {idx} < {len}; {idx}++) {{"));
                    self.line(indent + 2, &format!("{vi} = ax_str_at({tmp}, {idx});"));
                    self.emit_block(body, indent + 2)?;
                    self.line(indent + 1, "}");
                    self.line(indent, "}");
                    return Ok(());
                }
                let (elem, len) = match &ty {
                    Type::Array { elem, len } => ((**elem).clone(), *len),
                    other => return Err(format!("internal error: iterating {other} at codegen")),
                };
                let base = if e.is_lvalue() {
                    let (text, _) = self.emit_lvalue_text(e)?;
                    text
                } else {
                    let tmp = self.persistent_temp(&ty);
                    let (val, _) = self.emit_expr(e)?;
                    self.line(indent, &format!("{tmp} = {val};"));
                    tmp
                };
                self.declare(var, &elem);
                let idx = self.persistent_temp(&Type::Int);
                let vi = self.var_ref(var);
                self.line(indent, "{");
                self.line(indent + 1, &format!("for ({idx} = 0; {idx} < {len}LL; {idx}++) {{"));
                self.line(indent + 2, &format!("{vi} = {base}.data[{idx}];"));
                self.emit_block(body, indent + 2)?;
                self.line(indent + 1, "}");
                self.line(indent, "}");
            }
        }
        Ok(())
    }

    // ---- expression emission (writes C text into self.out, returns the type) ----

    /// capturing form of [`Self::emit_lvalue`]: returns the rendered text
    /// together with the type (mirrors [`Self::emit_expr`])
    fn emit_lvalue_text(&mut self, target: &Expr) -> Result<(String, Type), String> {
        let start = self.out.len();
        let t = self.emit_lvalue(target)?;
        let text = self.out.split_off(start);
        Ok((text, t))
    }

    /// Emit the OBJECT of a field access. A narrowed nullable base reads its
    /// `.value` payload (the view the checker took); everything else goes
    /// through the ordinary lvalue/rvalue pick. `emit_lvalue` on its own
    /// spells the whole carrier, which is right for an assignment TARGET and
    /// wrong for a field read (`q.x` on a narrowed `P | None`).
    fn emit_field_base(&mut self, obj: &Expr) -> Result<Type, String> {
        if let Expr::Var { name, .. } = obj {
            if matches!(self.locals.get(name), Some(Type::Opt(_))) {
                if let Some(nt) = self.narrowed.get(name).cloned() {
                    if nt != Type::None {
                        self.out.push_str(&format!("{}.value", self.var_ref(name)));
                        return Ok(nt);
                    }
                }
            }
        }
        if obj.is_lvalue() {
            self.emit_lvalue(obj)
        } else {
            self.emit_expr_inner(obj)
        }
    }

    fn emit_lvalue(&mut self, target: &Expr) -> Result<Type, String> {        match target {
            Expr::Var { name, .. } => {
                let t = self
                    .locals
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("internal error: unknown variable '{name}' at codegen"))?;
                let n = self.var_ref(name);
                // a reference variable's OBJECT is the lvalue (unreleased,
                // A1): `p.x = 1` and `p = 1` both write the object `p` names,
                // so the path starts at `(*p)`. The pointer itself is never
                // written through this route; `p = ref q` is handled in the
                // Let arm.
                if let Type::Ref(inner) = t {
                    self.out.push_str(&format!("(*{n})"));
                    return Ok((*inner).clone());
                }
                self.out.push_str(&n);
                Ok(t)
            }
            Expr::Index { arr, idx, .. } => {
                let base_start = self.out.len();
                // a READ rooted at a temporary (`(1, 2)[0]`, `f()[0]`) is not
                // an lvalue; only the outermost assignment target must be one
                let base_ty = if arr.is_lvalue() {
                    self.emit_lvalue(arr)?
                } else {
                    self.emit_expr_inner(arr)?
                };
                if matches!(base_ty, Type::Dict(_)) {
                    return Err("internal error: a dict index is not an lvalue (assign through `d[k] = v`)".into());
                }
                let elem = match &base_ty {
                    Type::Array { elem, .. } => (**elem).clone(),
                    // `t[N]` on a tuple: read-only, but a read of an lvalue
                    // path (`t[0][1]`, `p.field[1]`) still routes through here
                    Type::Tuple(elems) => {
                        let n = Self::static_tuple_index(idx, elems.len()).ok_or_else(|| {
                            "internal error: tuple index is not a checked literal at codegen".to_string()
                        })?;
                        let et = elems[n].clone();
                        let btext = self.out.split_off(base_start);
                        self.out.push_str(&format!("({btext})._{n}"));
                        return Ok(et);
                    }
                    other => return Err(format!("internal error: cannot index {other} at codegen")),
                };
                self.out.push_str(".data[");
                self.emit_expr_inner(idx)?;
                self.out.push(']');
                Ok(elem)
            }
            Expr::Field { obj, name, .. } => {
                let base_ty = self.emit_field_base(obj)?;
                let sname = match &base_ty {
                    Type::Struct(s) => s.clone(),
                    other => return Err(format!("internal error: cannot access field of {other} at codegen")),
                };
                let fty = self
                    .struct_fields
                    .get(&sname)
                    .and_then(|f| f.iter().find(|(n, _)| n == name))
                    .map(|(_, t)| t.clone())
                    .ok_or_else(|| format!("internal error: unknown field '{name}' of '{sname}' at codegen"))?;
                let n = self.c_ident(name);
                self.out.push('.');
                self.out.push_str(&n);
                Ok(fty)
            }
            other => Err(format!(
                "internal error: invalid lvalue '{}' at codegen",
                other.pos().line
            )),
        }
    }

    fn emit_expr(&mut self, expr: &Expr) -> Result<(String, Type), String> {
        let start = self.out.len();
        let t = self.emit_expr_inner(expr)?;
        let text = self.out.split_off(start);
        Ok((text, t))
    }

    fn emit_expr_inner(&mut self, expr: &Expr) -> Result<Type, String> {
        match expr {
            Expr::SizeOf { ty, .. } => {
                // c_type registers the array typedef / opt / dict structs it
                // names, so the sizeof operand is always a complete C type.
                let ct = self.c_type(ty);
                self.out.push_str(&format!("((long long)sizeof({ct}))"));
                return Ok(Type::Int);
            }
            Expr::Cast { expr: inner, to, .. } => {
                let from = self.hint(inner)?;
                if from == *to {
                    return self.emit_expr_inner(inner);
                }
                match (&from, to) {
                    (Type::Int, Type::Float) => {
                        self.out.push_str("(double)(");
                        self.emit_expr_inner(inner)?;
                        self.out.push(')');
                    }
                    (Type::Float, Type::Int) => {
                        self.out.push_str("(long long)(");
                        self.emit_expr_inner(inner)?;
                        self.out.push(')');
                    }
                    (Type::Int, Type::Bool) => {
                        self.out.push_str("((");
                        self.emit_expr_inner(inner)?;
                        self.out.push_str(") != 0)");
                    }
                    (Type::Bool, Type::Int) => {
                        self.out.push_str("(long long)(");
                        self.emit_expr_inner(inner)?;
                        self.out.push(')');
                    }
                    (Type::Float, Type::Bool) => {
                        // ordered not-equal semantics (JS `Boolean(x)`):
                        // true iff nonzero AND not NaN. Known experimental-C
                        // deviation: the operand text is emitted twice, so
                        // effectful operands evaluate twice here (the LLVM
                        // backend evaluates once).
                        self.out.push_str("((");
                        self.emit_expr_inner(inner)?;
                        self.out.push_str(") != 0 && (");
                        self.emit_expr_inner(inner)?;
                        self.out.push_str(") == (");
                        self.emit_expr_inner(inner)?;
                        self.out.push_str("))");
                    }
                    // v0.40.0: re-interpret an address as a callable function
                    // pointer (`addr as fn(int, int) -> int`) and back. The
                    // cast spells the exact signature, so the C is valid and
                    // the call is checked.
                    (Type::Int, Type::FnPtr { ret, params }) => {
                        let ps: Vec<String> = params.iter().map(|p| self.c_type(p)).collect();
                        let args = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
                        let rt = self.c_type(ret);
                        self.out.push_str(&format!("(({rt} (*)({args}))("));
                        self.emit_expr_inner(inner)?;
                        self.out.push_str("))");
                    }
                    (Type::FnPtr { .. }, Type::Int) => {
                        self.out.push_str("((long long)(");
                        self.emit_expr_inner(inner)?;
                        self.out.push_str("))");
                    }
                    _ => return Err(format!("internal error: invalid cast from {from} to {to}")),
                }
                Ok(to.clone())
            }
            Expr::Int(v, _) => {
                self.out.push_str(&format!("{v}LL"));
                Ok(Type::Int)
            }
            Expr::Float(v, _) => {
                self.out.push_str(&Self::float_lit(*v));
                Ok(Type::Float)
            }
            Expr::Bool(v, _) => {
                self.out.push_str(if *v { "1" } else { "0" });
                Ok(Type::Bool)
            }
            Expr::NoneLit(_) => {
                self.out.push_str("0LL");
                Ok(Type::None)
            }
            Expr::Str(s, _) => {
                let lit = Self::c_string_lit(s);
                self.out.push_str(&lit);
                Ok(Type::Str)
            }
            Expr::Var { name, .. } => match self.locals.get(name).cloned() {
                // a reference variable READS the object it names (unreleased,
                // A1): every value position sees `(*p)` typed `T`, so no
                // other arm needs to know a reference exists
                Some(Type::Ref(inner)) => {
                    let n = self.var_ref(name);
                    self.out.push_str(&format!("(*{n})"));
                    Ok((*inner).clone())
                }
                Some(t) => {
                    // narrowed by `is None` (v0.40.0): the read yields the
                    // inner value (or the absence), never the tagged struct.
                    // The map stores the type the branch SEES (None or T).
                    match self.narrowed.get(name).cloned() {
                        Some(nt) if matches!(t, Type::Opt(_)) => {
                            if nt == Type::None {
                                self.out.push_str("0LL");
                                Ok(Type::None)
                            } else {
                                let n = self.var_ref(name);
                                self.out.push_str(&format!("{n}.value"));
                                Ok(nt)
                            }
                        }
                        _ => {
                            let n = self.var_ref(name);
                            self.out.push_str(&n);
                            Ok(t)
                        }
                    }
                }
                None => match self.sigs.get(name) {
                    Some(sig) => {
                        self.out.push_str(&sig.c_name);
                        Ok(Type::FnPtr {
                            ret: Box::new(sig.ret.clone()),
                            params: sig.params.clone(),
                        })
                    }
                    None => Err(format!("internal error: unknown variable '{name}' at codegen")),
                },
            },
            Expr::Index { arr, idx, .. } => {
                // the base text is CAPTURED, not left inline: a dict read
                // becomes `ax_dict_get_T(<base>, <key>)` (v0.40.0), so the
                // base must be a splice-able piece of C, not a prefix
                let base_start = self.out.len();
                let base_ty = if arr.is_lvalue() {
                    self.emit_lvalue(arr)?
                } else {
                    self.emit_expr_inner(arr)?
                };
                match &base_ty {
                    Type::Dict(val) => {
                        // a missing key raises through the error slot; the
                        // statement-level check after this expression hops to
                        // the handler
                        let tok = Self::type_token(val);
                        let dtext = self.out.split_off(base_start);
                        let kstart = self.out.len();
                        self.emit_expr_inner(idx)?;
                        let ktext = self.out.split_off(kstart);
                        self.out.push_str(&format!("ax_dict_get_{tok}({dtext}, {ktext})"));
                        Ok((**val).clone())
                    }
                    Type::Set(_) => Err("internal error: a set index (the checker rejects indexing a set)".into()),
                    Type::Array { elem, .. } => {
                        let elem = (**elem).clone();
                        self.out.push_str(".data[");
                        self.emit_expr_inner(idx)?;
                        self.out.push(']');
                        Ok(elem)
                    }
                    // `t[N]` on a tuple (unreleased): the checker admits only
                    // a LITERAL index inside the bounds, so the member name is
                    // decided here and the index text is never emitted
                    Type::Tuple(elems) => {
                        let n = Self::static_tuple_index(idx, elems.len()).ok_or_else(|| {
                            "internal error: tuple index is not a checked literal at codegen".to_string()
                        })?;
                        let et = elems[n].clone();
                        let btext = self.out.split_off(base_start);
                        self.out.push_str(&format!("({btext})._{n}"));
                        Ok(et)
                    }
                    // `s[i]` -> a ONE-BYTE string (v0.51.2). The base and the
                    // index are both spliced in, so `f()[i()]` evaluates each
                    // exactly once.
                    Type::Str => {
                        let kstart = self.out.len();
                        self.emit_expr_inner(idx)?;
                        let ktext = self.out.split_off(kstart);
                        let btext = self.out.split_off(base_start);
                        self.used_str_seq = true;
                        self.out.push_str(&format!("ax_str_at({btext}, {ktext})"));
                        Ok(Type::Str)
                    }
                    other => return Err(format!("internal error: cannot index {other} at codegen")),
                }
            }
            // `s[a:b]` (v0.51.2). An open end is passed as the AX_NO*
            // sentinel rather than as 0 / len, because "no bound" and "a bound
            // of 0" are different answers (`s[:0]` is "", `s[:]` is the whole
            // string) and no length can be computed in expression position.
            Expr::Slice { base, from, to, .. } => {
                let bstart = self.out.len();
                let bty = if base.is_lvalue() {
                    self.emit_lvalue(base)?
                } else {
                    self.emit_expr_inner(base)?
                };
                let btext = self.out.split_off(bstart);
                let bound_text = |b: &Option<Box<Expr>>, open: &str, g: &mut Self| -> Result<String, String> {
                    match b {
                        None => Ok(open.to_string()),
                        Some(e) => {
                            let s = g.out.len();
                            g.emit_expr_inner(e)?;
                            Ok(g.out.split_off(s))
                        }
                    }
                };
                let lo = bound_text(from, "AX_NOLO", self)?;
                let hi = bound_text(to, "AX_NOHI", self)?;
                self.used_str_seq = true;
                self.out.push_str(&format!("ax_str_slice({btext}, {lo}, {hi})"));
                let _ = bty;
                Ok(Type::Str)
            }
            Expr::Field { obj, name, .. } => {
                let base_ty = self.emit_field_base(obj)?;
                let sname = match &base_ty {
                    Type::Struct(s) => s.clone(),
                    other => return Err(format!("internal error: cannot access field of {other} at codegen")),
                };
                let fty = self
                    .struct_fields
                    .get(&sname)
                    .and_then(|f| f.iter().find(|(n, _)| n == name))
                    .map(|(_, t)| t.clone())
                    .ok_or_else(|| format!("internal error: unknown field '{name}' of '{sname}' at codegen"))?;
                let n = self.c_ident(name);
                self.out.push('.');
                self.out.push_str(&n);
                Ok(fty)
            }
            // `a if c else b` (v0.51.0). The C conditional operator already
            // has Aoxn's value semantics for free: both branches are values of
            // one type and the result is that type, including the aggregate
            // types the backend spells as single-field structs. The outer
            // parentheses are mandatory — `x + (a if c else b)` must not
            // splice a `?:` into the middle of a larger expression.
            Expr::IfExp { then_expr, cond, else_expr, .. } => {
                self.out.push_str("((");
                self.emit_expr_inner(cond)?;
                self.out.push_str(") ? ");
                self.emit_expr_inner(then_expr)?;
                self.out.push_str(" : ");
                self.emit_expr_inner(else_expr)?;
                self.out.push(')');
                self.hint(then_expr)
            }
            Expr::TupleLit { elems, .. } => {
                // `(a, b)` (unreleased): a compound literal of the tuple's
                // own typedef, members filled by name
                let mut tys = Vec::with_capacity(elems.len());
                for e in elems {
                    tys.push(self.hint(e)?);
                }
                let tty = Type::Tuple(tys);
                let ct = self.c_type(&tty);
                self.out.push_str(&format!("(({ct}){{"));
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.out.push_str(&format!("._{i} = "));
                    self.emit_expr_inner(e)?;
                }
                self.out.push_str(" })");
                Ok(tty)
            }
            Expr::ArrayLit { elems, .. } => {
                let elem_ty = Self::array_elem_type(self, elems)?;
                let arr_ty = Type::Array { elem: Box::new(elem_ty.clone()), len: elems.len() };
                let ct = self.c_type(&arr_ty);
                self.out.push_str(&format!("({ct}){{.data = {{"));
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    let t = self.emit_coerced(e, &elem_ty)?;
                    if t != elem_ty {
                        return Err("internal error: mixed element types in array literal".into());
                    }
                }
                // close the .data array initializer and the compound literal
                // (plain push_str: braces are literal here, no format escapes)
                self.out.push_str("}}");
                Ok(arr_ty)
            }
            Expr::ArrayRep { elem, count, pos: _, lit_id } => {
                let elem_ty = self.hint(elem)?;
                let arr_ty = Type::Array { elem: Box::new(elem_ty.clone()), len: *count };
                let ct = self.c_type(&arr_ty);
                // One helper per replication SITE, numbered in first-use order.
                //
                // The site used to be identified by the `Expr`'s HEAP ADDRESS,
                // and the address was pasted straight into the helper's C name.
                // That made the generated C differ between two runs of the same
                // compiler on the same input (six runs of `aoxn c` over an
                // unchanged tree produced six distinct files), and it also put
                // the helper definitions in address order, so the
                // non-determinism reached the output even for a single site.
                // That breaks the self-host fixed point by construction: stage-1
                // and stage-2 would spell different helper names for one
                // program. The self-hosted emitter has always numbered its
                // helpers from a plain counter here (`g.repn`), so the two
                // emitters never agreed on this naming in the first place.
                //
                // `lit_id` is the id the parser hands the literal, counted out
                // in source order, so it identifies a site the same way
                // `selfhost/codegen.ax` identifies one by its arena node id.
                let existing = self.rep_sites.get(lit_id).copied();
                let num = match existing {
                    Some(n) => n,
                    None => {
                        let n = self.rep_count;
                        self.rep_count = n + 1;
                        self.rep_sites.insert(*lit_id, n);
                        let ed = self.c_decl(&elem_ty, "ax_v");
                        let helper = format!(
                            "static {ct} ax_rep_{n}({ed}) {{\n    \
                             {ct} ax_r;\n    \
                             for (long long ax_i = 0; ax_i < {count}LL; ax_i++) {{\n        \
                             ax_r.data[ax_i] = ax_v;\n    \
                             }}\n    \
                             return ax_r;\n}}"
                        );
                        self.rep_helpers.insert(n, helper);
                        n
                    }
                };
                self.out.push_str(&format!("ax_rep_{num}("));
                self.emit_expr_inner(elem)?;
                self.out.push(')');
                Ok(arr_ty)
            }
            Expr::DictLit { .. } => Err("internal error: dict literal outside a statement".into()),
            Expr::SetLit { .. } => Err("internal error: set literal outside a statement".into()),
            Expr::Comp { dict, key, expr, var, iter, cond, .. } => {
                self.build_comp(*dict, key.as_deref(), expr, var, iter, cond.as_deref())
            }
            Expr::Lambda { .. } => self.emit_lambda(expr),
            Expr::StructLit { name, fields, .. } => {
                let iter = fields.iter().map(|(n, e)| (n, e));
                self.emit_struct_construction(name, iter)
            }
            Expr::Call { name, args, pos, .. } => self.emit_call(name, args, pos, expr),
            Expr::MethodCall { recv, name, args, .. } => self.emit_method_call(recv, name, args, expr),
            Expr::Unary { op, expr: inner, .. } => {
                // an overloaded unary operator (unreleased, C5) was routed to
                // `<Type>.op_<name>` by the checker; emit the call
                let node = expr as *const Expr as usize;
                if let Some(mname) = self.call_map.get(&node).cloned() {
                    return self.emit_user_call(&mname, &[&**inner], &expr.pos());
                }
                match op {
                    UnOp::Not => {
                        self.out.push_str("!(");
                        self.emit_expr_inner(inner)?;
                        self.out.push(')');
                        Ok(Type::Bool)
                    }
                    UnOp::Neg => {
                        // `-inf` is the unary minus applied to the positive
                        // literal's text (`(-__builtin_inf())`), not a second
                        // literal spelling — `float_lit` already emits negative
                        // infinities as such text when the value carries the sign.
                        self.out.push_str("-(");
                        let t = self.emit_expr_inner(inner)?;
                        self.out.push(')');
                        Ok(t)
                    }
                    UnOp::BitNot => {
                        self.out.push_str("~(");
                        let t = self.emit_expr_inner(inner)?;
                        self.out.push(')');
                        Ok(t)
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                // an overloaded operator (unreleased, C5) was routed to
                // `<Type>.op_<name>` by the checker; emit the call
                let node = expr as *const Expr as usize;
                if let Some(mname) = self.call_map.get(&node).cloned() {
                    return self.emit_user_call(&mname, &[&**lhs, &**rhs], &expr.pos());
                }
                self.emit_binary(*op, lhs, rhs)
            }
            // `ref e` is not a value expression (unreleased, A1). The checker
            // admits it only as a `ref` argument (emitted by `emit_call`) and
            // as the right side of a reference binding (`Stmt::Let`), and
            // both read the target through `emit_ref_text`.
            Expr::RefOf { pos, .. } => Err(format!(
                "internal error: `ref` expression in value position at line {}",
                pos.line
            )),
        }
    }

    /// The ADDRESS of the object `target` names, as C text (unreleased,
    /// language-gaps A1) — the operand of a `ref` argument and of a reference
    /// binding. A reference variable forwards its own pointer (`ref p` is
    /// the object `p` names, not the slot holding `p`); every other target is
    /// an lvalue path, whose text is the C lvalue, and `&` of that is its
    /// address (`&(*p).data[i]` through a reference, `&s.field` from a plain
    /// variable). The checker has already proved the path is addressable.
    fn emit_ref_text(&mut self, target: &Expr) -> Result<(String, Type), String> {
        if let Expr::Var { name, .. } = target {
            if let Some(Type::Ref(inner)) = self.locals.get(name).cloned() {
                return Ok((self.var_ref(name), Type::Ref(inner)));
            }
        }
        let (text, t) = self.emit_lvalue_text(target)?;
        Ok((format!("&{text}"), Type::Ref(Box::new(t))))
    }

    /// borrow the field expressions (never clone: expression text is emitted
    /// in place, and cloned nodes would alias any address-keyed caches)
    fn emit_struct_construction<'f, I>(&mut self, name: &str, fields: I) -> Result<Type, String>
    where
        I: Iterator<Item = (&'f String, &'f Expr)>,
    {
        if !self.struct_fields.contains_key(name) {
            return Err(format!("internal error: unknown struct '{name}' at codegen"));
        }
        let ct = self.c_type(&Type::Struct(name.to_string()));
        self.out.push_str(&format!("({ct}){{"));
        for (i, (fname, fexpr)) in fields.enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            let n = self.c_ident(fname);
            self.out.push_str(&format!(".{n} = "));
            // a nullable field takes a plain T (or None) and tags it
            let want = self
                .struct_fields
                .get(name)
                .and_then(|fs| fs.iter().find(|(n2, _)| n2 == fname))
                .map(|(_, t)| t.clone());
            match want {
                Some(w) => {
                    self.emit_coerced(fexpr, &w)?;
                }
                None => {
                    self.emit_expr_inner(fexpr)?;
                }
            }
        }
        self.out.push('}');
        Ok(Type::Struct(name.to_string()))
    }

    /// `next(g)` (unreleased, language-gaps C3): one helper per element type
    /// (keyed by its type token, emitted in BTreeMap order):
    ///
    /// ```c
    /// static struct ax_opt_T ax_gen_next_T(ax_gen* g) {
    ///     struct ax_opt_T r; T v;
    ///     memset(&r, 0, sizeof(r)); memset(&v, 0, sizeof(v));
    ///     if (ax_gen_step(g, &v)) { r.has = 1; r.value = v; }
    ///     return r;
    /// }
    /// ```
    ///
    /// so `next(g)` is a plain C expression of type `T | None`.
    fn emit_gen_next(&mut self, elem: &Type, arg: &Expr) -> Result<Type, String> {
        self.used_gen = true;
        let opt = Type::Opt(Box::new(elem.clone()));
        let opt_c = self.c_type(&opt);
        let tok = Self::type_token(elem);
        let helper = format!("ax_gen_next_{tok}");
        if !self.gen_next_helpers.contains_key(&tok) {
            let decl_v = self.c_decl(elem, "ax_v");
            let text = format!(
                "static {opt_c} {helper}(ax_gen* ax_g) {{\n    {opt_c} ax_r;\n    {decl_v};\n    __builtin_memset(&ax_r, 0, sizeof(ax_r));\n    __builtin_memset(&ax_v, 0, sizeof(ax_v));\n    if (ax_gen_step(ax_g, &ax_v)) {{ ax_r.has = 1; ax_r.value = ax_v; }}\n    return ax_r;\n}}\n"
            );
            self.gen_next_helpers.insert(tok.clone(), text);
        }
        self.out.push_str(&format!("{helper}("));
        self.emit_expr_inner(arg)?;
        self.out.push(')');
        Ok(opt)
    }

    /// Runtime reflection (unreleased, language-gaps A4) builtins. Returns
    /// `Ok(None)` when `name` is not a reflection builtin, so the ordinary
    /// call machinery keeps handling every other call unchanged.
    fn emit_reflect_call(&mut self, name: &str, args: &[Arg]) -> Result<Option<Type>, String> {
        if !crate::reflection::is_builtin(name) {
            return Ok(None);
        }
        // `type_of(value)`: the operand is evaluated for its effects and the
        // answer is the static descriptor's address — a real runtime handle
        // the program can store, pass around, compare and query later.
        // `(void)(expr)` is valid C for every value type, aggregates and
        // function designators included.
        if name == "type_of" {
            let t = self.hint(&args[0].value)?;
            let id = self.reflect_register(&t)?;
            self.used_reflect = true;
            self.out.push_str("((void)(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str(&format!("), &ax_ti_{id})"));
            return Ok(Some(Type::TypeInfo));
        }
        // `reflect(value)`: box a copy of the value together with its
        // descriptor. A per-type helper takes the value BY VALUE, so a
        // struct/array literal or call result needs no address at the call.
        if name == "reflect" {
            let t = self.hint(&args[0].value)?;
            let id = self.reflect_register(&t)?;
            self.used_reflect = true;
            self.reflect_boxed.insert(id);
            self.out.push_str(&format!("ax_reflect_make_{id}("));
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(Some(Type::ReflectValue));
        }
        // value-level struct field access: the struct is read by a by-value
        // shim, so any struct expression works (temporary, narrowed nullable
        // read, call result); the field NAME is runtime data.
        if matches!(name, "has_field" | "get_field_int" | "get_field_float" | "get_field_bool" | "get_field_str") {
            let t = self.hint(&args[0].value)?;
            let Type::Struct(sname) = &t else {
                return Err(format!("internal error: {name} on {t} at codegen"));
            };
            if self.enums.contains_key(sname) {
                return Err(format!("internal error: {name} on enum {sname} at codegen"));
            }
            let id = self.reflect_register(&t)?;
            self.used_reflect = true;
            if name == "has_field" {
                // evaluates the value for its effects, then asks the metadata
                // table whether the struct has that field
                self.out.push_str("((void)(");
                self.emit_expr_inner(&args[0].value)?;
                self.out.push_str(&format!("), (ax_ti_field_index(&ax_ti_{id}, "));
                self.emit_expr_inner(&args[1].value)?;
                self.out.push_str(") >= 0))");
                return Ok(Some(Type::Bool));
            }
            self.reflect_getters.insert(id);
            let helper = match name {
                "get_field_int" => format!("ax_reflect_get_int_{id}"),
                "get_field_float" => format!("ax_reflect_get_float_{id}"),
                "get_field_bool" => format!("ax_reflect_get_bool_{id}"),
                _ => format!("ax_reflect_get_str_{id}"),
            };
            self.out.push_str(&helper);
            self.out.push('(');
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str(", ");
            self.emit_expr_inner(&args[1].value)?;
            self.out.push(')');
            let ret = match name {
                "get_field_int" => Type::Int,
                "get_field_float" => Type::Float,
                "get_field_bool" => Type::Bool,
                _ => Type::Str,
            };
            return Ok(Some(ret));
        }
        // set_field_*: the checker proved the first argument is a struct
        // lvalue, so `&(lvalue)` is a genuine address of the caller's slot.
        if matches!(name, "set_field_int" | "set_field_float" | "set_field_bool" | "set_field_str") {
            let t = self.hint(&args[0].value)?;
            let Type::Struct(sname) = &t else {
                return Err(format!("internal error: {name} on {t} at codegen"));
            };
            if self.enums.contains_key(sname) {
                return Err(format!("internal error: {name} on enum {sname} at codegen"));
            }
            let id = self.reflect_register(&t)?;
            self.used_reflect = true;
            let helper = match name {
                "set_field_int" => "ax_ti_set_int",
                "set_field_float" => "ax_ti_set_float",
                "set_field_bool" => "ax_ti_set_bool",
                _ => "ax_ti_set_str",
            };
            self.out.push_str(&format!("{helper}(&ax_ti_{id}, (void*)&("));
            self.emit_lvalue(&args[0].value)?;
            self.out.push_str("), ");
            self.emit_expr_inner(&args[1].value)?;
            self.out.push_str(", ");
            self.emit_expr_inner(&args[2].value)?;
            self.out.push(')');
            return Ok(Some(Type::Void));
        }
        // metadata queries on a TypeInfo: the arguments are a descriptor
        // pointer plus int/string indexes, so they emit straight through.
        let query = match name {
            "type_name" => Some("ax_ti_name"),
            "type_kind" => Some("ax_ti_kind"),
            "type_size" => Some("ax_ti_size"),
            "field_count" => Some("ax_ti_field_count"),
            "field_name" => Some("ax_ti_field_name"),
            "field_kind" => Some("ax_ti_field_kind"),
            "field_type" => Some("ax_ti_field_type"),
            "field_index" => Some("ax_ti_field_index"),
            "variant_count" => Some("ax_ti_variant_count"),
            "variant_name" => Some("ax_ti_variant_name"),
            "variant_arity" => Some("ax_ti_variant_arity"),
            "variant_field_name" => Some("ax_ti_variant_field_name"),
            "variant_field_kind" => Some("ax_ti_variant_field_kind"),
            "variant_field_type" => Some("ax_ti_variant_field_type"),
            "variant_index" => Some("ax_ti_variant_index"),
            "elem_type" => Some("ax_ti_elem_type"),
            "array_len" => Some("ax_ti_array_len"),
            "tuple_len" => Some("ax_ti_tuple_len"),
            "tuple_type" => Some("ax_ti_tuple_type"),
            "fn_param_count" => Some("ax_ti_fn_param_count"),
            "fn_param_type" => Some("ax_ti_fn_param_type"),
            "fn_ret_type" => Some("ax_ti_fn_ret_type"),
            _ => None,
        };
        if let Some(helper) = query {
            self.used_reflect = true;
            self.out.push_str(helper);
            self.out.push('(');
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.emit_expr_inner(&a.value)?;
            }
            self.out.push(')');
            let ret = match name {
                "type_name" | "type_kind" | "field_name" | "field_kind" | "variant_name"
                | "variant_field_name" | "variant_field_kind" => Type::Str,
                "field_type" | "variant_field_type" | "elem_type" | "tuple_type" | "fn_param_type"
                | "fn_ret_type" => Type::TypeInfo,
                _ => Type::Int,
            };
            return Ok(Some(ret));
        }
        // boxed ReflectValue accessors: handles and scalars, emitted straight
        // through to the matching helper.
        let rv = match name {
            "reflect_type" => Some("ax_reflect_type"),
            "reflect_kind" => Some("ax_reflect_kind"),
            "reflect_int" => Some("ax_reflect_int"),
            "reflect_float" => Some("ax_reflect_float"),
            "reflect_bool" => Some("ax_reflect_bool"),
            "reflect_str" => Some("ax_reflect_str"),
            "reflect_len" => Some("ax_reflect_len"),
            "reflect_field" => Some("ax_reflect_field"),
            "reflect_elem" => Some("ax_reflect_elem"),
            "reflect_variant_index" => Some("ax_reflect_variant_index"),
            "reflect_variant_name" => Some("ax_reflect_variant_name"),
            "reflect_variant_field" => Some("ax_reflect_variant_field"),
            "reflect_has_field" => Some("ax_reflect_has_field"),
            "reflect_is_none" => Some("ax_reflect_is_none"),
            "reflect_unwrap" => Some("ax_reflect_unwrap"),
            "reflect_set_field" => Some("ax_reflect_set_field"),
            _ => None,
        };
        if let Some(helper) = rv {
            self.used_reflect = true;
            self.out.push_str(helper);
            self.out.push('(');
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.emit_expr_inner(&a.value)?;
            }
            self.out.push(')');
            let ret = match name {
                "reflect_type" => Type::TypeInfo,
                "reflect_kind" | "reflect_str" | "reflect_variant_name" => Type::Str,
                "reflect_float" => Type::Float,
                "reflect_int" | "reflect_len" | "reflect_variant_index" => Type::Int,
                "reflect_bool" | "reflect_is_none" | "reflect_has_field" => Type::Bool,
                "reflect_set_field" => Type::Void,
                _ => Type::ReflectValue,
            };
            return Ok(Some(ret));
        }
        Err(format!("internal error: unhandled reflection builtin '{name}' at codegen"))
    }

    fn emit_call(&mut self, name: &str, args: &[Arg], pos: &Pos, expr: &Expr) -> Result<Type, String> {
        let node = expr as *const Expr as usize;
        // typed hole: emit a runtime trap that names the source line, then a
        // zero value of the expected type so the surrounding C stays typed.
        // The trap never returns; exit status 70 marks "unimplemented".
        if name == "todo" {
            let msg = match args.first().map(|a| &a.value) {
                Some(Expr::Str(s, _)) => s.clone(),
                _ => return Err("internal error: todo() argument was not checked".into()),
            };
            let ty = self
                .hole_types
                .get(&node)
                .cloned()
                .ok_or_else(|| "internal error: typed hole has no recorded type".to_string())?;
            self.used_todo = true;
            self.used_exit = true;
            if ty == Type::Void {
                // a statement-position hole in a void function: the trap call
                // itself is the expression (there is no `(void){0}` literal).
                self.out.push_str(&format!(
                    "(ax_todo_trap({}, {}))",
                    pos.line,
                    Self::c_string_lit(&msg)
                ));
            } else {
                let ct = self.c_type(&ty);
                self.out.push_str(&format!(
                    "(ax_todo_trap({}, {}), ({}){{0}})",
                    pos.line,
                    Self::c_string_lit(&msg),
                    ct
                ));
            }
            return Ok(ty);
        }
        // generic calls are routed to their monomorphized instance
        let routed = self.call_map.get(&node).map(|s| s.as_str());
        let name: &str = routed.unwrap_or(name);
        let _ = pos;

        // `next(g)` (unreleased, language-gaps C3): step a generator once.
        // Contextual by ARGUMENT TYPE, mirroring the checker: a generator
        // argument selects the builtin (`T | None`); anything else is an
        // ordinary call, so a user-defined `next` keeps working.
        if name == "next" && args.len() == 1 {
            if let Type::Generator(elem) = self.hint(&args[0].value)? {
                return self.emit_gen_next(&elem, &args[0].value);
            }
        }

        // runtime reflection (unreleased, language-gaps A4): the names are
        // reserved builtins, routed before every other call form.
        if let Some(t) = self.emit_reflect_call(name, args)? {
            return Ok(t);
        }

        // assert / exit / command-line arguments (v0.42.0)
        if name == "assert" {
            if args.is_empty() || args.len() > 2 {
                return Err("internal error: assert expects 1 or 2 arguments".into());
            }
            self.used_exit = true;
            self.out.push_str("if (!(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str(")) { ");
            // the source line is baked in: it is a function of the source, and
            // an assertion that does not say where it fired is half useless
            if args.len() == 2 {
                self.out.push_str(&format!(
                    "__builtin_printf(\"assertion failed at line {0}: %s\\n\", ",
                    pos.line
                ));
                self.emit_expr_inner(&args[1].value)?;
                self.out.push(')');
            } else {
                self.out.push_str(&format!("__builtin_printf(\"assertion failed at line {}\\n\")", pos.line));
            }
            self.out.push_str("; ax_exit(1); }");
            return Ok(Type::Void);
        }
        if name == "exit" {
            if args.len() != 1 {
                return Err("internal error: exit expects 1 argument".into());
            }
            self.used_exit = true;
            self.out.push_str("ax_exit(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(Type::Void);
        }
        if name == "argc" {
            self.used_argv = true;
            self.out.push_str("ax_argc");
            return Ok(Type::Int);
        }
        if name == "arg" {
            if args.len() != 1 {
                return Err("internal error: arg expects 1 argument".into());
            }
            self.used_argv = true;
            self.out.push_str("ax_arg(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(Type::Str);
        }
        if name == "print" {
            // v0.51.0: any number of values, one space between them, one
            // newline at the end — Python's rule. The single-argument form
            // emits the exact text it always did, so every existing program's
            // C is unchanged; the multi-argument form is a format string with
            // one conversion per value, which is why the value types are
            // gathered before anything is written (a bailing emission would
            // leave half a printf in `self.out`).
            if args.is_empty() {
                // Python's `print()` prints an empty line
                self.out.push_str("__builtin_printf(\"\\n\")");
                return Ok(Type::Void);
            }
            let mut fmt = String::new();
            let mut kinds: Vec<Type> = Vec::with_capacity(args.len());
            // interleaved on purpose: the separator belongs BETWEEN two
            // conversions, so collecting every conversion first and adding
            // the spaces afterwards puts them all at the end of the format
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    fmt.push(' ');
                }
                let t = self.hint(&a.value)?;
                match t {
                    Type::Bool => fmt.push_str("%s"),
                    Type::Int => fmt.push_str("%lld"),
                    Type::Float => fmt.push_str("%f"),
                    Type::Str => fmt.push_str("%s"),
                    other => return Err(format!("internal error: unexpected print type {other}")),
                }
                kinds.push(t);
            }
            // a real newline byte: `c_string_lit` is what turns it into the
            // two characters `\n` in the emitted text, exactly as the
            // hand-written `"%s\\n"` used to spell it
            fmt.push('\n');
            let literal = Self::c_string_lit(&fmt);
            self.out.push_str(&format!("__builtin_printf({literal}"));
            for (i, a) in args.iter().enumerate() {
                self.out.push_str(", ");
                if matches!(kinds[i], Type::Bool) {
                    // the parenthesized spelling is the one the single-value
                    // form has always emitted, kept byte for byte
                    self.out.push('(');
                    self.emit_expr_inner(&a.value)?;
                    self.out.push_str(") ? \"true\" : \"false\"");
                } else {
                    self.emit_expr_inner(&a.value)?;
                }
            }
            self.out.push(')');
            return Ok(Type::Void);
        }
        if name == "to_bits" || name == "from_bits" {
            // float <-> IEEE-754 bit pattern (unreleased, language-gaps D4).
            // A union pun reads as plain C with no header and no UB: the
            // union is written through one member and read through the other,
            // which C99 permits. `to_bits` yields the 64-bit word as a
            // non-negative long long (`memcpy` into a signed slot keeps the
            // bits exactly); `from_bits` is the inverse.
            if args.len() != 1 {
                return Err(format!("internal error: {name} expects 1 argument"));
            }
            self.used_bit_pun = true;
            if name == "to_bits" {
                self.out.push_str("ax_f2bits(");
                self.emit_expr_inner(&args[0].value)?;
                self.out.push(')');
                return Ok(Type::Int);
            }
            self.out.push_str("ax_bits2f(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(Type::Float);
        }
        if name == "to_int" || name == "to_float" {
            // explicit scalar conversions (same semantics as Expr::Cast)
            if args.len() != 1 {
                return Err(format!("internal error: {name} expects 1 argument"));
            }
            let t = self.hint(&args[0].value)?;
            let want = if name == "to_int" { Type::Int } else { Type::Float };
            if t == want {
                return self.emit_expr_inner(&args[0].value);
            }
            if matches!(t, Type::FnPtr { .. }) {
                // the raw address of the function (v0.40.0); the explicit
                // cast is what keeps clang quiet about pointer-to-integer
                self.out.push_str("((long long)(");
                self.emit_expr_inner(&args[0].value)?;
                self.out.push_str("))");
                return Ok(Type::Int);
            }
            match (&t, &want) {
                (Type::Int, Type::Float) => {
                    self.out.push_str("(double)(");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push(')');
                }
                (Type::Float, Type::Int) => {
                    self.out.push_str("(long long)(");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push(')');
                }
                (Type::Int, Type::Bool) => {
                    self.out.push_str("((");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push_str(") != 0)");
                }
                (Type::Bool, Type::Int) => {
                    self.out.push_str("(long long)(");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push(')');
                }
                (Type::Float, Type::Bool) => {
                    self.out.push_str("((");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push_str(") != 0 && (");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push_str(") == (");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push_str("))");
                }
                _ => return Err(format!("internal error: invalid {name}() from {t}")),
            }
            return Ok(want);
        }
        if name == "len" {
            if args.len() != 1 {
                return Err("internal error: len expects 1 argument".into());
            }
            let t = self.hint(&args[0].value)?;
            return match t {
                Type::Array { len, .. } => {
                    self.out.push_str(&format!("{len}LL"));
                    Ok(Type::Int)
                }
                Type::Str => {
                    self.out.push_str("(long long)__builtin_strlen(");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push(')');
                    Ok(Type::Int)
                }
                // a dict's length is its entry count, not a byte count (v0.40.0).
                // Parenthesized: the base may be a call, and `f(x)->len` is
                // not C (`f(x).len` was, which is what the by-value struct
                // spelling got for free — the handle does not).
                Type::Dict(_) => {
                    let start = self.out.len();
                    self.emit_expr_inner(&args[0].value)?;
                    let base = self.out.split_off(start);
                    self.out.push_str(&format!("({base})->len"));
                    Ok(Type::Int)
                }
                Type::Set(_) => {
                    let start = self.out.len();
                    self.emit_expr_inner(&args[0].value)?;
                    let base = self.out.split_off(start);
                    self.out.push_str(&format!("({base})->len"));
                    Ok(Type::Int)
                }
                other => Err(format!("internal error: len on {other} at codegen")),
            };
        }
        if name == "str" {
            if args.len() != 1 {
                return Err("internal error: str expects 1 argument".into());
            }
            let t = self.hint(&args[0].value)?;
            return match t {
                Type::Str => self.emit_expr_inner(&args[0].value),
                Type::Int => {
                    self.used_str_i = true;
                    self.out.push_str("ax_str_i(");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push(')');
                    Ok(Type::Str)
                }
                Type::Float => {
                    self.used_str_f = true;
                    self.out.push_str("ax_str_f(");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push(')');
                    Ok(Type::Str)
                }
                Type::Bool => {
                    self.out.push_str("((");
                    self.emit_expr_inner(&args[0].value)?;
                    self.out.push_str(") ? \"true\" : \"false\")");
                    Ok(Type::Str)
                }
                other => Err(format!("internal error: str on {other} at codegen")),
            };
        }
        if name == "str_fmt" {
            if args.len() != 2 {
                return Err("internal error: str_fmt expects 2 arguments".into());
            }
            let t = self.hint(&args[0].value)?;
            let spec_text = match &args[1].value {
                Expr::Str(s, _) => s.clone(),
                _ => return Err("internal error: a non-literal str_fmt spec reached codegen".into()),
            };
            let start = self.out.len();
            self.emit_expr_inner(&args[0].value)?;
            let val = self.out.split_off(start);
            match t {
                Type::Float => {
                    let spec = crate::fmt_spec::parse_float(&spec_text)
                        .map_err(|m| format!("internal error: {m}"))?;
                    if spec.is_plain() {
                        self.used_str_f = true;
                        self.out.push_str(&format!("ax_str_f({val})"));
                    } else {
                        let cfmt = spec.c_format().expect("a float spec always has a printf form");
                        let size = spec.buf_size();
                        let lit = Self::c_string_lit(&cfmt);
                        let helper = self.fmt_helper(&format!("f:{cfmt}"), |name| {
                            format!(
                                "static char* {name}(double v) {{\n    \
                                 char* buf = (char*)__builtin_malloc({size});\n    \
                                 __builtin_snprintf(buf, {size}, {lit}, v);\n    \
                                 return buf;\n}}\n"
                            )
                        });
                        self.out.push_str(&format!("{helper}({val})"));
                    }
                }
                Type::Int => {
                    let spec = crate::fmt_spec::parse_int(&spec_text)
                        .map_err(|m| format!("internal error: {m}"))?;
                    if spec.is_plain() {
                        self.used_str_i = true;
                        self.out.push_str(&format!("ax_str_i({val})"));
                    } else if let Some(cfmt) = spec.c_format() {
                        let size = spec.buf_size();
                        let lit = Self::c_string_lit(&cfmt);
                        let helper = self.fmt_helper(&format!("i:{cfmt}"), |name| {
                            format!(
                                "static char* {name}(long long v) {{\n    \
                                 char* buf = (char*)__builtin_malloc({size});\n    \
                                 __builtin_snprintf(buf, {size}, {lit}, v);\n    \
                                 return buf;\n}}\n"
                            )
                        });
                        self.out.push_str(&format!("{helper}({val})"));
                    } else {
                        // Binary has no printf conversion: spell the bits out.
                        // The width/zero flags are baked into the body, and
                        // this is the only helper that pads by hand.
                        let (width, zero) = match &spec {
                            crate::fmt_spec::FmtSpec::Int { width, zero, .. } => (*width, *zero),
                            _ => (0, false),
                        };
                        let padc = if zero { "'0'" } else { "' '" };
                        let helper = self.fmt_helper(&format!("b:{width}:{zero}"), |name| {
                            format!(
                                "static char* {name}(long long v) {{\n    \
                                 unsigned long long u = v < 0 ? (0ULL - (unsigned long long)v) : (unsigned long long)v;\n    \
                                 int neg = v < 0;\n    \
                                 char tmp[65];\n    \
                                 int n = 0;\n    \
                                 if (u == 0) tmp[n++] = '0';\n    \
                                 while (u > 0) {{ tmp[n++] = (char)(48 + (int)(u & 1ULL)); u >>= 1; }}\n    \
                                 int pad = {width} - n - (neg ? 1 : 0);\n    \
                                 if (pad < 0) pad = 0;\n    \
                                 char* buf = (char*)__builtin_malloc((unsigned long long)(n + pad + (neg ? 1 : 0) + 1));\n    \
                                 int p = 0;\n    \
                                 if (neg) buf[p++] = '-';\n    \
                                 while (pad-- > 0) buf[p++] = {padc};\n    \
                                 while (n > 0) buf[p++] = tmp[--n];\n    \
                                 buf[p] = 0;\n    \
                                 return buf;\n}}\n"
                            )
                        });
                        self.out.push_str(&format!("{helper}({val})"));
                    }
                }
                other => return Err(format!("internal error: str_fmt on {other} at codegen")),
            }
            return Ok(Type::Str);
        }
        // raw memory primitives
        if name == "load_i64" || name == "load_f64" || name == "load_u8" {
            self.used_raw = true;
            if name == "load_u8" {
                if args.len() != 2 {
                    return Err("internal error: load_u8 expects 2 arguments".into());
                }
                self.out.push_str("ax_load_u8((long long)(");
                self.emit_expr_inner(&args[0].value)?;
                self.out.push_str(") + (");
                self.emit_expr_inner(&args[1].value)?;
                self.out.push_str("))");
                return Ok(Type::Int);
            }
            if args.len() != 1 {
                return Err(format!("internal error: {name} expects 1 argument"));
            }
            let helper = if name == "load_f64" { "ax_load_f64" } else { "ax_load_i64" };
            self.out.push_str(&format!("{helper}("));
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(if name == "load_f64" { Type::Float } else { Type::Int });
        }
        if name == "store_i64" || name == "store_f64" {
            self.used_raw = true;
            if args.len() != 2 {
                return Err(format!("internal error: {name} expects 2 arguments"));
            }
            let helper = if name == "store_f64" { "ax_store_f64" } else { "ax_store_i64" };
            self.out.push_str(&format!("{helper}("));
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str(", ");
            self.emit_expr_inner(&args[1].value)?;
            self.out.push(')');
            return Ok(Type::Void);
        }
        if name == "store_u8" {
            self.used_raw = true;
            if args.len() != 3 {
                return Err("internal error: store_u8 expects 3 arguments".into());
            }
            self.out.push_str("ax_store_u8((long long)(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str(") + (");
            self.emit_expr_inner(&args[1].value)?;
            self.out.push_str("), ");
            self.emit_expr_inner(&args[2].value)?;
            self.out.push(')');
            return Ok(Type::Void);
        }
        if name == "any_wrap" {
            if args.len() != 1 {
                return Err("internal error: any_wrap expects 1 argument".into());
            }
            self.used_any = true;
            let t = self.hint(&args[0].value)?;
            let helper = match t {
                Type::Int => "ax_any_wrap_i",
                Type::Float => "ax_any_wrap_f",
                Type::Bool => "ax_any_wrap_b",
                Type::Str => "ax_any_wrap_s",
                other => return Err(format!("internal error: any_wrap on {other} at codegen")),
            };
            self.out.push_str(helper);
            self.out.push('(');
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(Type::Any);
        }
        if name == "any_tag" || name == "any_int" || name == "any_float" || name == "any_bool" || name == "any_str" {
            if args.len() != 1 {
                return Err(format!("internal error: {name} expects 1 argument"));
            }
            self.used_any = true;
            let helper = match name {
                "any_tag" => "ax_any_tag",
                "any_int" => "ax_any_int",
                "any_float" => "ax_any_float",
                "any_bool" => "ax_any_bool",
                _ => "ax_any_str",
            };
            self.out.push_str(helper);
            self.out.push('(');
            self.emit_expr_inner(&args[0].value)?;
            self.out.push(')');
            return Ok(match name {
                "any_tag" | "any_str" => Type::Str,
                "any_int" | "any_bool" => Type::Int,
                _ => Type::Float,
            });
        }
        if name == "set_add" || name == "set_has" || name == "set_del" {
            // set builtins (unreleased, E7): the first argument is the set
            // handle, the second the element; each is a helper call per
            // element type token.
            if args.len() != 2 {
                return Err(format!("internal error: {name} expects 2 arguments"));
            }
            let st = self.hint(&args[0].value)?;
            let Type::Set(elem) = st else {
                return Err(format!("internal error: {name} on a non-set at codegen"));
            };
            let tok = Self::type_token(&elem);
            let start = self.out.len();
            self.emit_expr_inner(&args[0].value)?;
            let stext = self.out.split_off(start);
            let start2 = self.out.len();
            self.emit_expr_inner(&args[1].value)?;
            let etext = self.out.split_off(start2);
            match name {
                "set_add" => self.out.push_str(&format!("(ax_set_add_{tok}({stext}, {etext}) != 0)")),
                "set_has" => self.out.push_str(&format!("(ax_set_has_{tok}({stext}, {etext}) != 0)")),
                _ => self.out.push_str(&format!("(ax_set_del_{tok}({stext}, {etext}) != 0)")),
            }
            return Ok(Type::Bool);
        }
        if name == "set_clear" {
            if args.len() != 1 {
                return Err("internal error: set_clear expects 1 argument".into());
            }
            let st = self.hint(&args[0].value)?;
            let Type::Set(elem) = st else {
                return Err("internal error: set_clear on a non-set at codegen".into());
            };
            let tok = Self::type_token(&elem);
            let start = self.out.len();
            self.emit_expr_inner(&args[0].value)?;
            let stext = self.out.split_off(start);
            self.out.push_str(&format!("ax_set_clear_{tok}({stext})"));
            return Ok(Type::Void);
        }
        if name == "set_len" {
            if args.len() != 1 {
                return Err("internal error: set_len expects 1 argument".into());
            }
            let st = self.hint(&args[0].value)?;
            let Type::Set(_) = st else {
                return Err("internal error: set_len on a non-set at codegen".into());
            };
            let start = self.out.len();
            self.emit_expr_inner(&args[0].value)?;
            let stext = self.out.split_off(start);
            self.out.push_str(&format!("(({stext})->len)"));
            return Ok(Type::Int);
        }
        if name == "set_union" || name == "set_intersect" || name == "set_diff" {
            if args.len() != 2 {
                return Err(format!("internal error: {name} expects 2 arguments"));
            }
            let st = self.hint(&args[0].value)?;
            let Type::Set(elem) = st else {
                return Err(format!("internal error: {name} on a non-set at codegen"));
            };
            let tok = Self::type_token(&elem);
            let start = self.out.len();
            self.emit_expr_inner(&args[0].value)?;
            let atext = self.out.split_off(start);
            let start2 = self.out.len();
            self.emit_expr_inner(&args[1].value)?;
            let btext = self.out.split_off(start2);
            let helper = match name {
                "set_union" => "ax_set_union",
                "set_intersect" => "ax_set_intersect",
                _ => "ax_set_diff",
            };
            self.out.push_str(&format!("{helper}_{tok}({atext}, {btext})"));
            return Ok(Type::Set(elem));
        }
        if name == "dict_has" || name == "dict_del" {
            // `dict_has(d, k)` is the find index >= 0; `dict_del` is the
            // swap-remove helper returning the key or 0
            if args.len() != 2 {
                return Err(format!("internal error: {name} expects 2 arguments"));
            }
            let dt = self.hint(&args[0].value)?;
            let Type::Dict(val) = dt else {
                return Err(format!("internal error: {name} on a non-dict at codegen"));
            };
            let tok = Self::type_token(&val);
            let start = self.out.len();
            self.emit_expr_inner(&args[0].value)?;
            let dtext = self.out.split_off(start);
            let start2 = self.out.len();
            self.emit_expr_inner(&args[1].value)?;
            let ktext = self.out.split_off(start2);
            if name == "dict_has" {
                self.out.push_str(&format!("(ax_dict_find_{tok}({dtext}, {ktext}) >= 0)"));
            } else {
                self.out.push_str(&format!("(ax_dict_del_{tok}({dtext}, {ktext}) != 0)"));
            }
            return Ok(Type::Bool);
        }
        if name == "target_os" {
            let lit = Self::c_string_lit(crate::platform::target_os_name());
            self.out.push_str(&lit);
            return Ok(Type::Str);
        }
        if name == "as_string" {
            if args.len() != 1 {
                return Err("internal error: as_string expects 1 argument".into());
            }
            self.out.push_str("((char*)(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str("))");
            return Ok(Type::Str);
        }
        if name == "as_ptr" {
            if args.len() != 1 {
                return Err("internal error: as_ptr expects 1 argument".into());
            }
            self.out.push_str("((long long)(");
            self.emit_expr_inner(&args[0].value)?;
            self.out.push_str("))");
            return Ok(Type::Int);
        }
        if name == "addr_of" {
            if args.len() != 1 {
                return Err("internal error: addr_of expects 1 argument".into());
            }
            // the checker proved the target is a real lvalue (not Opt-rooted),
            // so emit_lvalue renders a genuine C lvalue here
            self.out.push_str("((long long)(&");
            self.emit_lvalue(&args[0].value)?;
            self.out.push_str("))");
            return Ok(Type::Int);
        }
        // struct construction through call syntax: Name(field = value, ...)
        if !self.sigs.contains_key(name) {
            // enum variant construction (unreleased, language-gaps B1):
            // `Shape.Circle(1.5)` calls the generated per-variant factory
            // `ax_enum_Shape_Circle(1.5)` (a static function that mallocs the
            // handle, sets the tag and stores the fields)
            if let Some((ename, vname)) = name.split_once('.') {
                if let Some(variants) = self.enums.get(ename).cloned() {
                    if !variants.iter().any(|(n, _)| n == vname) {
                        return Err(format!("internal error: enum '{ename}' has no variant '{vname}'"));
                    }
                    let cname = self.c_ident(ename);
                    let vc = self.c_ident(vname);
                    self.used_enum = true;
                    self.out.push_str(&format!("ax_enum_{cname}_{vc}("));
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str(", ");
                        }
                        self.emit_expr_inner(&a.value)?;
                    }
                    self.out.push(')');
                    return Ok(Type::Struct(ename.to_string()));
                }
            }
            if self.struct_names.contains(name) {
                let mut kws: Vec<(&String, &Expr)> = Vec::with_capacity(args.len());
                for a in args {
                    match &a.name {
                        Some(n) => kws.push((n, &a.value)),
                        None => {
                            return Err(format!(
                                "internal error: unnamed argument at line {}",
                                pos.line
                            ))
                        }
                    }
                }
                return self.emit_struct_construction(name, kws.into_iter());
            }
            // indirect call through a function pointer (v0.40.0): the callee
            // is always an identifier (call syntax carries a name, not an
            // arbitrary expression), so the cast is the whole trick
            if let Some(Type::FnPtr { ret, params }) = self.locals.get(name).cloned() {
                let ps: Vec<String> = params.iter().map(|p| self.c_type(p)).collect();
                let cast_args = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
                let rt = self.c_type(&ret);
                // `((T)callee)(args...)`: the cast parentheses are the whole trick
                self.out.push_str(&format!("(({rt} (*)({cast_args})){})(", self.var_ref(name)));
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.emit_expr_inner(&a.value)?;
                }
                self.out.push(')');
                return Ok(*ret);
            }
            // indirect call through a closure value (unreleased, C2): the
            // value is `{code, env}`; call the code with the environment as
            // its hidden first argument.
            if let Some(Type::Closure { ret, params }) = self.locals.get(name).cloned() {
                let ps: Vec<String> = params.iter().map(|p| self.c_type(p)).collect();
                let cast_args = if ps.is_empty() { "void*".to_string() } else { format!("void*, {}", ps.join(", ")) };
                let rt = self.c_type(&ret);
                // `var_ref`: a closure stored in a generator frame is `ax_g->f`
                let id = self.var_ref(name);
                self.out.push_str(&format!("(({rt} (*)({cast_args})){id}.fn)({id}.env"));
                for a in args.iter() {
                    self.out.push_str(", ");
                    self.emit_expr_inner(&a.value)?;
                }
                self.out.push(')');
                return Ok(*ret);
            }
            return Err(format!("internal error: unknown callable '{name}' at codegen"));
        }
        // Borrow the signature instead of deep-cloning it. `sig.params.clone()`
        // copied the WHOLE Vec<Type> at every call site (and a Vec<Type> is
        // deep: a FnPtr element clones its own parameter vector too) only for
        // the loop to index it. NLL ends the borrow after the three reads
        // below, so each argument can still be read on demand, which is what
        // the old `params.get(i).cloned()` already did. Output is unchanged:
        // same parameter types, same coercion decisions, same bytes.
        self.emit_user_call(name, args.iter().map(|a| &a.value).collect::<Vec<_>>().as_slice(), pos)
    }

    /// Emit a call to a known user function `name` with positional argument
    /// EXPRESSIONS (the receiver-first T-VEC method call plans to share this).
    /// `ref` parameters receive the ADDRESS of a `ref x` argument; omitted
    /// trailing parameters get their defaults written in here.
    fn emit_user_call(&mut self, name: &str, args: &[&Expr], pos: &Pos) -> Result<Type, String> {
        let (c_name, ret, nparams) = {
            let sig = &self.sigs[name];
            (sig.c_name.clone(), sig.ret.clone(), sig.params.len())
        };
        self.out.push_str(&c_name);
        self.out.push('(');
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            let want = if i < nparams {
                Some(self.sigs[name].params[i].clone())
            } else {
                None
            };
            match want {
                // a `ref` parameter receives the ADDRESS of its argument
                // (unreleased, A1). The checker admits only a `ref e`
                // argument here and only for a `ref` parameter, so the two
                // spellings cannot be swapped by mistake.
                Some(Type::Ref(_)) => {
                    let Expr::RefOf { expr: target, .. } = a else {
                        return Err(format!(
                            "internal error: reference parameter {} of '{}' called without a `ref` argument at line {}",
                            i + 1,
                            name,
                            pos.line
                        ));
                    };
                    let (text, _) = self.emit_ref_text(target)?;
                    self.out.push_str(&text);
                }
                Some(w) => {
                    self.emit_coerced(a, &w)?;
                }
                None => {
                    self.emit_expr_inner(a)?;
                }
            }
        }
        // omitted trailing parameters are filled in with their defaults at the
        // CALL SITE (v0.51.0). The typechecker already proved that every
        // omitted parameter HAS one, so the else arm is a compiler-internal
        // error rather than a silent zero.
        for i in args.len()..nparams {
            if i > 0 {
                self.out.push_str(", ");
            }
            let w = self.sigs[name].params[i].clone();
            match self.sigs[name].defaults[i].clone() {
                Some(d) => {
                    self.emit_coerced(&d, &w)?;
                }
                None => {
                    return Err(format!(
                        "internal error: parameter {} of '{}' has no default but was not passed",
                        i + 1,
                        name
                    ));
                }
            }
        }
        self.out.push(')');
        Ok(ret)
    }

    /// `recv.name(args)` (unreleased, language-gaps C4): the receiver is
    /// argument 0 of the method function `<Type>.<name>`. The flat name was
    /// resolved by the checker and rides `call_map` keyed by the AST node's
    /// address, exactly like a generic call's instance name.
    fn emit_method_call(&mut self, recv: &Expr, name: &str, args: &[Arg], expr: &Expr) -> Result<Type, String> {
        // enum variant construction (unreleased, language-gaps B1): the
        // checker left the node without a call_map entry only when the
        // receiver is a bare enum name (`Shape.Circle(1.5)`)
        if let Expr::Var { name: rname, .. } = recv {
            if let Some(variants) = self.enums.get(rname).cloned() {
                let vname = name;
                if !variants.iter().any(|(n, _)| n == vname) {
                    return Err(format!("internal error: enum '{rname}' has no variant '{vname}'"));
                }
                let cname = self.c_ident(rname);
                let vc = self.c_ident(vname);
                self.used_enum = true;
                self.out.push_str(&format!("ax_enum_{cname}_{vc}("));
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.emit_expr_inner(&a.value)?;
                }
                self.out.push(')');
                return Ok(Type::Struct(rname.clone()));
            }
        }
        let node = expr as *const Expr as usize;
        let mname = match self.call_map.get(&node) {
            Some(n) => n.clone(),
            None => return Err(format!("internal error: method call '{name}' has no resolved target at codegen")),
        };
        // `s.m(args)` on a TRAIT-typed receiver (unreleased, C4 residual): the
        // checker recorded `@trait:<Trait>:<method>`, and the call goes through
        // the per-method dispatch helper `ax_call_<Trait>_<method>` which loads
        // the vtable slot from the box handle. Arguments are coerced exactly
        // like a direct call (a concrete value handed to a trait-typed
        // parameter is boxed on the way in).
        if let Some(rest) = mname.strip_prefix("@trait:") {
            let (tname, method) = rest
                .split_once(':')
                .ok_or_else(|| format!("internal error: malformed trait dispatch marker '{mname}'"))?;
            let methods = self
                .traits
                .get(tname)
                .cloned()
                .ok_or_else(|| format!("internal error: dispatch on unknown trait '{tname}'"))?;
            let (_, params, ret) = methods
                .iter()
                .find(|(n, _, _)| n == method)
                .cloned()
                .ok_or_else(|| format!("internal error: trait '{tname}' has no method '{method}' at codegen"))?;
            self.out.push_str(&format!("ax_call_{}_{}(", self.c_ident(tname), self.c_ident(method)));
            self.emit_coerced(recv, &Type::Struct(tname.to_string()))?;
            for (i, a) in args.iter().enumerate() {
                if i >= params.len() {
                    return Err(format!(
                        "internal error: trait method '{tname}.{method}' called with too many arguments at line {}",
                        expr.pos().line
                    ));
                }
                self.out.push_str(", ");
                let want = params[i].clone();
                self.emit_coerced(&a.value, &want)?;
            }
            self.out.push(')');
            return Ok(ret);
        }
        let mut vals: Vec<&Expr> = Vec::with_capacity(args.len() + 1);
        vals.push(recv);
        for a in args {
            vals.push(&a.value);
        }
        self.emit_user_call(&mname, &vals, &expr.pos())
    }

    fn emit_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Result<Type, String> {
        use BinOp::*;
if matches!(op, Is | IsNot) {
            // nullable identity (v0.40.0). The checker guarantees exactly one
            // side is the `None` literal, so the test reduces to the presence
            // tag of the other side.
            let lt = self.hint(lhs)?;
            let rt = self.hint(rhs)?;
            let (probe, absent) = if lt == Type::None { (rhs, true) } else { (lhs, false) };
            let cmp = if matches!(op, Is) { "==" } else { "!=" };
            self.out.push('(');
            // the probe is the None literal on both sides of `None is None`,
            // which degenerates to `0 == 0`
            let probe_is_none = matches!(probe, Expr::NoneLit(_));
            let absent_side_first = absent;
            for side in 0..2 {
                if side == 1 {
                    self.out.push_str(&format!(" {cmp} "));
                }
                let this_is_absent = if side == 0 { absent_side_first } else { !absent_side_first };
                if this_is_absent {
                    self.out.push_str("0LL");
                } else if probe_is_none {
                    self.out.push_str("0LL");
                } else {
                    self.emit_expr_inner(probe)?;
                    self.out.push_str(".has");
                }
            }
            self.out.push(')');
            let _ = rt;
            return Ok(Type::Bool);
        }
        if matches!(op, In | NotIn) {
            // Membership (v0.51.2). The CONTAINER is the right operand, so it
            // is emitted first -- the same base-then-key order `ax_dict_get`
            // uses. The container is captured rather than left inline because
            // every shape wraps it in a call.
            let rt = self.hint(rhs)?;
            let lt = self.hint(lhs)?;
            let _ = lt;
            let cstart = self.out.len();
            self.emit_expr_inner(rhs)?;
            let ctext = self.out.split_off(cstart);
            let nstart = self.out.len();
            self.emit_expr_inner(lhs)?;
            let ntext = self.out.split_off(nstart);
            let neg = if op == NotIn { "!" } else { "" };
            match &rt {
                Type::Str => {
                    self.used_str_seq = true;
                    self.out.push_str(&format!("{neg}ax_str_in({ctext}, {ntext})"));
                }
                Type::Dict(val) => {
                    let tok = Self::type_token(val);
                    self.out.push_str(&format!("{neg}(ax_dict_find_{tok}({ctext}, {ntext}) >= 0)"));
                }
                Type::Set(elem) => {
                    let tok = Self::type_token(elem);
                    self.out.push_str(&format!("{neg}(ax_set_has_{tok}({ctext}, {ntext}) != 0)"));
                }
                Type::Array { elem, len } => {
                    let tok = Self::type_token(elem);
                    let ct = self.c_type(elem);
                    let helper = format!("ax_in_{tok}_{len}");
                    let eq = if tok == "s" {
                        "!__builtin_strcmp(a.data[i], x)"
                    } else {
                        "a.data[i] == x"
                    };
                    self.in_helpers.entry(helper.clone()).or_insert_with(|| {
                        format!(
                            "static long long ax_in_{tok}_{len}({tn} a, {ct} x) {{\n    \
                             for (long long i = 0; i < {len}LL; i++) {{ if ({eq}) return 1; }}\n    \
                             return 0;\n}}\n\n",
                            tn = Self::typedef_name(elem, *len)
                        )
                    });
                    self.out.push_str(&format!("{neg}{helper}({ctext}, {ntext})"));
                }
                other => return Err(format!("internal error: 'in' against {other} at codegen")),
            }
            return Ok(Type::Bool);
        }
        if matches!(op, And | Or) {
            self.out.push('(');
            let t = self.emit_expr_inner(lhs)?;
            if t != Type::Bool {
                return Err("internal error: boolean operator on non-bool".into());
            }
            self.out.push_str(if op == And { ") && (" } else { ") || (" });
            let t2 = self.emit_expr_inner(rhs)?;
            if t2 != Type::Bool {
                return Err("internal error: boolean operator on non-bool".into());
            }
            self.out.push(')');
            return Ok(Type::Bool);
        }
        let t = self.hint(lhs)?;
        if t == Type::Str {
            match op {
                Add => {
                    self.used_concat = true;
                    self.out.push_str("ax_concat(");
                    self.emit_expr_inner(lhs)?;
                    self.out.push_str(", ");
                    self.emit_expr_inner(rhs)?;
                    self.out.push(')');
                    return Ok(Type::Str);
                }
                Eq | Ne | Lt | Le | Gt | Ge => {
                    let cmp = match op {
                        Eq => "==",
                        Ne => "!=",
                        Lt => "<",
                        Le => "<=",
                        Gt => ">",
                        Ge => ">=",
                        _ => unreachable!(),
                    };
                    self.out.push_str("((__builtin_strcmp(");
                    self.emit_expr_inner(lhs)?;
                    self.out.push_str(", ");
                    self.emit_expr_inner(rhs)?;
                    self.out.push_str(&format!(") {cmp} 0))"));
                    return Ok(Type::Bool);
                }
                _ => return Err("internal error: invalid string operator".into()),
            }
        }
        // `**` (v0.51.0) has no C spelling, so it is emitted as a call before
        // the operator table is consulted. The checker has already settled
        // that both sides are numeric and of the SAME type — there is no
        // promotion in this language, so `2 ** 0.5` never reaches here.
        if matches!(op, Pow) {
            let base_ty = self.hint(lhs)?;
            if base_ty == Type::Float {
                self.out.push_str("__builtin_pow(");
                self.emit_expr_inner(lhs)?;
                self.out.push_str(", ");
                self.emit_expr_inner(rhs)?;
                self.out.push(')');
            } else {
                self.used_pow_i = true;
                self.out.push_str("ax_pow_int(");
                self.emit_expr_inner(lhs)?;
                self.out.push_str(", ");
                self.emit_expr_inner(rhs)?;
                self.out.push(')');
            }
            return Ok(base_ty);
        }
        // `/` and `%` on ints, and `/` on floats (unreleased, gap D3): the
        // raw C operator is undefined for a zero divisor (and INT64_MIN / -1
        // faults on x86). The checked helpers give a catchable error for the
        // integer case and the IEEE-754 answer for the float case, so every
        // input is defined. A program that never divides emits no helper and
        // its C is byte-identical to before.
        if matches!(op, Div | Mod) {
            if op == Mod && t == Type::Float {
                return Err("internal error: float mod".into());
            }
            if t == Type::Float {
                self.used_fdiv = true;
                self.out.push_str("ax_fdiv(");
                self.emit_expr_inner(lhs)?;
                self.out.push_str(", ");
                self.emit_expr_inner(rhs)?;
                self.out.push(')');
            } else {
                self.used_div = true;
                self.out.push_str(if op == Div { "ax_idiv(" } else { "ax_imod(" });
                self.emit_expr_inner(lhs)?;
                self.out.push_str(", ");
                self.emit_expr_inner(rhs)?;
                self.out.push(')');
            }
            return Ok(t);
        }
        let arith = match op {
            // `is`/`is not` return before this point (nullable identity)
            Add => "+",
            Sub => "-",
            Mul => "*",
            Div => "/",
            Mod => {
                if t == Type::Float {
                    return Err("internal error: float mod".into());
                }
                "%"
            }
            Shl => "<<",
            Shr => ">>",
            BitAnd => "&",
            BitOr => "|",
            BitXor => "^",
            Eq => "==",
            Ne => "!=",
            Lt => "<",
            Le => "<=",
            Gt => ">",
            Ge => ">=",
            And | Or => return Err("internal error: boolean operator reached arithmetic codegen".into()),
            Is | IsNot => return Err("internal error: nullable identity reached arithmetic codegen".into()),
            In | NotIn => return Err("internal error: membership reached arithmetic codegen".into()),
            Pow => return Err("internal error: '**' reached arithmetic codegen".into()),
        };
        self.out.push_str("((");
        self.emit_expr_inner(lhs)?;
        self.out.push_str(&format!(") {arith} ("));
        self.emit_expr_inner(rhs)?;
        self.out.push_str("))");
        Ok(match op {
            Eq | Ne | Lt | Le | Gt | Ge | In | NotIn => Type::Bool,
            _ => t,
        })
    }

    // ---- static type hint (mirror of codegen::Gen::type_hint) ----

    /// Resolve the type of a comprehension (unreleased) by checking its body
    /// with the loop variable bound. Used by `hint`; the emission itself goes
    /// through `build_comp`.
    fn comp_type(&mut self, dict: bool, key: Option<&Expr>, expr: &Expr, var: &str, iter: &Expr) -> Result<Type, String> {
        let src = self.hint(iter)?;
        let prev = self.locals.remove(var);
        let saved_narrow = self.narrowed.remove(var);
        let result = (|| {
            let elem_ty = match &src {
                Type::Array { elem, .. } => (**elem).clone(),
                Type::Dict(_) | Type::Str if dict => Type::Str,
                other => return Err(format!("internal error: a comprehension iterates {other} at codegen")),
            };
            // bind WITHOUT declaring: the loop variable is a field of the
            // generated helper, never a local of the enclosing function
            self.locals.insert(var.to_string(), elem_ty);
            if let Some(k) = key {
                let kt = self.hint(k)?;
                if kt != Type::Str {
                    return Err(format!("internal error: dict comprehension key is {kt} at codegen"));
                }
            }
            let vt = self.hint(expr)?;
            if dict {
                Ok(Type::Dict(Box::new(vt)))
            } else {
                let Type::Array { len, .. } = src else {
                    return Err("internal error: list comprehension over a non-array at codegen".into());
                };
                Ok(Type::Array { elem: Box::new(vt), len })
            }
        })();
        self.locals.remove(var);
        if let Some(t) = prev {
            self.locals.insert(var.to_string(), t);
        }
        if let Some(t) = saved_narrow {
            self.narrowed.insert(var.to_string(), t);
        }
        result
    }

    fn hint(&mut self, expr: &Expr) -> Result<Type, String> {
        match expr {
            Expr::Call { name, .. } if name == "todo" => self
                .hole_types
                .get(&(expr as *const Expr as usize))
                .cloned()
                .ok_or_else(|| "internal error: typed hole has no recorded type".to_string()),
            Expr::Cast { to, .. } => Ok(to.clone()),
            Expr::SizeOf { .. } => Ok(Type::Int),
            Expr::Lambda { .. } => self
                .closure_info
                .get(&(expr as *const Expr as usize))
                .map(|i| i.ty.clone())
                .ok_or_else(|| "internal error: lambda has no checked closure info in type hint".to_string()),
            Expr::Int(..) => Ok(Type::Int),
            Expr::Float(..) => Ok(Type::Float),
            Expr::Bool(..) => Ok(Type::Bool),
            Expr::Str(..) => Ok(Type::Str),
            Expr::Var { name, .. } => match self.locals.get(name).cloned() {
                // a reference variable used as a value IS the object it names
                // (unreleased, A1): its value type is the referenced type
                Some(Type::Ref(inner)) => Ok((*inner).clone()),
                Some(t) => {
                    // a narrowed read is the inner type (v0.40.0)
                    match self.narrowed.get(name) {
                        Some(nt) if matches!(t, Type::Opt(_)) => Ok(nt.clone()),
                        _ => Ok(t),
                    }
                }
                None => match self.sigs.get(name) {
                    Some(sig) => Ok(Type::FnPtr {
                        ret: Box::new(sig.ret.clone()),
                        params: sig.params.clone(),
                    }),
                    None => Err(format!("internal error: unknown variable '{name}' in type hint")),
                },
            },
            // `ref e` has the reference type of the object `e` names
            // (unreleased, A1); the checker has already proved `e` is one
            Expr::RefOf { expr, .. } => {
                if let Expr::Var { name, .. } = expr.as_ref() {
                    if let Some(Type::Ref(inner)) = self.locals.get(name) {
                        return Ok(Type::Ref(inner.clone()));
                    }
                }
                Ok(Type::Ref(Box::new(self.hint(expr)?)))
            }
            Expr::NoneLit(_) => Ok(Type::None),
            Expr::DictLit { entries, .. } => match entries.first() {
                Some((_, v)) => {
                    let vt = self.hint(v)?;
                    Ok(Type::Dict(Box::new(vt)))
                }
                None => Err("internal error: empty dict literal in type hint".into()),
            },
            Expr::SetLit { elems, .. } => match elems.first() {
                Some(e) => {
                    let et = self.hint(e)?;
                    Ok(Type::Set(Box::new(et)))
                }
                None => Err("internal error: empty set literal in type hint".into()),
            },
            Expr::MethodCall { recv, .. } => {
                // an enum variant construction (unreleased, B1) has no
                // call_map entry: its receiver is the enum's bare name
                if let Expr::Var { name: rname, .. } = recv.as_ref() {
                    if self.enums.contains_key(rname) {
                        return Ok(Type::Struct(rname.clone()));
                    }
                }
                let node = expr as *const Expr as usize;
                let mname = self
                    .call_map
                    .get(&node)
                    .ok_or_else(|| "internal error: method call has no resolved target in type hint".to_string())?;
                // a dynamic trait dispatch (unreleased, C4 residual): the
                // marker names the trait and method, whose declared return
                // type is the expression's type
                if let Some((_, _, _, ret)) = self.trait_target(mname) {
                    return Ok(ret);
                }
                match self.sigs.get(mname) {
                    Some(sig) => Ok(sig.ret.clone()),
                    None => Err(format!("internal error: unknown method '{mname}' in type hint")),
                }
            }
            Expr::Call { name, args, .. } => {
                let node = expr as *const Expr as usize;
                let eff: &str = self
                    .call_map
                    .get(&node)
                    .map(|s| s.as_str())
                    .unwrap_or(name.as_str());
                // `next(g)` (unreleased, language-gaps C3): `T | None` when the
                // argument is a generator — checked BEFORE the signature table
                // so a user `next(x: int)` cannot hide the builtin
                if eff == "next" && args.len() == 1 {
                    if let Some(a) = args.first() {
                        if let Type::Generator(elem) = self.hint(&a.value)? {
                            return Ok(Type::Opt(elem));
                        }
                    }
                }
                if let Some(sig) = self.sigs.get(eff) {
                    return Ok(sig.ret.clone());
                }
                // indirect call through a local function pointer (v0.40.0)
                if let Some(Type::FnPtr { ret, .. }) = self.locals.get(eff) {
                    return Ok((**ret).clone());
                }
                if let Some(Type::Closure { ret, .. }) = self.locals.get(eff) {
                    return Ok((**ret).clone());
                }
                if self.struct_names.contains(eff) {
                    return Ok(Type::Struct(eff.to_string()));
                }
                if eff == "print" {
                    return Ok(Type::Void);
                }
                if eff == "len" || eff == "dict_has" || eff == "dict_del" {
                    return Ok(if eff == "len" { Type::Int } else { Type::Bool });
                }
                if eff == "set_len" {
                    return Ok(Type::Int);
                }
                if eff == "set_clear" {
                    return Ok(Type::Void);
                }
                if eff == "set_add" || eff == "set_has" || eff == "set_del" {
                    return Ok(Type::Bool);
                }
                // `Any` builtins (unreleased, B1)
                if eff == "any_wrap" {
                    return Ok(Type::Any);
                }
                if eff == "any_tag" || eff == "any_str" {
                    return Ok(Type::Str);
                }
                if eff == "any_int" || eff == "any_bool" {
                    return Ok(Type::Int);
                }
                if eff == "any_float" {
                    return Ok(Type::Float);
                }
                if eff == "set_union" || eff == "set_intersect" || eff == "set_diff" {
                    // the result is the SAME set type as the first argument
                    if let Some(a) = args.first() {
                        return self.hint(&a.value);
                    }
                    return Err(format!("internal error: {eff} without arguments in type hint"));
                }
                if eff == "str" {
                    return Ok(Type::Str);
                }
                if eff == "str_fmt" {
                    return Ok(Type::Str);
                }
                if eff == "to_int" || eff == "to_bits" {
                    return Ok(Type::Int);
                }
                if eff == "to_float" || eff == "from_bits" {
                    return Ok(Type::Float);
                }
                // v0.42.0 builtins
                if eff == "argc" {
                    return Ok(Type::Int);
                }
                if eff == "arg" {
                    return Ok(Type::Str);
                }
                if eff == "assert" || eff == "exit" {
                    return Ok(Type::Void);
                }
                if eff == "target_os" || eff == "as_string" {
                    return Ok(Type::Str);
                }
                if eff == "as_ptr" || eff == "addr_of" || eff == "load_i64" || eff == "load_u8" {
                    return Ok(Type::Int);
                }
                if eff == "load_f64" {
                    return Ok(Type::Float);
                }
                // runtime reflection (unreleased, language-gaps A4): the
                // static result type of every reflection builtin. The checker
                // has already validated the call; this mirrors its answer for
                // bindings, nested calls and `hint`-driven emission.
                let reflect_ret = match eff {
                    "type_of" => Some(Type::TypeInfo),
                    "reflect" | "reflect_unwrap" | "reflect_field" | "reflect_elem" | "reflect_variant_field" => {
                        Some(Type::ReflectValue)
                    }
                    "type_name" | "type_kind" | "field_name" | "field_kind" | "variant_name"
                    | "variant_field_name" | "variant_field_kind" | "get_field_str" | "reflect_kind"
                    | "reflect_str" | "reflect_variant_name" => Some(Type::Str),
                    "field_type" | "variant_field_type" | "elem_type" | "tuple_type" | "fn_param_type"
                    | "fn_ret_type" | "reflect_type" => Some(Type::TypeInfo),
                    "get_field_float" | "reflect_float" => Some(Type::Float),
                    "has_field" | "get_field_bool" | "reflect_bool" | "reflect_is_none" | "reflect_has_field" => {
                        Some(Type::Bool)
                    }
                    "set_field_int" | "set_field_float" | "set_field_bool" | "set_field_str"
                    | "reflect_set_field" => Some(Type::Void),
                    "type_size" | "field_count" | "field_index" | "variant_count" | "variant_arity"
                    | "variant_index" | "array_len" | "tuple_len" | "fn_param_count" | "get_field_int"
                    | "reflect_int" | "reflect_len" | "reflect_variant_index" => Some(Type::Int),
                    _ => None,
                };
                if let Some(t) = reflect_ret {
                    return Ok(t);
                }
                Err(format!("internal error: unknown call '{eff}' in type hint"))
            }
            // an overloaded operator (unreleased, C5) was routed to a method
            // function by the checker; its return type is that function's.
            Expr::Unary { expr: inner, .. } => {
                let node = expr as *const Expr as usize;
                if let Some(mname) = self.call_map.get(&node) {
                    return self
                        .sigs
                        .get(mname)
                        .map(|sig| sig.ret.clone())
                        .ok_or_else(|| format!("internal error: overloaded operator target '{mname}' missing in type hint"));
                }
                self.hint(inner)
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let node = expr as *const Expr as usize;
                if let Some(mname) = self.call_map.get(&node) {
                    return self
                        .sigs
                        .get(mname)
                        .map(|sig| sig.ret.clone())
                        .ok_or_else(|| format!("internal error: overloaded operator target '{mname}' missing in type hint"));
                }
                match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or | BinOp::Is | BinOp::IsNot
                    | BinOp::In | BinOp::NotIn => {
                        Ok(Type::Bool)
                    }
                    _ => self.hint(lhs).or_else(|_| self.hint(rhs)),
                }
            }
            Expr::Index { arr, idx, .. } => match self.hint(arr)? {
                Type::Array { elem, .. } => Ok(*elem),
                Type::Str => Ok(Type::Str),
                Type::Dict(val) => Ok(*val),
                Type::Tuple(elems) => Self::static_tuple_index(idx, elems.len())
                    .map(|n| elems[n].clone())
                    .ok_or_else(|| "internal error: tuple index is not a checked literal in type hint".to_string()),
                other => Err(format!("internal error: cannot index {other} at codegen")),
            },
            Expr::TupleLit { elems, .. } => {
                let mut tys = Vec::with_capacity(elems.len());
                for e in elems {
                    tys.push(self.hint(e)?);
                }
                Ok(Type::Tuple(tys))
            }
            Expr::Slice { base, .. } => match self.hint(base)? {
                Type::Str => Ok(Type::Str),
                other => Err(format!("internal error: cannot slice {other} in type hint")),
            },
            // both branches have the same type (the checker proved it), so
            // either one answers the question
            Expr::IfExp { then_expr, .. } => self.hint(then_expr),
            Expr::Field { obj, name, .. } => match self.hint(obj)? {
                Type::Struct(sname) => self
                    .struct_fields
                    .get(&sname)
                    .and_then(|f| f.iter().find(|(n, _)| n == name))
                    .map(|(_, t)| t.clone())
                    .ok_or_else(|| format!("internal error: field '{name}' in type hint")),
                other => Err(format!("internal error: field access on {other} in type hint")),
            },
            Expr::ArrayLit { elems, .. } => {
                if elems.is_empty() {
                    return Err("internal error: empty array literal in type hint".into());
                }
                // the join, not the first element: `[1, None, 3]` is
                // `[int | None; 3]`, and binding it to a variable used to
                // panic here on the let-binding type-drift assertion
                let elem = Self::array_elem_type(self, elems)?;
                Ok(Type::Array { elem: Box::new(elem), len: elems.len() })
            }
            Expr::ArrayRep { elem, count, .. } => {
                let elem = self.hint(elem)?;
                Ok(Type::Array { elem: Box::new(elem), len: *count })
            }
            Expr::StructLit { name, .. } => Ok(Type::Struct(name.clone())),
            Expr::Comp { dict, key, expr, var, iter, .. } => {
                self.comp_type(*dict, key.as_deref(), expr, var, iter)
            }
        }
    }
}

#[cfg(test)]
mod raise_analysis_tests {
    use super::*;

    fn program(src: &str) -> Program {
        crate::parser::parse(crate::lexer::lex(src, 0).unwrap()).unwrap()
    }

    // Independent, deliberately slow reference for the old least fixpoint.
    fn reference(program: &Program) -> HashSet<String> {
        let scans: Vec<_> = program.funcs.iter().map(|f| (&f.name, scan_fn_body(f))).collect();
        let mut raised = HashSet::new();
        loop {
            let before = raised.len();
            for (name, (direct, calls)) in &scans {
                if *direct || calls.iter().any(|c| raised.contains(c)) {
                    raised.insert((*name).clone());
                }
            }
            if raised.len() == before {
                return raised;
            }
        }
    }

    #[test]
    fn reverse_edges_match_fixpoint_for_cycles_defaults_and_handlers() {
        let p = program(concat!(
            "def leaf() -> int:\n    raise \"bad\"\n",
            "def a() -> int:\n    return b() + leaf() + leaf()\n",
            "def b() -> int:\n    return a()\n",
            "def clean_a() -> int:\n    return clean_b()\n",
            "def clean_b() -> int:\n    return clean_a()\n",
            "def defaulted(x: int = leaf()) -> int:\n    return x\n",
            "def caller() -> int:\n    return defaulted()\n",
            "def caught() -> int:\n    try:\n        return leaf()\n    except as e:\n        return 0\n",
            "def reraised() -> int:\n    try:\n        return leaf()\n    except as e:\n        raise e\n",
            "def main() -> int:\n    return caller()\n",
        ));
        let actual = compute_fn_raises(&p);
        assert_eq!(actual, reference(&p));
        for name in ["leaf", "a", "b", "defaulted", "caller", "reraised", "main"] {
            assert!(actual.contains(name), "missing {name}");
        }
        for name in ["clean_a", "clean_b", "caught"] {
            assert!(!actual.contains(name), "unexpected {name}");
        }
    }

    #[test]
    fn long_raise_chain_is_order_independent_and_iterative() {
        let n = 4096;
        let mut src = String::new();
        for i in 0..n - 1 {
            src.push_str(&format!("def f{i}() -> int:\n    return f{}()\n", i + 1));
        }
        src.push_str(&format!("def f{}() -> int:\n    raise \"end\"\n", n - 1));
        let mut p = program(&src);
        let forward = compute_fn_raises(&p);
        assert_eq!(forward.len(), n);
        p.funcs.reverse();
        assert_eq!(forward, compute_fn_raises(&p));
    }
}

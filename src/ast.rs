//! Aoxn abstract syntax tree.

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    Int,
    Float,
    Bool,
    Str,
    Void,
    /// the type of the `None` literal (v0.40.0)
    None,
    /// `T | None` — a value that may be absent (v0.40.0). Carries a tag at
    /// runtime; `is None` / `is not None` narrow it to `None` or `T`.
    Opt(Box<Type>),
    /// `dict[V]` — a string-keyed map with values of type V (v0.40.0).
    /// Mutating a copy mutates the original: the backing buffers are shared.
    Dict(Box<Type>),
    /// `set[T]` — an insertion-ordered set of comparable values (unreleased,
    /// language-gaps E7). Like `dict[V]` it is a heap handle: a copy shares
    /// the table. The element type is one of int / float / bool / string.
    Set(Box<Type>),
    Array { elem: Box<Type>, len: usize },
    Struct(String),
    /// `(T1, T2, ...)` — a tuple (unreleased). Structural: two spellings are
    /// the same type when their element types match. The C representation is
    /// an anonymous struct (`ax_tuple_<tokens>`), so assignment/param/return
    /// copy by value exactly like a struct and the aggregate sret ABI applies
    /// unchanged. Elements are read by a LITERAL index (`t[0]`); a dynamic
    /// index has no static type and is rejected.
    Tuple(Vec<Type>),
    /// A function type (v0.40.0): the address of a top-level `def`/`extern
    /// def` used as a value, or the type of a variable holding one. Written
    /// `fn(int, string) -> int` in diagnostics — the surface grammar has no
    /// `fn` type annotation yet, so the type is inferred, never spelled.
    FnPtr { ret: Box<Type>, params: Vec<Type> },
    /// `generator[T]` (unreleased, language-gaps C3) — a LAZY generator
    /// handle whose element type is `T`. A function declares it as its return
    /// type and writes `yield e` in its body; calling the function does NOT
    /// run the body — it returns a handle whose state machine is resumed one
    /// value at a time by `for x in g:` or `next(g)`. The C representation
    /// is the uniform heap handle `ax_gen*`, so a generator can be stored in
    /// a variable, passed to a function and returned like any handle type.
    Generator(Box<Type>),
    /// `closure(A, ...) -> R` (unreleased, language-gaps C2) — a callable
    /// VALUE that carries an environment. It is deliberately a different type
    /// from `fn(...) -> ...`: `fn` is a raw C function pointer (one word, no
    /// capture, directly usable as a C callback), while a closure is a
    /// two-word value `{ code, env }`. A named function coerces implicitly to
    /// a closure when one is expected; a non-capturing lambda also coerces to
    /// `fn` because it needs no environment.
    Closure { ret: Box<Type>, params: Vec<Type> },
    /// `ref T` (unreleased, language-gaps A1) — a NON-ESCAPING reference to
    /// one live `T`. It may only be a parameter type or a local binding, so
    /// every reference points into the frame that holds it or into an outer
    /// one — which is what makes it safe without a borrow checker. In a value
    /// position a `ref T` variable READS AND WRITES the object it names; the
    /// reference itself is only visible where `ref e` is spelled. The C
    /// representation is `T*`.
    Ref(Box<Type>),
    /// `Any` (unreleased, language-gaps B1) — a boxed runtime-tagged scalar:
    /// int / float / bool / string. A heap handle (`struct ax_any*`), built
    /// with `any_wrap(x)` and inspected with `any_tag(a)` / `any_int(a)` /
    /// `any_float(a)` / `any_bool(a)` / `any_str(a)`. An `enum` declaration
    /// is represented as `Type::Struct(name)` — the checker keeps a separate
    /// enum table so the two share the type-name space without a new type
    /// node.
    Any,
    /// `TypeInfo` (unreleased, language-gaps A4) — an opaque RUNTIME type
    /// descriptor: a pointer into the static metadata table the compiler
    /// emits for every type a reflection call touches. Produced by
    /// `type_of(value)` and queried with `type_name` / `type_kind` /
    /// `field_count` / `field_name` / `field_kind` / `field_type` / ... .
    /// It is a plain handle value: bindable, passable, comparable with
    /// `==`/`!=`, and storable in arrays/dicts/struct fields.
    TypeInfo,
    /// `ReflectValue` (unreleased, language-gaps A4) — a heap box holding a
    /// COPY of any Aoxn value together with its `TypeInfo`; built with
    /// `reflect(x)` and traversed dynamically with `reflect_field` /
    /// `reflect_elem` / `reflect_variant_field` and the `reflect_*`
    /// accessors. A handle, so copies share the boxed value.
    ReflectValue,
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Int => write!(f, "int"),
            Type::Float => write!(f, "float"),
            Type::Bool => write!(f, "bool"),
            Type::Str => write!(f, "string"),
            Type::Void => write!(f, "void"),
            Type::None => write!(f, "None"),
            Type::Opt(inner) => write!(f, "{inner} | None"),
            Type::Dict(inner) => write!(f, "dict[{inner}]"),
            Type::Set(inner) => write!(f, "set[{inner}]"),
            Type::Array { elem, len } if is_generic_len(*len) => {
                // the compiler does not know the user's spelling here; index
                // 0 keeps the historical `N` so existing diagnostics are
                // byte-identical
                match generic_len_index(*len).unwrap_or(0) {
                    0 => write!(f, "[{elem}; N]"),
                    1 => write!(f, "[{elem}; M]"),
                    i => write!(f, "[{elem}; N{i}]"),
                }
            }
            Type::Array { elem, len } => write!(f, "[{elem}; {len}]"),
            Type::Struct(name) => write!(f, "{name}"),
            Type::Tuple(elems) => {
                write!(f, "(")?;
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{e}")?;
                }
                write!(f, ")")
            }
            Type::FnPtr { ret, params } => {
                write!(f, "fn(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ") -> {ret}")
            }
            Type::Closure { ret, params } => {
                write!(f, "closure(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ") -> {ret}")
            }
            Type::Ref(inner) => write!(f, "ref {inner}"),
            Type::Generator(inner) => write!(f, "generator[{inner}]"),
            Type::Any => write!(f, "Any"),
            Type::TypeInfo => write!(f, "TypeInfo"),
            Type::ReflectValue => write!(f, "ReflectValue"),
        }
    }
}

impl Type {
    /// primitives that `print` accepts
    pub fn is_printable(&self) -> bool {
        matches!(self, Type::Int | Type::Float | Type::Bool | Type::Str)
    }

    pub fn is_compound(&self) -> bool {
        matches!(
            self,
            Type::Array { .. }
                | Type::Struct(_)
                | Type::Tuple(_)
                | Type::Any
                | Type::Generator(_)
                | Type::ReflectValue
                | Type::Closure { .. }
        )
    }
}

/// One parameter of a `lambda` expression (unreleased, language-gaps C2).
/// `ty` is `None` for the Python-style `lambda x, y: ...` spelling, where the
/// parameter types come from the expected `closure(...) -> ...` type; the
/// parenthesised spelling `lambda (x: int, y: int) -> int: ...` can spell
/// them itself and therefore stands alone.
#[derive(Debug, Clone)]
pub struct LambdaParam {
    pub name: String,
    pub ty: Option<Type>,
    pub pos: Pos,
}

/// What the checker learned about one lambda expression, keyed by the
/// expression's AST address. The emitter reads this instead of re-deriving
/// parameter/capture types from scratch (and it carries the expected return
/// widening and the raw-`fn` choice, which are context-dependent).
#[derive(Debug, Clone)]
pub struct ClosureInfo {
    /// the expression's static type: `Type::Closure` normally, or
    /// `Type::FnPtr` for a non-capturing lambda in a `fn(...)` context
    pub ty: Type,
    pub params: Vec<Type>,
    pub ret: Type,
    /// captured locals in name order, with the VALUE type each carries into
    /// the environment (a `ref` variable captures the object it names)
    pub captures: Vec<(String, Type)>,
    /// true when this lambda is emitted as a plain C function pointer
    pub raw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
    /// index into the compilation's file registry (u32::MAX = synthetic)
    pub file: u32,
}

#[derive(Debug)]
pub struct Program {
    pub imports: Vec<ImportDecl>,
    pub structs: Vec<StructDecl>,
    /// `enum` declarations (unreleased, language-gaps B1): tagged unions.
    pub enums: Vec<EnumDecl>,
    /// `trait Name:` interface declarations (unreleased, C4 residual): a list
    /// of method signatures a concrete struct may implement with `impl`.
    pub traits: Vec<TraitDecl>,
    /// `impl Trait for Type:` blocks (unreleased, C4 residual): the contract
    /// link between a trait and a concrete struct. The methods themselves are
    /// ordinary top-level `def Type.name(...)` declarations in `funcs`.
    pub impls: Vec<ImplDecl>,
    pub funcs: Vec<FnDecl>,
    /// CSS assets reached through `import`, bundled at load time and injected
    /// into `funcs` as the `styles()` accessors (see `crate::assets`).
    /// Empty for the string-based entry points, which cannot resolve imports.
    pub assets: crate::assets::AssetSet,
    /// Rust sources reached through `import`, in first-reached order. Their
    /// `#[no_mangle] extern "C"` functions are already synthesized into
    /// `funcs` as externs; this list is what the BUILD step hands to rustc
    /// (see `crate::rust`). Check/c/symbols never need rustc.
    pub rust_sources: Vec<std::path::PathBuf>,
}

/// `enum Shape:` — a tagged union (unreleased, language-gaps B1). Every
/// variant has a name and zero or more fields (declared like struct fields);
/// the value is a HEAP HANDLE whose tag says which variant it holds, so an
/// enum may contain itself (directly or through another variant) without
/// infinite size.
#[derive(Debug)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<EnumVariant>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<Param>,
    pub pos: Pos,
}

/// `trait Shape:` — an interface declaration (unreleased, C4 residual).
///
/// Each indented line is a method SIGNATURE with no body:
///
/// ```Aoxn
/// trait Shape:
///     def area(self: Shape) -> float
///     def name(self: Shape) -> string
/// ```
///
/// The first parameter is the receiver and its type must name the trait
/// itself; the remaining parameters and the return type are the contract an
/// `impl Shape for T:` must match exactly. Methods are ordered: the order is
/// the runtime vtable slot order. A trait with no methods is rejected (there
/// would be nothing to dispatch on).
#[derive(Debug)]
pub struct TraitDecl {
    pub name: String,
    /// the signatures, in declaration order (a `FnDecl` with an empty body,
    /// no type parameters and no constraints)
    pub methods: Vec<FnDecl>,
    pub pos: Pos,
}

/// `impl Shape for Circle:` — one concrete struct's implementation of a trait
/// (unreleased, C4 residual).
///
/// The parser lowers each method in the block to an ordinary top-level
/// `def Circle.area(self: Circle, ...)` in `Program.funcs`, so calling a
/// method on a concrete value is the same C4 resolution it always was. This
/// node records the contract: which trait, which type, which method names.
/// The checker validates it (every trait method with a matching signature,
/// no duplicates, no extras) and codegen reads it to emit the vtable and the
/// boxing constructor used by dynamic dispatch on a trait-typed value.
#[derive(Debug)]
pub struct ImplDecl {
    pub trait_name: String,
    pub type_name: String,
    /// the bare method names the block declares, in source order
    pub methods: Vec<(String, Pos)>,
    pub pos: Pos,
}

/// One arm of a `match` (unreleased, language-gaps B1): `case Variant(a, b):`
/// destructures the scrutinee into fresh local names `a` and `b` (positional,
/// matching the variant's fields in declaration order).
#[derive(Debug, Clone)]
pub struct MatchArm {
    /// the variant this arm matches
    pub variant: String,
    /// the names to bind (empty when the variant has no fields)
    pub bindings: Vec<String>,
    pub body: Block,
    pub pos: Pos,
}

#[derive(Debug)]
pub struct ImportDecl {
    pub path: String,
    pub kind: ImportKind,
    /// the specifier was written in quotes (`"stdlib/net/json"`). A BARE
    /// Python-style specifier additionally probes the importing file's own
    /// directory, which is how `import util` finds the `util.ax` next to it;
    /// the quoted spelling keeps the package/stdlib resolution it has always
    /// had, untouched (v0.43.0).
    pub path_quoted: bool,
    pub pos: Pos,
}

/// What an import brings into the importing module (v0.43.0).
///
/// The Python spellings and the Aoxn-native ones lower to the same three
/// shapes, so a program written either way resolves identically:
///
/// | source                     | shape                       |
/// |----------------------------|-----------------------------|
/// | `from p import *`          | `Star`                      |
/// | `import * from "p"`        | `Star`                      |
/// | `import "p"`               | `Star` (revived in v0.43.0) |
/// | `from p import a, b as c`  | `Names`                     |
/// | `import { a, b } from "p"` | `Names`                     |
/// | `import d from "p"`        | `Names([d])`                |
/// | `import p` / `import p as q` | `Module`                  |
#[derive(Debug, Clone)]
pub enum ImportKind {
    /// every top-level name of the module, bound unqualified
    Star,
    /// only the listed names, each optionally renamed
    Names(Vec<ImportedName>),
    /// the module itself, reachable as `alias.member` (or `path.member` when
    /// unaliased). The binding is a namespace, not a value: using it as one is
    /// an error, exactly like a struct with no runtime representation.
    Module { alias: Option<String> },
}

#[derive(Debug, Clone)]
pub struct ImportedName {
    /// the name as the exporting module spells it
    pub name: String,
    /// the name it is bound to locally, when `as` renamed it
    pub alias: Option<String>,
}

impl ImportedName {
    /// the spelling the importing module uses.
    pub fn local(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// sentinel array length inside a generic declaration: `[T; N]` parses to
/// `GENERIC_LEN - idx`, where `idx` is the 0-based position of the length
/// parameter in the function's `len_params` (so the FIRST length parameter is
/// exactly `GENERIC_LEN`, the historical single-parameter value, and every
/// single-length generic keeps its existing sentinel, mangled instance name
/// and emitted C). The monomorphizer substitutes the concrete length per
/// instance.
pub const GENERIC_LEN: usize = usize::MAX;

/// how many array length parameters one generic function may declare
/// (unreleased, language-gaps B5). Bounded so the sentinel range below can
/// never collide with a real array length.
pub const MAX_LEN_PARAMS: usize = 16;

/// the sentinel for the `idx`-th length parameter (`idx` < MAX_LEN_PARAMS)
pub fn generic_len(idx: usize) -> usize {
    GENERIC_LEN - idx
}

/// is this `Array.len` a generic length parameter sentinel?
pub fn is_generic_len(len: usize) -> bool {
    len > GENERIC_LEN - MAX_LEN_PARAMS
}

/// the 0-based length-parameter index a generic sentinel stands for
pub fn generic_len_index(len: usize) -> Option<usize> {
    if is_generic_len(len) {
        Some(GENERIC_LEN - len)
    } else {
        None
    }
}

#[derive(Debug)]
pub struct StructDecl {
    pub name: String,
    pub fields: Vec<Param>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub name: String,
    /// type/length parameters: `def sort[T, N](arr: [T; N]) -> [T; N]`
    /// (empty for concrete functions; monomorphized at call sites)
    pub type_params: Vec<String>,
    /// array length parameters, in order of first appearance in the
    /// signature (`def zip[T, N, M](a: [T; N], b: [T; M])`). Each is usable
    /// as a compile-time `int` constant in the body; empty for concrete
    /// functions (unreleased, language-gaps B5: more than one is allowed).
    pub len_params: Vec<String>,
    /// `where T: Ord, U: Eq` (unreleased, language-gaps B5): operator
    /// capabilities a type parameter must have. Checked against the concrete
    /// type at every instantiation; names are `Eq` `Ord` `Add` `Sub` `Mul`
    /// `Div` `Mod` `Neg` `Print`.
    pub constraints: Vec<(String, String)>,
    pub params: Vec<Param>,
    pub ret: Type,
    pub body: Block,
    /// `extern def`: declared, body provided by the C runtime
    pub is_extern: bool,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub pos: Pos,
    /// `def f(x: int = 3)` (v0.51.0). The default is MATERIALIZED BY THE CALLER:
    /// the C signature keeps every parameter, so a program that spells no
    /// default emits byte-identical C. `None` on struct fields and on every
    /// parameter that has none.
    pub default: Option<Box<Expr>>,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
}

#[derive(Debug, Clone)]
pub enum ForIter {
    /// `range(start, end, step)` — 1..3 int args
    Range(Vec<Expr>),
    /// iterate array elements (each copied into the loop variable)
    Array(Expr),
    /// iterate a dict's KEYS in insertion order (v0.40.0)
    Dict(Expr),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    /// `x = e` (inferred) or `x: t = e` (annotated). First use declares the
    /// variable; subsequent uses are re-assignments with the same type.
    Let {
        name: String,
        ty: Option<Type>,
        expr: Expr,
        pos: Pos,
    },
    /// assignment to a compound lvalue: `a[i] = e` / `p.f = e`
    Assign {
        target: Expr,
        expr: Expr,
        pos: Pos,
    },
    /// `a, b = e` — destructure a tuple into fresh bindings (unreleased).
    /// Targets are plain names that must not already be declared; the arity
    /// must match the tuple's.
    MultiLet {
        names: Vec<String>,
        expr: Expr,
        pos: Pos,
    },
    If {
        cond: Expr,
        then_block: Block,
        else_block: Option<Block>,
        pos: Pos,
    },
    While {
        cond: Expr,
        body: Block,
        pos: Pos,
    },
    For {
        var: String,
        iter: ForIter,
        body: Block,
        pos: Pos,
    },
    Break {
        pos: Pos,
    },
    Continue {
        pos: Pos,
    },
    Return {
        expr: Option<Expr>,
        pos: Pos,
    },
    /// `raise <string>` (v0.40.0): store the message in the error slot and
    /// unwind to the nearest enclosing `try` handler, or out of the function
    Raise {
        expr: Expr,
        pos: Pos,
    },
    /// `try: ... except as e: ...` (v0.40.0). One catch-all handler; the
    /// binding (when spelled) is a `string` holding the raised message.
    Try {
        body: Block,
        err_name: Option<String>,
        handler: Block,
        pos: Pos,
    },
    Pass,
    ExprStmt {
        expr: Expr,
    },
    /// `with <expr> as <name>: ...` (unreleased, language-gaps C6) — a
    /// contextual-resource statement with a DETERMINISTIC release. The
    /// resource was declared by `def Type.close(self: Type)` (or
    /// `def Type.close(self: ref Type)`), which is called when the body
    /// completes, returns, raises, or breaks/continues out of an enclosing
    /// loop. The release call is emitted at EVERY exit path, and a raise in
    /// the body still propagates after the release runs. `name` is a fresh
    /// local bound to the resource expression's value for the body.
    With {
        expr: Expr,
        name: String,
        body: Block,
        pos: Pos,
    },
    /// `yield <expr>` (unreleased, language-gaps C3) — emit one value from a
    /// GENERATOR function and suspend until the consumer asks for the next
    /// one. Only legal in a function whose return type is `generator[T]` and
    /// whose body contains at least one `yield`; there the expression must be
    /// assignable to `T` (the checker names both types on a mismatch) and
    /// reaching the end of the body (or a bare `return`) ends the iteration.
    Yield {
        expr: Expr,
        pos: Pos,
    },
    /// `match <scrutinee>:` with `case Variant(binding, ...):` arms
    /// (unreleased, language-gaps B1). The scrutinee must have an `enum`
    /// type; each arm must name one of its variants with exactly as many
    /// bindings as the variant has fields. Arms are checked in order; the
    /// `match` must be EXHAUSTIVE (every variant covered) or the checker
    /// rejects it — which is what makes the value-model total.
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
        pos: Pos,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// `**` — power (v0.51.0). Two ints give an int (exponentiation by
    /// squaring, exponent < 0 yields 0), two floats give a float.
    Pow,
    Div,
    Mod,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    /// `is` / `is not` (v0.40.0) — identity against `None`, which also drives
    /// the nullable narrowing. Outside `None` comparisons they mean `==`/`!=`.
    Is,
    IsNot,
    /// `in` / `not in` (v0.51.2) — membership: an element of an array, a
    /// substring, or a dict key. Spelled `x in c` / `x not in c`.
    In,
    NotIn,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

impl BinOp {
    /// The operator-method protocol name (unreleased, language-gaps C5): a
    /// struct `T` opts a binary operator in by declaring a method
    /// `def T.op_<name>(self: T, other: ...) -> ...`. `None` for the forms
    /// that are not overloadable (`is`, `in`, `and`, `or` stay builtin).
    pub fn overload_method(self) -> Option<&'static str> {
        Some(match self {
            BinOp::Add => "op_add",
            BinOp::Sub => "op_sub",
            BinOp::Mul => "op_mul",
            BinOp::Div => "op_div",
            BinOp::Mod => "op_mod",
            BinOp::Pow => "op_pow",
            BinOp::Shl => "op_shl",
            BinOp::Shr => "op_shr",
            BinOp::BitAnd => "op_and",
            BinOp::BitOr => "op_or",
            BinOp::BitXor => "op_xor",
            BinOp::Eq => "op_eq",
            BinOp::Ne => "op_ne",
            BinOp::Lt => "op_lt",
            BinOp::Le => "op_le",
            BinOp::Gt => "op_gt",
            BinOp::Ge => "op_ge",
            BinOp::Is | BinOp::IsNot | BinOp::In | BinOp::NotIn | BinOp::And | BinOp::Or => return None,
        })
    }
}

impl UnOp {
    pub fn overload_method(self) -> Option<&'static str> {
        Some(match self {
            UnOp::Neg => "op_neg",
            UnOp::BitNot => "op_invert",
            UnOp::Not => "op_not",
        })
    }
}

#[derive(Debug, Clone)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64, Pos),
    Float(f64, Pos),
    Str(String, Pos),
    Bool(bool, Pos),
    /// the `None` literal (v0.40.0)
    NoneLit(Pos),
    Var { name: String, pos: Pos },
    Call { name: String, args: Vec<Arg>, pos: Pos, lit_id: usize },
    /// `recv.name(args)` — a METHOD CALL (unreleased, language-gaps C4).
    /// Methods are top-level `def Type.name(self: Type, ...)` declarations
    /// stored under the dotted name `Type.name`; the receiver expression's
    /// type picks the method at check time. `recv` may be any expression
    /// (a variable, a field path, an index, or another call result).
    MethodCall { recv: Box<Expr>, name: String, args: Vec<Arg>, pos: Pos, lit_id: usize },
    Unary { op: UnOp, expr: Box<Expr>, pos: Pos },
    Binary { op: BinOp, lhs: Box<Expr>, rhs: Box<Expr>, pos: Pos },
    Index { arr: Box<Expr>, idx: Box<Expr>, pos: Pos },
    /// `s[a:b]` — a slice of a STRING (v0.51.2). Only strings are sliceable:
    /// an Aoxn array is `[T; N]` with the length in its TYPE, so a slice of
    /// one would have no type to return (and needs none — `b = a` already
    /// copies, which is why this is not the list-slicing people expect).
    /// `from`/`to` are `None` where the end is left open (`s[:3]`, `s[2:]`,
    /// `s[:]`). Byte indices, negative counting from the end, clamped.
    Slice { base: Box<Expr>, from: Option<Box<Expr>>, to: Option<Box<Expr>>, pos: Pos },
    /// `then if cond else other` (v0.51.0) — Python's conditional
    /// expression. Lowest precedence of any operator form; the `else` branch
    /// is a full expression, so it nests to the right.
    IfExp { then_expr: Box<Expr>, cond: Box<Expr>, else_expr: Box<Expr>, pos: Pos },
    Field { obj: Box<Expr>, name: String, pos: Pos },
    ArrayLit { elems: Vec<Expr>, lit_id: usize, pos: Pos },
    /// `[elem] * N` — single-element array replication (Python-style)
    ArrayRep { elem: Box<Expr>, count: usize, lit_id: usize, pos: Pos },
    /// `{"k": v, ...}` — a dict literal (v0.40.0). Keys must be strings.
    DictLit { entries: Vec<(Expr, Expr)>, lit_id: usize, pos: Pos },
    /// `{a, b, c}` — a set literal (unreleased, language-gaps E7). `{}` is
    /// the empty dict literal, so an empty set needs an annotation
    /// (`s: set[int] = {}`), exactly like the empty dict.
    SetLit { elems: Vec<Expr>, lit_id: usize, pos: Pos },
    StructLit { name: String, fields: Vec<(String, Expr)>, lit_id: usize, pos: Pos },
    /// explicit scalar conversion (int <-> float) — the TS front end lowers
    /// `as`/numeric-tower promotions here; the Aoxn surface syntax never
    /// produces it, so the self-hosted compiler never sees this node
    Cast { expr: Box<Expr>, to: Type, pos: Pos },
    /// `sizeof(T)` (unreleased) — the byte size of a TYPE's C representation,
    /// a compile-time `int`. The argument is a type, not an expression, so
    /// the parser gives it its own node instead of a Call.
    SizeOf { ty: Type, pos: Pos },
    /// `(a, b, ...)` — a tuple value (unreleased). At least two elements; a
    /// one-element parenthesised expression stays a plain expression. The
    /// type is structural (`Type::Tuple`), so no name is ever written.
    TupleLit { elems: Vec<Expr>, pos: Pos },
    /// `[elem for v in src]` or `{key: value for v in src [if cond]}` — a
    /// comprehension (unreleased). A list comprehension's length is part of
    /// its TYPE, so it iterates a fixed array and takes no filter; a dict
    /// comprehension is a heap handle and may iterate an array, a dict (its
    /// keys, insertion order) or a string (its bytes), optionally filtered.
    Comp {
        /// `{...}` rather than `[...]`
        dict: bool,
        /// the dict KEY expression (dict form only); must be a string
        key: Option<Box<Expr>>,
        /// the element (list form) / value (dict form) expression
        expr: Box<Expr>,
        /// the loop variable, bound inside the comprehension only
        var: String,
        /// the source: an array (both forms), a dict or a string (dict form)
        iter: Box<Expr>,
        /// `if cond` — the optional filter (dict form only)
        cond: Option<Box<Expr>>,
        pos: Pos,
    },
    /// `ref x` (unreleased, language-gaps A1) — the address of a live
    /// lvalue, typed `ref T`. It has exactly two legal positions: a `ref`
    /// parameter's argument (`bump(ref p)`) and the right side of a
    /// reference binding (`r = ref p`). Anywhere else it is a type error,
    /// which is the whole escape plan: a reference cannot be returned,
    /// stored in a field or an array, put in a dict or handed to a function
    /// pointer, so it never outlives the object it names.
    RefOf { expr: Box<Expr>, pos: Pos },
    /// `lambda x, y: expr` or `lambda (x: int, y: int) -> int: expr`
    /// (unreleased, language-gaps C2) — an anonymous function value that
    /// captures the free locals it reads BY VALUE. It is an expression, so
    /// its body is one expression (use a named `def` for multi-statement
    /// bodies).
    Lambda {
        params: Vec<LambdaParam>,
        ret: Option<Type>,
        body: Box<Expr>,
        pos: Pos,
    },
}

impl Expr {
    pub fn pos(&self) -> Pos {
        match self {
            Expr::Int(_, p) | Expr::Float(_, p) | Expr::Str(_, p) | Expr::Bool(_, p) => *p,
            Expr::NoneLit(p) => *p,
            Expr::Var { pos, .. }
            | Expr::Call { pos, .. }
            | Expr::MethodCall { pos, .. }
            | Expr::Unary { pos, .. }
            | Expr::Binary { pos, .. }
            | Expr::Index { pos, .. }
            | Expr::Slice { pos, .. }
            | Expr::IfExp { pos, .. }
            | Expr::Field { pos, .. }
            | Expr::ArrayLit { pos, .. }
            | Expr::ArrayRep { pos, .. }
            | Expr::DictLit { pos, .. }
            | Expr::SetLit { pos, .. }
            | Expr::StructLit { pos, .. }
            | Expr::Cast { pos, .. }
            | Expr::SizeOf { pos, .. }
            | Expr::TupleLit { pos, .. }
            | Expr::Comp { pos, .. }
            | Expr::RefOf { pos, .. }
            | Expr::Lambda { pos, .. } => *pos,
        }
    }

    /// A valid assignment target: variable, index, or field access.
    pub fn is_lvalue(&self) -> bool {
        matches!(self, Expr::Var { .. } | Expr::Index { .. } | Expr::Field { .. })
    }
}
/// First `yield` in a block (depth-first, source order). This is what makes a
/// function a GENERATOR: a function returning `generator[T]` *with* a `yield`
/// anywhere in its body is lowered to a resumable state machine, while one
/// without a `yield` is an ordinary function that returns a generator handle
/// (`return other_generator()` — a factory). Shared by the checker and the
/// emitter so the two can never disagree about which functions are generators.
pub fn block_first_yield(block: &Block) -> Option<Pos> {
    for stmt in &block.stmts {
        let hit = match stmt {
            Stmt::Yield { pos, .. } => Some(*pos),
            Stmt::If { then_block, else_block, .. } => {
                block_first_yield(then_block).or_else(|| else_block.as_ref().and_then(block_first_yield))
            }
            Stmt::While { body, .. } => block_first_yield(body),
            Stmt::For { body, .. } => block_first_yield(body),
            Stmt::Try { body, handler, .. } => block_first_yield(body).or_else(|| block_first_yield(handler)),
            Stmt::With { body, .. } => block_first_yield(body),
            Stmt::Match { arms, .. } => arms.iter().find_map(|a| block_first_yield(&a.body)),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// Is `f` a GENERATOR function? Its declared return type is `generator[T]`
/// AND its body contains a `yield`. A function returning `generator[T]` with
/// no `yield` is an ordinary function (a factory: `def wrap(...) ->
/// generator[int]: return count(...)`).
pub fn fn_is_generator(f: &FnDecl) -> bool {
    matches!(f.ret, Type::Generator(_)) && block_first_yield(&f.body).is_some()
}

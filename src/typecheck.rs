//! Aoxn type checker: strict, no implicit conversions, deterministic errors.
//! Generic functions are monomorphized at call sites: arguments are unified
//! against the declared param types (T / length N), a concrete instance is
//! cloned+substituted, queued for checking, and codegen receives the instance.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::ast::*;
use crate::hashing::FastBuild;
use crate::Diag;

/// resolved struct layout: ordered fields plus an O(1) name index (large
/// 40-field state structs make the linear scans measurable)
#[derive(Debug, Clone)]
pub struct StructInfo {
    pub fields: Vec<(String, Type)>,
    index: HashMap<String, usize, FastBuild>,
}

impl StructInfo {
    pub fn new(fields: Vec<(String, Type)>) -> Self {
        let index = fields
            .iter()
            .enumerate()
            .map(|(i, (n, _))| (n.clone(), i))
            .collect();
        Self { fields, index }
    }

    pub fn field_type(&self, name: &str) -> Option<&Type> {
        self.index.get(name).map(|&i| &self.fields[i].1)
    }
}

pub type StructTable = HashMap<String, StructInfo, FastBuild>;

/// one `enum` declaration's resolved shape (unreleased, language-gaps B1):
/// the variant names in declaration order, each with its positional fields.
/// An enum's TYPE is `Type::Struct(name)`, and this table is what tells the
/// checker that a `Type::Struct` name is a tagged union rather than a plain
/// struct (so `Shape.Circle(1.5)` constructs a variant and `match` can
/// exhaust over the variants).
#[derive(Debug, Clone)]
pub struct EnumInfo {
    pub variants: Vec<(String, Vec<(String, Type)>)>,
}

impl EnumInfo {
    pub fn variant(&self, name: &str) -> Option<&(String, Vec<(String, Type)>)> {
        self.variants.iter().find(|(n, _)| n == name)
    }
}

pub type EnumTable = HashMap<String, EnumInfo, FastBuild>;

/// one method of a `trait` declaration (unreleased, C4 residual): the
/// signature after the receiver. The receiver is always the trait itself, so
/// it is not repeated here — `params` are the explicit arguments in order.
#[derive(Debug, Clone)]
pub struct TraitMethod {
    pub name: String,
    /// explicit parameters after the receiver: (name, type)
    pub params: Vec<(String, Type)>,
    pub ret: Type,
    pub pos: Pos,
}

/// one `trait` declaration's resolved contract (unreleased, C4 residual).
#[derive(Debug, Clone)]
pub struct TraitInfo {
    pub methods: Vec<TraitMethod>,
}

pub type TraitTable = HashMap<String, TraitInfo, FastBuild>;

/// validated `(trait, struct)` implementation pairs (unreleased, C4
/// residual). A trait is implemented at most once per struct; this set is
/// what `assignable` and the `where T: Trait` constraint consult.
pub type ImplSet = HashSet<(String, String), FastBuild>;

/// is a trait type a structural (compound) value for `==`? A trait value is
/// an opaque handle; comparing handles is not equality of what they hold, so
/// like a struct it refuses `==` without an operator protocol.
fn is_trait_type(t: &Type, traits: &TraitTable) -> Option<String> {
    match t {
        Type::Struct(n) if traits.contains_key(n) => Some(n.clone()),
        _ => None,
    }
}

/// internal maps keyed by short identifiers use the fast hasher
/// (see hashing.rs); their iteration order is never observable
type SigMap = HashMap<String, FnSig, FastBuild>;
type GenMap = HashMap<String, FnDecl, FastBuild>;
type Scopes = HashMap<String, Type, FastBuild>;

#[derive(Debug, Clone)]
pub struct FnSig {
    pub params: Vec<Type>,
    pub ret: Type,
    /// how many parameters have NO default (v0.51.0). A call passes between
    /// `required` and `params.len()` arguments; the missing tail is filled in
    /// at the call site, which is why the C signature is unchanged.
    pub required: usize,
}

/// mutable checking context shared by the recursive walkers
pub struct Tc<'a> {
    pub sigs: SigMap,
    pub structs: &'a StructTable,
    /// `enum` declarations (unreleased, language-gaps B1): name -> variants.
    /// An enum's type is `Type::Struct(name)`; this table distinguishes it.
    pub enums: &'a EnumTable,
    /// `trait` declarations (unreleased, C4 residual): a trait shares the
    /// type-name space, so a trait-typed value is `Type::Struct(trait)` too.
    /// This table is what tells the checker that name is an interface (so a
    /// method call on it dispatches dynamically) rather than a struct.
    pub traits: &'a TraitTable,
    /// validated `(trait, struct)` implementations: the widening table for
    /// `concrete -> trait` and the `where T: Trait` constraint check.
    pub impls: &'a ImplSet,
    pub generics: &'a GenMap,
    /// file whose function body is currently being checked
    pub cur_file: u32,
    /// AST node address of a generic call -> mangled instance name
    pub call_map: HashMap<usize, String>,
    /// variables currently narrowed by `is None` (v0.40.0): name -> the
    /// DECLARED (nullable) type, kept so an assignment inside the branch can
    /// re-narrow (or unwind) the view against the real slot type
    narrowed: HashMap<String, Type>,
    /// instances pending body checking (FIFO: instance order must match the
    /// order codegen emits, so a VecDeque, never a `Vec::remove(0)`)
    queue: VecDeque<FnDecl>,
    /// instance names already created (dedup)
    done: HashSet<String>,
    /// checked instances, emitted by the codegen stage — these are the same
    /// objects that pass 4 checked, so their node addresses match call_map
    instances: Vec<FnDecl>,
    /// AOXN_TC_TRACE, read once per compile (not per function)
    trace: bool,
    /// locals bound in the function being checked — `x = e` first bindings and
    /// annotated `x: T = e`. Loop variables and parameters are deliberately
    /// NOT collected: `for _ in range(n)` is a legitimate way to count.
    local_decls: Vec<(String, usize, usize)>,
    /// locals READ somewhere in the function being checked (W001)
    local_reads: HashSet<String>,
    /// reference bindings that are DEFINITELY BOUND at the statement being
    /// checked (unreleased, language-gaps A1): every `ref` parameter plus
    /// each `r = ref x` that every path to this point has executed.
    /// Bindings are function-scoped and nothing else tracks initialisation,
    /// so `scopes` alone would accept a reference declared inside an `if` and
    /// written through after it — an uninitialised pointer. Branches are
    /// checked on saved copies of this set and intersected afterwards; a
    /// loop or `try` body keeps nothing it binds.
    ref_bound: HashSet<String, FastBuild>,
    /// is the function being checked a GENERATOR (unreleased, language-gaps
    /// C3)? Set once per body from the return type + the presence of a
    /// `yield`; `return` and `yield` rules read it.
    cur_is_generator: bool,
    /// AST node addresses the emitter must treat as raising because a
    /// GENERATOR runs there: `Stmt::For` nodes iterating a generator (its
    /// step may raise) and `next(g)` calls. Keyed by address, like call_map.
    gen_sites: HashSet<usize>,
    /// lambda expression -> its checked signature and capture list
    closure_info: HashMap<usize, ClosureInfo>,
    /// `todo("message")` typed-hole call nodes -> the expected type the hole
    /// checks against (keyed by AST address like call_map; consumed by codegen)
    hole_types: HashMap<usize, Type>,
    /// > 0 while checking a lambda body (unreleased, C2): `ref` is refused
    /// there because captures are copies, so a reference would name the
    /// thunk's private copy rather than the caller's object.
    lambda_depth: usize,
}

pub struct CheckOutput {
    pub structs: StructTable,
    pub enums: EnumTable,
    pub sigs: SigMap,
    pub instances: Vec<FnDecl>,
    pub call_map: HashMap<usize, String>,
    /// generator consumption sites (For statements and `next` calls) whose
    /// step function may raise (unreleased, language-gaps C3)
    pub gen_sites: HashSet<usize>,
    /// per-lambda-expression facts (unreleased, language-gaps C2): parameter
    /// and capture types, plus whether the site emits a raw `fn` or a closure.
    /// Keyed by the checked AST node's address, the same way `call_map` is.
    pub closure_info: HashMap<usize, ClosureInfo>,
    /// typed-hole calls -> their expected type (W002 sites)
    pub hole_types: HashMap<usize, Type>,
}

pub fn check(program: &Program) -> Result<CheckOutput, Diag> {
    // a fresh compile owns the warning channel (warnings cannot ride the
    // `Result`, so they are collected thread-locally and drained by the caller)
    crate::clear_warnings();
    // Trait names are validated first (duplicate / reserved capability), then
    // reserved in the struct table by `collect_structs_with_enums` BEFORE the
    // field pass — a struct field, an enum variant field and every signature
    // may then name a trait like any other type (unreleased, C4 residual).
    check_trait_names(&program.traits)?;
    let structs = collect_structs_with_enums(&program.structs, &program.enums, &program.traits)?;
    let traits = collect_traits(&program.traits, &structs)?;
    let enums = collect_enums(&program.enums, &structs)?;
    // structural impl errors first: a duplicate impl must read as a duplicate
    // IMPL, not as a duplicate `<Type>.<method>` function from pass 1, and an
    // unknown impl target must name the target rather than its first use
    check_impl_targets(&program.impls, &traits, &structs, &enums)?;
    let mut sigs: SigMap = HashMap::default();
    let mut generics: GenMap = HashMap::default();

    // pass 1: concrete functions (signatures first, enables mutual recursion)
    for f in &program.funcs {
        if !f.type_params.is_empty() {
            if f.name == "main" {
                return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_004",  "'main' cannot be generic"));
            }
            continue;
        }
        if f.is_extern && f.name == "main" {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_004",  "'main' cannot be declared extern"));
        }
        // `main` is the one function whose signature the runtime fixes. Before
        // v0.42.0 a parameterized `main` passed this pass and then died inside
        // clang ("too few arguments to function call") as an `internal` error,
        // which blamed the compiler for a source-level mistake.
        if f.name == "main" {
            if !f.params.is_empty() {
                return Err(Diag::at(
                    "type",
                    f.pos.file,
                    f.pos.line,
                    f.pos.col,
                    "E_TYPE_004",
                    "'main' cannot take parameters; read the command line with argc() / arg(i)",
                ));
            }
            // The return-type rule is an Aoxn rule. The TS front end lowers
            // `function main(): number` to a float-returning main (number is
            // f64 there) and discards the value, which is its own contract —
            // so it is exempt rather than forced to rewrite every TS sample.
            let from_ts = {
                let name = crate::files::name(f.pos.file).to_ascii_lowercase();
                name.ends_with(".ts") || name.ends_with(".tsx")
            };
            if !from_ts && !matches!(f.ret, Type::Int | Type::Void) {
                return Err(Diag::at(
                    "type",
                    f.pos.file,
                    f.pos.line,
                    f.pos.col,
                    "E_TYPE_004",
                    format!("'main' must return int (the exit code) or void, found {}", f.ret),
                ));
            }
        }
        if sigs.contains_key(&f.name) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("function '{}' is defined more than once", f.name)));
        }
        if traits.contains_key(&f.name) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("'{}' is already defined as a trait", f.name)));
        }
        if structs.contains_key(&f.name) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("'{}' is already defined as a struct", f.name)));
        }
        for (i, p) in f.params.iter().enumerate() {
            if f.params[..i].iter().any(|q| q.name == p.name) {
                return Err(Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_001",  format!("duplicate parameter '{}' in function '{}'", p.name, f.name)));
            }
            resolve_ty(&p.ty, &structs).map_err(|m| Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_003",  m))?;
            if p.ty == Type::Void {
                return Err(Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_002",  format!("parameter '{}' cannot have type void", p.name)));
            }
            // A `ref` parameter is bound to the CALLER's object (unreleased,
            // language-gaps A1). A default would have to be the address of
            // some object, and there is none to name at a call that omits the
            // argument — so there is no value a default could honestly have.
            if matches!(p.ty, Type::Ref(_)) && p.default.is_some() {
                return Err(Diag::at(
                    "type",
                    p.pos.file,
                    p.pos.line,
                    p.pos.col,
                    "E_TYPE_006",
                    format!("parameter '{}' is a reference and cannot have a default value: every call must name the object it refers to", p.name),
                ));
            }
            // an `extern def` is a C declaration. A `fn(...) -> ...`
            // parameter is a REAL C function pointer now (unreleased gaps
            // batch): the C prototype spells it with the parenthesised
            // declarator and a call passes the function's address, so a C
            // API that takes a callback (qsort, a Win32 handler, libcurl's
            // write callback) needs no `to_int` cast. The old escape hatch
            // (pass the address as an `int`) still works.
            if f.is_extern {
                // A `ref` parameter is an Aoxn calling convention (unreleased,
                // A1): the CALLER is forced to spell `ref x`. A C function
                // has no such rule, and a C out-parameter has whatever width
                // its declaration says (Aoxn `int` is 64 bits; most Win32 and
                // CRT out-parameters are not), so `ref int` would be a
                // promise about bytes the C side does not make. The existing
                // crossing is the honest one: a raw address as an `int`.
                if let Type::Ref(_) = p.ty {
                    return Err(Diag::at(
                        "type",
                        p.pos.file,
                        p.pos.line,
                        p.pos.col,
                        "E_TYPE_004",
                        format!(
                            "extern function '{}' cannot take a reference parameter: a C out-parameter has the width of its own declaration (Aoxn int is 64 bits) — pass a raw address as an int (addr_of(x)) and read it with load_i64",
                            f.name
                        ),
                    ));
                }
                // an extern is a C declaration, so there is no Aoxn call site
                // that could supply a default — and the C prototype would be
                // a lie about a symbol the C library owns
                if p.default.is_some() {
                    return Err(Diag::at(
                        "type",
                        p.pos.file,
                        p.pos.line,
                        p.pos.col,
                        "E_TYPE_004",
                        format!("extern function '{}' cannot have a default parameter value", f.name),
                    ));
                }
            }
        }
        if contains_ref(&f.ret) {
            return Err(Diag::at(
                "type",
                f.pos.file,
                f.pos.line,
                f.pos.col,
                "E_TYPE_006",
                format!("function '{}' cannot return a reference: a reference never outlives the object it names, so it cannot leave through a return value", f.name),
            ));
        }
        resolve_ty(&f.ret, &structs).map_err(|m| Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_003",  m))?;
        // Python's rule, enforced because the alternative is a hole: a
        // defaulted parameter must be followed only by defaulted ones, so
        // "which argument am I?" has exactly one answer.
        let mut seen_default: Option<&Param> = None;
        for p in &f.params {
            if p.default.is_some() {
                seen_default = Some(p);
            } else if let Some(d) = seen_default {
                return Err(Diag::at(
                    "type",
                    p.pos.file,
                    p.pos.line,
                    p.pos.col,
                    "E_TYPE_004",
                    format!("parameter '{}' has no default value but follows '{}', which does", p.name, d.name),
                ));
            }
        }
        if has_generic_len(&f.ret) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_007",  "array length parameters are only valid inside generic functions"));
        }
        for p in &f.params {
            if has_generic_len(&p.ty) {
                return Err(Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_007",  "array length parameters are only valid inside generic functions"));
            }
        }
        sigs.insert(
            f.name.clone(),
            FnSig {
                params: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: f.ret.clone(),
                required: required_arity(&f.params),
            },
        );
    }

    // pass 2: generic declarations (no body checking until instantiation)
    for f in &program.funcs {
        if f.type_params.is_empty() {
            continue;
        }
        if f.is_extern {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_007",  "extern functions cannot be generic"));
        }
        if f.name == "main" {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_004",  "'main' cannot be generic"));
        }
        // A default would have to be re-checked per monomorphized instance
        // (its type can mention the type parameters), and the caller fills
        // it in textually — an instance that disagrees with its own
        // declaration is worse than not having the form at all. Reject it
        // here rather than accept one that silently mis-checks.
        if let Some(p) = f.params.iter().find(|p| p.default.is_some()) {
            return Err(Diag::at(
                "type",
                p.pos.file,
                p.pos.line,
                p.pos.col,
                "E_TYPE_007",
                format!("a generic function cannot have a default parameter value (found '{}')", p.name),
            ));
        }
        if contains_ref(&f.ret) {
            return Err(Diag::at(
                "type",
                f.pos.file,
                f.pos.line,
                f.pos.col,
                "E_TYPE_006",
                format!("function '{}' cannot return a reference: a reference never outlives the object it names, so it cannot leave through a return value", f.name),
            ));
        }
        if sigs.contains_key(&f.name) || generics.contains_key(&f.name) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("function '{}' is defined more than once", f.name)));
        }
        if traits.contains_key(&f.name) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("'{}' is already defined as a trait", f.name)));
        }
        if structs.contains_key(&f.name) {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("'{}' is already defined as a struct", f.name)));
        }
        // `where T: X` (unreleased; C4 residual extended it): X is either one
        // of the builtin operator capabilities or a declared `trait`. The
        // parser accepts any identifier so a trait from another module can be
        // named; the name is validated HERE, at the declaration, whether or
        // not the generic is ever instantiated.
        for (tp, cap) in &f.constraints {
            if !is_capability(cap) && !traits.contains_key(cap) {
                return Err(Diag::at(
                    "type",
                    f.pos.file,
                    f.pos.line,
                    f.pos.col,
                    "E_TYPE_013",
                    format!(
                        "unknown constraint '{cap}' in a `where` clause (supported: Eq, Ord, Add, Sub, Mul, Div, Mod, Neg, Print, or a declared trait), for type parameter '{tp}'"
                    ),
                ));
            }
        }
        generics.insert(f.name.clone(), f.clone());
    }

    // pass 3: validate every `impl Trait for Type:` against the trait's
    // contract and the signatures pass 1 collected (unreleased, C4 residual).
    // The impl's methods are ordinary `<Type>.<name>` functions in `sigs`, so
    // a validated impl is exactly a table entry + a signature match.
    let impls = collect_impls(&program.impls, &traits, &structs, &enums, &sigs)?;
    // a trait declaration used only through a generic constraint or a typed
    // binding must still have an `impl` for each concrete type at the point
    // of use — validated by `assignable` / `instantiate_call` below.

    if !sigs.contains_key("main") {
        return Err(Diag::at("type", 0,  1,  1, "E_TYPE_005",  "program has no 'main' function"));
    }

    let mut tc = Tc {
        sigs,
        structs: &structs,
        enums: &enums,
        traits: &traits,
        impls: &impls,
        generics: &generics,
        cur_file: 0,
        call_map: HashMap::new(),
        narrowed: HashMap::new(),
        queue: VecDeque::new(),
        done: HashSet::new(),
        instances: Vec::new(),
        trace: std::env::var("AOXN_TC_TRACE").is_ok(),
        local_decls: Vec::new(),
        local_reads: HashSet::new(),
        ref_bound: HashSet::default(),
        cur_is_generator: false,
        gen_sites: HashSet::new(),
        closure_info: HashMap::new(),
        hole_types: HashMap::new(),
        lambda_depth: 0,
    };

    // pass 3: check concrete non-extern bodies
    for f in &program.funcs {
        if f.type_params.is_empty() && !f.is_extern {
            tc.cur_file = f.pos.file;
            tc.check_fn_body(f)?;
        }
    }

    // pass 4: drain monomorphized instances (they may enqueue more).
    // Each instance is checked as the same object that goes to codegen, so
    // call_map keys (AST node addresses) match during emission — nested
    // generic calls inside instance bodies depend on this.
    while !tc.queue.is_empty() {
        let inst = tc.queue.pop_front().unwrap();
        tc.cur_file = inst.pos.file;
        tc.check_fn_body(&inst)?;
        tc.instances.push(inst);
    }
    let Tc { sigs, call_map, instances, gen_sites, closure_info, hole_types, .. } = tc;

    Ok(CheckOutput {
        structs,
        enums,
        sigs,
        instances,
        call_map,
        gen_sites,
        closure_info,
        hole_types,
    })
}

impl<'a> Tc<'a> {
    /// type-stage diagnostic in the file currently being checked (B1 helper)
    fn err(&self, code: &'static str, line: usize, col: usize, message: impl Into<String>) -> Diag {
        Diag::at("type", self.cur_file, line, col, code, message)
    }

    /// may a value of type `actual` be stored where `declared` is expected?
    ///
    /// v0.40.0 added exactly one widening: a `T` (or `None`) goes into a
    /// `T | None` slot. C2 adds the fn-pointer -> closure coercion in the free
    /// `assignable` these rules delegate to. The unreleased C4 residual adds
    /// the trait widening: a concrete struct widens into a `trait` it
    /// implements (`impl Shape for Circle:`), which is where the runtime boxes
    /// it and attaches the vtable. Nothing else is implicit — an `int` never
    /// becomes a `float`, a trait value never becomes a concrete struct (there
    /// is no downcast), and a trait never becomes another trait.
    fn assignable(&self, declared: &Type, actual: &Type) -> bool {
        // the plain rules (identity, `T | None` and the C2 closure coercion)
        // need no tables; only the trait widening does
        if assignable(declared, actual) {
            return true;
        }
        match declared {
            Type::Opt(inner) => matches!(actual, Type::None) || self.assignable(inner, actual),
            Type::Struct(t) if self.traits.contains_key(t) => match actual {
                Type::Struct(s) => self.impls.contains(&(t.clone(), s.clone())),
                _ => false,
            },
            _ => false,
        }
    }

    /// The common type of two array-literal element types: identical types
    /// stay themselves; a concrete struct and a trait it implements join at
    /// the trait (unreleased, C4 residual), so `[c, s]` with `c: Circle` and
    /// `s: Shape` is a `[Shape; 2]` and the `Circle` element is boxed. Anything
    /// else has no join.
    fn join_types(&self, a: &Type, b: &Type) -> Option<Type> {
        if a == b {
            return Some(a.clone());
        }
        if let Type::Struct(t) = a {
            if self.traits.contains_key(t) && self.assignable(a, b) {
                return Some(a.clone());
            }
        }
        if let Type::Struct(t) = b {
            if self.traits.contains_key(t) && self.assignable(b, a) {
                return Some(b.clone());
            }
        }
        None
    }

    /// When an assignment/argument/return fails and a TRAIT is involved, a
    /// sentence that says which way: a concrete struct that lacks
    /// `impl Trait for Struct:`, a different trait, or a trait value handed
    /// where a concrete struct is expected (there is no downcast). `None` for
    /// every other mismatch, so unrelated diagnostics are unchanged.
    fn trait_mismatch_note(&self, declared: &Type, actual: &Type) -> Option<String> {
        let target_trait = match declared {
            Type::Opt(inner) => is_trait_type(inner, self.traits),
            _ => is_trait_type(declared, self.traits),
        };
        if let Some(tname) = target_trait {
            if let Type::Struct(s) = actual {
                if self.traits.contains_key(s) {
                    return Some(format!(
                        "; '{s}' is a different trait, and a trait value only satisfies its own trait ('{tname}')"
                    ));
                }
                return Some(format!(
                    "; type {s} does not implement trait '{tname}' (add `impl {tname} for {s}:`)"
                ));
            }
            return None;
        }
        if let Some(tname) = is_trait_type(actual, self.traits) {
            return Some(format!(
                "; a trait value of type {tname} cannot become {declared}: there is no downcast — only the trait's own methods can be called on it"
            ));
        }
        None
    }

    fn check_fn_body(&mut self, f: &FnDecl) -> Result<(), Diag> {
        if self.trace {
            eprintln!("[tc] {}", f.name);
        }
        // generators (unreleased, language-gaps C3): a function that writes
        // `yield` is a generator and MUST declare `generator[T]` as its return
        // type; a function that declares `generator[T]` WITHOUT a `yield` is
        // an ordinary function returning a generator handle (a factory:
        // `def wrap() -> generator[int]: return count(3)`).
        let first_yield = block_first_yield(&f.body);
        let is_gen = matches!(f.ret, Type::Generator(_)) && first_yield.is_some();
        if let Some(yp) = first_yield {
            if !matches!(f.ret, Type::Generator(_)) {
                return Err(self.err("E_TYPE_005", yp.line, yp.col, format!(
                    "'yield' outside a generator: function '{}' has return type {}, and a function that yields must declare `-> generator[T]` (for example `-> generator[int]`)",
                    f.name, f.ret
                )));
            }
        }
        if is_gen {
            for p in &f.params {
                if contains_ref(&p.ty) {
                    return Err(self.err("E_TYPE_006", p.pos.line, p.pos.col, format!(
                        "generator function '{}' cannot take a reference parameter: its frame outlives the call, so the reference would outlive the object it names",
                        f.name
                    )));
                }
            }
        }
        self.cur_is_generator = is_gen;
        // Aoxn bindings are function-scoped (Python-like): blocks never pop,
        // `let` on an existing name is a re-assignment — names are unique,
        // so a map preserves the old reversed-linear-scan semantics
        let mut scopes: Scopes =
            f.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect();
        // Default values (v0.51.0) are checked in an EMPTY scope, and a
        // reference to one of the function's own parameters is an error
        // rather than a silent `void`. The reason is the mechanism, not
        // taste: a default is not evaluated where the `def` runs, it is
        // written TEXTUALLY into every call that omits the argument. A
        // default naming a parameter would therefore read a name that does
        // not exist at the call site — a C compile error at best, and at
        // worst a caller's local of the same name. The language has no
        // module-level variables, so what IS available is literals, other
        // functions, and operators over them.
        for p in &f.params {
            let Some(d) = &p.default else { continue };
            if let Some(name) = first_var_naming(d, &|n| f.params.iter().any(|q| q.name == n)) {
                return Err(Diag::at(
                    "type",
                    d.pos().file,
                    d.pos().line,
                    d.pos().col,
                    "E_TYPE_002",
                    format!(
                        "the default value for parameter '{}' refers to parameter '{name}': a default is written into the call, \
                         so only module-level names are in scope",
                        p.name
                    ),
                ));
            }
            let mut outer: Scopes = Scopes::default();
            let t = self.check_expr_expected(d, &mut outer, Some(&p.ty))?;
            if !self.assignable(&p.ty, &t) {
                return Err(Diag::at(
                    "type",
                    d.pos().file,
                    d.pos().line,
                    d.pos().col,
                    "E_TYPE_002",
                    format!("default value for parameter '{}' must be {}, found {}", p.name, p.ty, t),
                ));
            }
        }
        // per-function warning state (W001): what was bound, what was read
        self.local_decls.clear();
        self.local_reads.clear();
        // branch narrowing (`is None` / `is not None`) is PER-FUNCTION state:
        // the emitter clears its mirror in gen_fn, and the checker must too —
        // otherwise a variable narrowed in one function stays flagged as
        // "declared nullable" in the next function that happens to reuse the
        // name (breaking `ref x` / `addr_of(x)` there)
        self.narrowed.clear();
        // a `ref` parameter is bound by the call; nothing else is yet
        self.ref_bound = f
            .params
            .iter()
            .filter(|p| matches!(p.ty, Type::Ref(_)))
            .map(|p| p.name.clone())
            .collect();
        let returns_all = self.check_block(&f.body, f, &mut scopes, 0, 0)?;
        // strict rule: non-void functions must return a value on every path
        // (a GENERATOR may reach the end of its body: that is `StopIteration`)
        if f.ret != Type::Void && !returns_all && !is_gen {
            return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_005",  format!(
                    "function '{}' returns {} but does not return a value on all paths",
                    f.name, f.ret
                )));
        }
        self.cur_is_generator = false;
        // W001 — a binding that is never read. Typechecking a local that is
        // only ever written is almost always a leftover from an edit, and
        // "unused" is the one lint the AI repair loop wants most: it is
        // machine-checkable with no false-positive risk in this language
        // (bindings are function-scoped and cannot be exported).
        for (name, line, col) in &self.local_decls {
            if !self.local_reads.contains(name) {
                crate::push_warning(Diag::warn(
                    "type",
                    f.pos.file,
                    *line,
                    *col,
                    "W001",
                    format!("unused variable '{name}' (assigned but never read)"),
                ));
            }
        }
        Ok(())
    }

    fn check_block(
        &mut self,
        block: &Block,
        f: &FnDecl,
        scopes: &mut Scopes,
        loop_depth: usize,
        try_depth: usize,
    ) -> Result<bool, Diag> {
        let mut guarantees_return = false;
        let mut unreachable_after = false;
        let empty_holes: HashMap<usize, Type> = HashMap::new();
        for stmt in &block.stmts {
            if unreachable_after {
                let pos = stmt_pos(stmt);
                return Err(self.err("E_TYPE_005", pos.line, pos.col, "unreachable statement after 'return'"));
            }
            self.check_stmt(stmt, f, scopes, loop_depth, try_depth)?;
            if stmt_guarantees_return(stmt, try_depth, &self.hole_types) {
                guarantees_return = true;
            }
            // A typed hole is a bottom VALUE: it traps only when execution
            // reaches it at runtime. It satisfies all-paths-return, but it is
            // not a compile-time unreachable barrier — later statements stay
            // reachable and are still checked. Genuine control-flow exits
            // (`return`/`raise`/all-exit branches) keep rejecting them.
            if stmt_guarantees_return(stmt, try_depth, &empty_holes) {
                unreachable_after = true;
            }
        }
        Ok(guarantees_return)
    }

    fn check_stmt(
        &mut self,
        stmt: &Stmt,
        f: &FnDecl,
        scopes: &mut Scopes,
        loop_depth: usize,
        try_depth: usize,
    ) -> Result<(), Diag> {
        match stmt {
            Stmt::Let { name, ty, expr, pos } => {
                // `r = ref p` binds — or re-binds — a REFERENCE (unreleased,
                // language-gaps A1). It is the one `=` whose right side is
                // not a value: the left side is a `ref` binding and it starts
                // naming the object on the right. Every other `=` onto a
                // `ref` variable (the arm just below) writes THROUGH the
                // reference instead, so the spellings can never be confused.
                if let Expr::RefOf { .. } = expr {
                    let rt = self.check_ref_of(expr, scopes)?;
                    if let Some(prev) = scopes.get(name) {
                        if *prev != rt {
                            return Err(self.err("E_TYPE_006", pos.line, pos.col, format!("cannot re-bind '{name}' as {rt}: it is already {prev}")));
                        }
                    } else {
                        if let Some(ann) = ty {
                            if *ann != rt {
                                return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                                    "cannot initialize '{name}: {ann}' with a reference of type {rt}"
                                )));
                            }
                        }
                        scopes.insert(name.clone(), rt);
                        // W001 bookkeeping: this is a NEW local
                        self.local_decls.push((name.clone(), pos.line, pos.col));
                    }
                    // a bind (fresh or re-pointing) is the one statement that
                    // makes the reference definitely bound from here on
                    self.ref_bound.insert(name.clone());
                    return Ok(());
                }
                // Reject a stored reference in the annotation BEFORE the
                // initializer is checked. The expected-type path now looks
                // inside arrays/dicts/tuples; without this, `[ref int; 2] =
                // [1, 2]` would report an element mismatch instead of the
                // dedicated cannot-store-a-reference diagnostic.
                if let Some(ann) = ty {
                    if contains_ref(ann) && !matches!(ann, Type::Ref(_)) {
                        return Err(self.err("E_TYPE_006", pos.line, pos.col, REF_NOT_STORED));
                    }
                }
                // An empty dict literal has no entry to infer a value type
                // from, so it takes it from the annotation — which is exactly
                // what the "needs an annotation" diagnostic tells the user to
                // write. `check_expr` is not handed the expected type, so the
                // one case that needs it is resolved here.
                // The annotation is the expected type for the initializer. It
                // is what lets an unannotated `lambda x: ...` take its
                // parameter types from `f: closure(int) -> int = ...`.
                let expected: Option<Type> = match ty {
                    Some(a) => Some(a.clone()),
                    None => match scopes.get(name) {
                        Some(Type::Ref(inner)) => Some((**inner).clone()),
                        Some(dt) => Some(self.narrowed.get(name).cloned().unwrap_or_else(|| dt.clone())),
                        None => None,
                    },
                };
                let t = match (expr, ty.as_ref()) {
                    (Expr::DictLit { entries, .. }, Some(Type::Dict(v))) if entries.is_empty() => Type::Dict(v.clone()),
                    // `{}` under a `set[T]` annotation is the EMPTY SET
                    // (unreleased, E7) — the same "{} needs an annotation"
                    // rule as the empty dict, resolved in the one place that
                    // sees the annotation. The element type is validated here
                    // too: an annotation is the one place `set[T]` can be
                    // spelled without an initializer to disagree with it.
                    (Expr::DictLit { entries, .. }, Some(Type::Set(v))) if entries.is_empty() => {
                        resolve_set_elem(v).map_err(|m| self.err("E_TYPE_002", pos.line, pos.col, m))?;
                        Type::Set(v.clone())
                    }
                    // an array literal under an array annotation is checked
                    // ELEMENT-WISE against the annotation (unreleased, C4
                    // residual): `xs: [Shape; 2] = [Circle(...), Rect(...)]`
                    // accepts both concrete types because each widens to the
                    // trait, and each element may also widen into `T | None`.
                    // Without the annotation there is nothing to infer the
                    // trait from, so the literal join is unchanged. A closure
                    // element takes the expected-type path instead (C2), which
                    // gives lambdas their parameter/return types.
                    (Expr::ArrayLit { elems, .. }, Some(Type::Array { elem, len }))
                        if elems.len() == *len && !mentions_callable(ty.as_ref().unwrap()) =>
                    {
                        for (i, e) in elems.iter().enumerate() {
                            let et = self.check_expr(e, scopes)?;
                            if !self.assignable(elem, &et) {
                                let note = self.trait_mismatch_note(elem, &et).unwrap_or_default();
                                return Err(self.err("E_TYPE_002", e.pos().line, e.pos().col, format!(
                                    "array literal element {} of `{}` must be {elem}, found {et}{note}",
                                    i + 1,
                                    ty.as_ref().unwrap()
                                )));
                            }
                        }
                        ty.clone().unwrap()
                    }
                    _ => self.check_expr_expected(expr, scopes, expected.as_ref())?,
                };
                if t == Type::Void {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot bind a void expression to '{name}'")));
                }
                // an annotation that names a `set[T]` is checked here too:
                // a non-empty literal or a handle assignment would be caught
                // by assignability, but `s: set[Point] = {...}` with a handle
                // of the same shape could slip through otherwise
                if let Some(ann) = ty {
                    if let Type::Set(elem) = ann {
                        resolve_set_elem(elem).map_err(|m| self.err("E_TYPE_002", pos.line, pos.col, m))?;
                    }
                }
                // `p = e` on a reference variable writes THROUGH it
                // (unreleased, A1): the object it names takes the value and
                // the reference goes on naming the same object. Re-binding
                // needs the explicit `ref` on the right, handled above.
                if let Some(Type::Ref(inner)) = scopes.get(name) {
                    self.require_bound(name, *pos)?;
                    let inner = inner.clone();
                    if let Some(ann) = ty {
                        if *ann != Type::Ref(inner.clone()) {
                            return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                                "cannot re-declare '{name}' as {ann}: it is already ref {inner}"
                            )));
                        }
                    }
                    if !self.assignable(&inner, &t) {
                        return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                            "cannot assign a value of type {t} through '{name}: ref {inner}'"
                        )));
                    }
                    // writing through a reference uses the binding (W001): a
                    // reference that is only ever written through is doing
                    // its job, it is not a leftover
                    self.local_reads.insert(name.clone());
                    return Ok(());
                }
                match scopes.get(name) {
                    Some(dt) => {
                        // re-assignment: type is fixed at first binding. The
                        // comparison uses the DECLARED type when the view is
                        // narrowed (a `x: int | None = None` inside an
                        // `is not None` branch re-binds the real slot)
                        let declared = self.narrowed.get(name).cloned();
                        let real = declared.as_ref().unwrap_or(dt);
                        if let Some(ann) = ty {
                            if *ann != *real {
                                return Err(self.err("E_TYPE_001", pos.line, pos.col, format!(
                                        "cannot re-declare '{name}' as {ann}: it is already {real}"
                                    )));
                            }
                        }
                        if !self.assignable(real, &t) {
                            let note = self.trait_mismatch_note(real, &t).unwrap_or_default();
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot assign a value of type {t} to '{name}: {real}'{note}")));
                        }
                        // re-narrow the view (v0.40.0): `x = e` on a narrowed
                        // variable is a Let, and the branch now sees `t`
                        if self.narrowed.contains_key(name) {
                            if t == self.narrowed[name] {
                                self.narrowed.remove(name);
                            }
                            scopes.insert(name.clone(), t);
                        }
                    }
                    None => {
                        // first binding: annotation (if present) must match the initializer
                        if let Some(ann) = ty {
                            // `ref` may be the WHOLE annotation of a binding
                            // and nothing else (unreleased, A1). Inside
                            // another type it would be a stored reference —
                            // and the empty-dict shortcut above would accept
                            // `d: dict[ref int] = {}` without an initializer
                            // to disagree with it.
                            if contains_ref(ann) && !matches!(ann, Type::Ref(_)) {
                                return Err(self.err("E_TYPE_006", pos.line, pos.col, REF_NOT_STORED));
                            }
                            // `r: ref T = <value>` would declare a pointer and
                            // store a VALUE into the slot it does not yet
                            // have: the first write would be through an
                            // uninitialised pointer. A reference starts its
                            // life by being bound to an object (`r = ref p`).
                            if matches!(ann, Type::Ref(_)) {
                                return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                                    "a reference binding is initialized with an object to name, not with a value: write '{name} = ref <variable>'"
                                )));
                            }
                            if !self.assignable(ann, &t) {
                                let note = self.trait_mismatch_note(ann, &t).unwrap_or_default();
                                return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                        "cannot initialize '{name}: {ann}' with an expression of type {t}{note}"
                                    )));
                            }
                            scopes.insert(name.clone(), ann.clone());
                        } else {
                            scopes.insert(name.clone(), t);
                        }
                        // W001 bookkeeping: this is a NEW local, not a re-assignment
                        self.local_decls.push((name.clone(), pos.line, pos.col));
                    }
                }
                Ok(())
            }
            Stmt::MultiLet { names, expr, pos } => {
                // `a, b = f()` (unreleased): the right side must be a tuple of
                // exactly the arity the target list spells. Targets are new
                // bindings only — rebinding would have to re-check each
                // element against a declared type, and the language already
                // spells a plain re-assignment without tuple sugar.
                let t = self.check_expr(expr, scopes)?;
                let Type::Tuple(elems) = &t else {
                    return Err(self.err("E_TYPE_002", 
                        pos.line,
                        pos.col,
                        format!("multiple assignment needs a tuple on the right, found {t}"),
                    ));
                };
                if elems.len() != names.len() {
                    return Err(self.err("E_TYPE_002", 
                        pos.line,
                        pos.col,
                        format!(
                            "multiple assignment binds {} name(s) but the tuple has {} element(s)",
                            names.len(),
                            elems.len()
                        ),
                    ));
                }
                let elem_tys = elems.clone();
                for (i, name) in names.iter().enumerate() {
                    if names[..i].contains(name) {
                        return Err(self.err("E_TYPE_001", pos.line, pos.col, format!("duplicate name '{name}' in a multiple assignment")));
                    }
                    if scopes.get(name).is_some() {
                        return Err(self.err("E_TYPE_001", 
                            pos.line,
                            pos.col,
                            format!("cannot rebind '{name}' in a multiple assignment: it is already declared"),
                        ));
                    }
                    scopes.insert(name.clone(), elem_tys[i].clone());
                    self.local_decls.push((name.clone(), pos.line, pos.col));
                }
                Ok(())
            }
            Stmt::Assign { target, expr, pos } => {
                if !target.is_lvalue() {
                    return Err(self.err("E_TYPE_010", pos.line, pos.col, "invalid assignment target"));
                }
                // a write goes to the DECLARED slot: a narrowed view must not
                // turn `x = None` inside `if x is not None:` into an error
                let dt = match target {
                    Expr::Var { name, .. } => self.narrowed.get(name).cloned().unwrap_or_else(|| scopes.get(name).cloned().unwrap_or(Type::Void)),
                    _ => self.lvalue_type(target, scopes)?,
                };
                let t = self.check_expr_expected(expr, scopes, Some(&dt))?;
                if !self.assignable(&dt, &t) {
                    let note = self.trait_mismatch_note(&dt, &t).unwrap_or_default();
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot assign a value of type {t} to a target of type {dt}{note}")));
                }
                // re-narrow the view (v0.40.0): the variable now provably
                // holds a value of type t, so the branch sees exactly that
                if let Expr::Var { name, .. } = target {
                    if self.narrowed.contains_key(name) {
                        if t == self.narrowed[name] {
                            self.narrowed.remove(name);
                        }
                        scopes.insert(name.clone(), t);
                    }
                }
                Ok(())
            }
            Stmt::If { cond, then_block, else_block, pos } => {
                let t = self.check_expr_expected(cond, scopes, Some(&Type::Bool))?;
                if t != Type::Bool {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'if' condition must be bool, found {t}")));
                }
                // reference bindings (unreleased, A1): a branch binds on its
                // own path only. Each block is checked on the set as it stood
                // BEFORE the `if`, and what the arms leave behind is merged
                // afterwards by `merge_bound` — checking the `else` block with
                // the then-branch's bindings still in the set would accept a
                // reference there that only the other branch ever bound.
                let bound_before = self.ref_bound.clone();
                // nullable narrowing (v0.40.0): `if x is None:` gives the
                // then-branch `None` and the else-branch `T` (swapped for
                // `is not None`). Only a bare variable narrows — anything
                // else keeps its declared type and the test is just a bool.
                match narrow_target(cond, scopes) {
                    Some((var, then_ty, else_ty)) => {
                        // remember the DECLARED (nullable) slot type so an
                        // assignment inside the branch can re-narrow against it
                        self.narrowed.entry(var.clone()).or_insert_with(|| scopes.get(&var).cloned().unwrap_or(Type::Void));
                        let saved = scopes.get(&var).cloned();
                        self.narrow_scope(scopes, &var, &then_ty);
                        let r = self.check_block(then_block, f, scopes, loop_depth, try_depth);
                        self.restore_scope(scopes, &var, saved.clone());
                        let then_bound = self.swap_bound(bound_before.clone());
                        r?;
                        // a then-branch that always exits (return/raise) makes
                        // the code after the `if` the else-branch (v0.40.0)
                        let then_exits = block_returns_all(then_block, &self.hole_types);
                        match else_block {
                            Some(eb) => {
                                self.narrow_scope(scopes, &var, &else_ty);
                                let else_exits = block_returns_all(eb, &self.hole_types);
                                let r = self.check_block(eb, f, scopes, loop_depth, try_depth);
                                self.restore_scope(scopes, &var, saved);
                                let else_bound = self.swap_bound(bound_before.clone());
                                self.ref_bound = Self::merge_bound(&bound_before, then_bound, Some(else_bound), then_exits, else_exits);
                                r?;
                                if then_exits && !block_returns_all(eb, &self.hole_types) {
                                    self.narrow_scope(scopes, &var, &else_ty);
                                } else if block_returns_all(eb, &self.hole_types) && !then_exits {
                                    self.narrow_scope(scopes, &var, &then_ty);
                                }
                            }
                            None => {
                                if then_exits {
                                    self.narrow_scope(scopes, &var, &else_ty);
                                }
                            }
                        }
                    }
                    None => {
                        let then_exits = block_returns_all(then_block, &self.hole_types);
                        let r = self.check_block(then_block, f, scopes, loop_depth, try_depth);
                        let then_bound = self.swap_bound(bound_before.clone());
                        r?;
                        if let Some(eb) = else_block {
                            let else_exits = block_returns_all(eb, &self.hole_types);
                            let r = self.check_block(eb, f, scopes, loop_depth, try_depth);
                            let else_bound = self.swap_bound(bound_before.clone());
                            self.ref_bound = Self::merge_bound(&bound_before, then_bound, Some(else_bound), then_exits, else_exits);
                            r?;
                        }
                    }
                }
                Ok(())
            }
            Stmt::While { cond, body, pos } => {
                let t = self.check_expr_expected(cond, scopes, Some(&Type::Bool))?;
                if t != Type::Bool {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'while' condition must be bool, found {t}")));
                }
                // the body may run zero times: a reference bound inside stays
                // inside (unreleased, A1)
                let bound_before = self.ref_bound.clone();
                let r = self.check_block(body, f, scopes, loop_depth + 1, try_depth);
                self.ref_bound = bound_before;
                r?;
                Ok(())
            }
            Stmt::For { var, iter, body, pos } => {
                let var_ty = match iter {
                    ForIter::Range(args) => {
                        if args.is_empty() || args.len() > 3 {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("range expects 1 to 3 arguments, found {}", args.len())));
                        }
                        for a in args {
                            let t = self.check_expr(a, scopes)?;
                            if t != Type::Int {
                                return Err(self.err("E_TYPE_004", a.pos().line, a.pos().col, format!("range arguments must be int, found {t}")));
                            }
                        }
                        Type::Int
                    }
                    ForIter::Array(e) | ForIter::Dict(e) => {
                        let t = self.check_expr(e, scopes)?;
                        match t {
                            Type::Array { elem, .. } => *elem,
                            // iterating a dict walks its KEYS, in insertion
                            // order (v0.40.0)
                            Type::Dict(_) => Type::Str,
                            // iterating a set walks its ELEMENTS in insertion
                            // order (unreleased, E7)
                            Type::Set(elem) => *elem,
                            // iterating a GENERATOR pulls one value per step
                            // (unreleased, language-gaps C3): the body runs
                            // lazily, one `yield` per iteration. Mark the For
                            // node so the emitter/raise analysis knows the
                            // step function may raise.
                            Type::Generator(elem) => {
                                self.gen_sites.insert(stmt as *const Stmt as usize);
                                *elem
                            }
                            // iterating a string walks its BYTES, one one-byte
                            // string each (v0.51.2) — the same byte-wise
                            // contract `len(s)` and `s[i]` already have.
                            Type::Str => Type::Str,
                            other => {
                                return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'for' can only iterate over arrays, dicts or strings, found {other}")))
                            }
                        }
                    }
                };
                match scopes.get(var) {
                    Some(dt) => {
                        if *dt != var_ty {
                            return Err(self.err("E_TYPE_001", pos.line, pos.col, format!("loop variable '{var}' is already {dt}, cannot reuse as {var_ty}")));
                        }
                    }
                    None => {
                        scopes.insert(var.clone(), var_ty);
                    }
                }
                // like `while`: the body may run zero times, so a reference
                // bound inside it does not survive the loop (unreleased, A1)
                let bound_before = self.ref_bound.clone();
                let r = self.check_block(body, f, scopes, loop_depth + 1, try_depth);
                self.ref_bound = bound_before;
                r?;
                Ok(())
            }
            Stmt::Break { pos } => {
                if loop_depth == 0 {
                    return Err(self.err("E_TYPE_005", pos.line, pos.col, "'break' outside of a loop"));
                }
                Ok(())
            }
            Stmt::Continue { pos } => {
                if loop_depth == 0 {
                    return Err(self.err("E_TYPE_005", pos.line, pos.col, "'continue' outside of a loop"));
                }
                Ok(())
            }
            Stmt::Return { expr, pos } => {
                // a generator's `return` ENDS the iteration; it cannot carry a
                // value (a generator yields values, it does not return one)
                if self.cur_is_generator {
                    return match expr {
                        None => Ok(()),
                        Some(_) => Err(self.err("E_TYPE_005", pos.line, pos.col, format!(
                            "generator '{}' cannot return a value: use `yield` to emit a value, or a bare `return` to stop the iteration early",
                            f.name
                        ))),
                    };
                }
                match (expr, &f.ret) {
                    (None, Type::Void) => Ok(()),
                    (None, ret) => Err(self.err("E_TYPE_005", pos.line, pos.col, format!("'return' must return a value of type {ret}"))),
                    (Some(_), Type::Void) => Err(self.err("E_TYPE_005", pos.line, pos.col, "void function cannot return a value")),
                    (Some(e), ret) => {
                        let t = self.check_expr_expected(e, scopes, Some(ret))?;
                        if !self.assignable(ret, &t) {
                            let note = self.trait_mismatch_note(ret, &t).unwrap_or_default();
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'return' type mismatch: expected {ret}, found {t}{note}")));
                        }
                        Ok(())
                    }
                }
            }
            Stmt::Raise { expr, pos } => {
                let t = self.check_expr_expected(expr, scopes, Some(&Type::Str))?;
                if t != Type::Str {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("raise requires a string message, found {t}")));
                }
                Ok(())
            }
            Stmt::Yield { expr, pos } => {
                // `yield <expr>` (unreleased, language-gaps C3). The parser
                // accepts the statement anywhere; here is where it is gated:
                // the enclosing function must be a generator and the value
                // must fit the declared `generator[T]` element type.
                if !self.cur_is_generator {
                    return Err(self.err("E_TYPE_005", pos.line, pos.col, format!(
                        "'yield' outside a generator: function '{}' must declare `-> generator[T]` to yield (for example `-> generator[int]`)",
                        f.name
                    )));
                }
                let Type::Generator(elem) = f.ret.clone() else {
                    return Err(self.err("E_TYPE_005", pos.line, pos.col, format!(
                        "'yield' outside a generator: function '{}' returns {}, not generator[T]",
                        f.name, f.ret
                    )));
                };
                let t = self.check_expr_expected(expr, scopes, Some(&elem))?;
                if t == Type::Void {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, "'yield' needs a value: a void expression cannot be yielded"));
                }
                if !assignable(&elem, &t) {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                        "generator '{}' yields {elem}, but this `yield` has type {t}: every yield in one generator must match its `generator[T]` return type",
                        f.name
                    )));
                }
                Ok(())
            }
            Stmt::Try { body, err_name, handler, pos: _ } => {
                // the body may stop at ANY of its statements and land in the
                // handler, so neither block's reference bindings survive the
                // `try` (unreleased, A1); the handler is checked on the set
                // as it stood before it
                let bound_before = self.ref_bound.clone();
                let r = self.check_block(body, f, scopes, loop_depth, try_depth + 1);
                self.ref_bound = bound_before.clone();
                r?;
                // the handler's binding (when spelled) is the raised message
                if let Some(name) = err_name {
                    scopes.insert(name.clone(), Type::Str);
                }
                let r = self.check_block(handler, f, scopes, loop_depth, try_depth);
                self.ref_bound = bound_before;
                r?;
                Ok(())
            }
            Stmt::With { expr, name, body, pos } => {
                // `with <resource> as <name>: <body>` (unreleased, language-gaps
                // C6). The resource must be a struct whose type declares a
                // `close` method taking the value by value:
                // `def File.close(self: File)`. The release is emitted by
                // codegen on every exit path (normal end, return, raise,
                // break/continue); the checker's job is to prove such a
                // method exists and to bind the fresh local `name`.
                let t = self.check_expr(expr, scopes)?;
                let Type::Struct(s) = &t else {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                        "a `with` resource must be a struct type with a `close` method, found {t}"
                    )));
                };
                if is_trait_type(&t, self.traits).is_some() {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                        "a `with` resource cannot be a trait value ({t}): the release calls a concrete `close` method, and a trait value is opaque — use a concrete resource or a function taking the trait value"
                    )));
                }
                let mname = format!("{s}.close");
                let sig = match self.sigs.get(&mname).cloned() {
                    Some(sig) => sig,
                    None => {
                        return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                            "type {t} has no `close` method: declare `def {s}.close(self: {s})` to use it with `with`"
                        )))
                    }
                };
                if sig.params.len() != 1 || sig.params[0] != t {
                    return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                        "`with` calls `{mname}` as the release: it must take exactly one parameter of type {t} (a `ref` receiver cannot be spelled at this call)"
                    )));
                }
                if scopes.contains_key(name) {
                    return Err(self.err("E_TYPE_001", pos.line, pos.col, format!(
                        "the `with` binding '{name}' is already declared: a `with` target must be a fresh name"
                    )));
                }
                scopes.insert(name.clone(), t);
                self.local_decls.push((name.clone(), pos.line, pos.col));
                // a reference bound inside the body does not survive the `with`
                // (a raise or a loop exit may skip the rest of the body): the
                // same conservative rule a loop body follows
                let bound_before = self.ref_bound.clone();
                let r = self.check_block(body, f, scopes, loop_depth, try_depth);
                self.ref_bound = bound_before;
                r?;
                Ok(())
            }
            Stmt::Match { scrutinee, arms, pos } => {
                // `match <scrutinee>:` with `case Variant(b):` arms
                // (unreleased, language-gaps B1). The scrutinee must be an
                // `enum` value; each arm names one of its variants with
                // exactly as many bindings as the variant has fields, and
                // every variant must be covered (EXHAUSTIVE) — the value
                // model has no fallthrough or default arm.
                let st = self.check_expr(scrutinee, scopes)?;
                let Type::Struct(ename) = st.clone() else {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                        "a `match` scrutinee must be an enum value, found {st}"
                    )));
                };
                let einfo = match self.enums.get(&ename) {
                    Some(e) => e.clone(),
                    None => {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                            "a `match` scrutinee must be an enum value, found struct {ename}"
                        )))
                    }
                };
                let bound_before = self.ref_bound.clone();
                let mut seen: Vec<String> = Vec::new();
                let mut all_exit = true;
                for arm in arms {
                    // the arm may name the variant bare (`Circle`) or
                    // qualified (`Shape.Circle`); the last segment is the name
                    let vname = arm.variant.rsplit('.').next().unwrap_or(&arm.variant).to_string();
                    if let Some(prefix) = arm.variant.rsplit_once('.').map(|(p, _)| p) {
                        if prefix != ename {
                            return Err(self.err("E_TYPE_003", arm.pos.line, arm.pos.col, format!(
                                "case '{}' names type '{prefix}', but the scrutinee is enum '{ename}'",
                                arm.variant
                            )));
                        }
                    }
                    let Some((_, fields)) = einfo.variant(&vname).cloned() else {
                        return Err(self.err("E_TYPE_003", arm.pos.line, arm.pos.col, format!(
                            "enum '{ename}' has no variant '{vname}'"
                        )));
                    };
                    if seen.contains(&vname) {
                        return Err(self.err("E_TYPE_001", arm.pos.line, arm.pos.col, format!(
                            "variant '{vname}' is already matched by an earlier case"
                        )));
                    }
                    if arm.bindings.len() != fields.len() {
                        return Err(self.err("E_TYPE_009", arm.pos.line, arm.pos.col, format!(
                            "variant '{vname}' has {} field(s), but this case binds {} name(s)",
                            fields.len(),
                            arm.bindings.len()
                        )));
                    }
                    seen.push(vname.clone());
                    // each arm sees its own bindings; a binding is a fresh
                    // local of the variant field's type
                    let mut arm_scope = scopes.clone();
                    for (i, b) in arm.bindings.iter().enumerate() {
                        if arm_scope.contains_key(b) && !scopes.contains_key(b) {
                            return Err(self.err("E_TYPE_001", arm.pos.line, arm.pos.col, format!(
                                "duplicate binding '{b}' in this case"
                            )));
                        }
                        if scopes.contains_key(b) {
                            return Err(self.err("E_TYPE_001", arm.pos.line, arm.pos.col, format!(
                                "the `match` binding '{b}' is already declared: a case binding must be a fresh name"
                            )));
                        }
                        arm_scope.insert(b.clone(), fields[i].1.clone());
                        self.local_decls.push((b.clone(), arm.pos.line, arm.pos.col));
                    }
                    let r = self.check_block(&arm.body, f, &mut arm_scope, loop_depth, try_depth);
                    // merge the arm's bindings into the function scope (Aoxn
                    // bindings are function-scoped) so a later statement sees
                    // them the way the emitter's flat slots do
                    for (i, b) in arm.bindings.iter().enumerate() {
                        scopes.insert(b.clone(), fields[i].1.clone());
                    }
                    r?;
                    if !block_returns_all(&arm.body, &self.hole_types) {
                        all_exit = false;
                    }
                }
                // exhaustiveness: every variant of the enum must be covered
                let missing: Vec<String> = einfo
                    .variants
                    .iter()
                    .map(|(n, _)| n.clone())
                    .filter(|n| !seen.contains(n))
                    .collect();
                if !missing.is_empty() {
                    return Err(self.err("E_TYPE_009", pos.line, pos.col, format!(
                        "match on enum '{ename}' is not exhaustive: missing case(s) for {}",
                        missing.join(", ")
                    )));
                }
                // a reference bound inside an arm does not survive the match
                self.ref_bound = bound_before;
                let _ = all_exit;
                Ok(())
            }
            Stmt::Pass => Ok(()),
            Stmt::ExprStmt { expr } => {
                // a bare `todo(...)` in a non-void function is the function's
                // placeholder body: it takes the return type as its expected
                // type and satisfies the all-paths-return analysis (it traps).
                let want = if f.ret != Type::Void && self.is_builtin_todo_call(expr, scopes) {
                    f.ret.clone()
                } else {
                    Type::Void
                };
                self.check_expr_expected(expr, scopes, Some(&want))?;
                Ok(())
            }
        }
    }

    /// type of an assignment target (already validated as lvalue by the parser)
    fn narrow_scope(&mut self, scopes: &mut Scopes, var: &str, ty: &Type) {
        scopes.insert(var.to_string(), ty.clone());
    }

    fn restore_scope(&mut self, scopes: &mut Scopes, var: &str, saved: Option<Type>) {
        match saved {
            Some(t) => {
                scopes.insert(var.to_string(), t);
            }
            None => {
                scopes.remove(var);
            }
        }
    }

    /// A reference variable is USED: it must be definitely bound here
    /// (unreleased, language-gaps A1). `ref_bound` is what makes a reference
    /// more than "a pointer the checker saw bound once": every path to this
    /// statement has executed its `r = ref x`, so it names an object.
    fn require_bound(&self, name: &str, pos: Pos) -> Result<(), Diag> {
        if self.ref_bound.contains(name) {
            return Ok(());
        }
        Err(self.err("E_TYPE_006", 
            pos.line,
            pos.col,
            format!(
                "reference '{name}' may be unbound here: it is bound inside a branch or loop that can be skipped, \
                 so at this point it may name nothing yet (bind it before the branch, in every branch, or keep every use inside it)"
            ),
        ))
    }

    /// swap the definitely-bound reference set and return the previous one
    /// (each branch of an `if` is checked on its own copy)
    fn swap_bound(&mut self, into: HashSet<String, FastBuild>) -> HashSet<String, FastBuild> {
        std::mem::replace(&mut self.ref_bound, into)
    }

    /// What an `if` leaves definitely bound (unreleased, A1): a binding made
    /// in BOTH arms survives it, and an arm that always exits never falls
    /// through, so the other arm's bindings are what reach the join. With no
    /// `else` arm at all the caller keeps the set from before the `if`.
    fn merge_bound(
        before: &HashSet<String, FastBuild>,
        then_bound: HashSet<String, FastBuild>,
        else_bound: Option<HashSet<String, FastBuild>>,
        then_exits: bool,
        else_exits: bool,
    ) -> HashSet<String, FastBuild> {
        let Some(else_bound) = else_bound else {
            return before.clone();
        };
        if then_exits && !else_exits {
            return else_bound;
        }
        if else_exits && !then_exits {
            return then_bound;
        }
        then_bound.intersection(&else_bound).cloned().collect()
    }

    fn lvalue_type(&mut self, target: &Expr, scopes: &mut Scopes) -> Result<Type, Diag> {
        match target {
            Expr::Var { name, pos } => scopes.get(name).cloned().ok_or_else(|| self.err("E_TYPE_003", pos.line, pos.col, format!("assignment to undeclared variable '{name}'"))),
            Expr::Index { arr, idx, pos } => {
                let at = self.check_expr(arr, scopes)?;
                let it = self.check_expr(idx, scopes)?;
                match at {
                    Type::Array { elem, .. } => {
                        if it != Type::Int {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("array index must be int, found {it}")));
                        }
                        Ok(*elem)
                    }
                    Type::Dict(val) => {
                        if it != Type::Str {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("dict key must be a string, found {it}")));
                        }
                        Ok(*val)
                    }
                    // `s[i]` on a string READS one byte (v0.51.2). A string is
                    // immutable -- `len(s)` is strlen and there is no length
                    // field to write through -- so an index is not an
                    // assignment target, and saying so here is what keeps
                    // codegen from turning it into an `internal` error.
                    Type::Str => Err(self.err("E_TYPE_006", pos.line, pos.col, "cannot assign into a string: it is immutable, so s[i] is a read")),
                    Type::Tuple(_) => Err(self.err("E_TYPE_006", pos.line, pos.col, "cannot assign into a tuple: its elements are read-only")),
                    Type::Set(_) => Err(self.err("E_TYPE_006", pos.line, pos.col, "cannot assign into a set: it has no index (use set_add(s, x) / set_del(s, x))")),
                    other => Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot index a value of type {other}"))),
                }
            }
            Expr::Slice { base, from, to, pos } => {
                let bt = self.check_expr(base, scopes)?;
                if bt != Type::Str {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                            "cannot slice a value of type {bt}: only a string is sliceable — an array is [T; N] and \
                             copies on assignment (`b = a`), so it needs no slice"
                        )));
                }
                for bound in [from, to].into_iter().flatten() {
                    let t = self.check_expr(bound, scopes)?;
                    if t != Type::Int {
                        return Err(self.err("E_TYPE_002", bound.pos().line, bound.pos().col, format!("slice bound must be int, found {t}")));
                    }
                }
                let _ = pos;
                Ok(Type::Str)
            }
            Expr::Field { obj, name, pos } => {
                let ot = self.check_expr(obj, scopes)?;
                if let Some(tname) = is_trait_type(&ot, self.traits) {
                    return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                        "cannot access field '{name}' on trait value {tname}: a trait value is opaque — call a method declared by trait '{tname}' instead"
                    )));
                }
                match field_type(&ot, name, self.structs) {
                    Some(fty) => Ok(fty.clone()),
                    None => Err(self.err("E_TYPE_003", pos.line, pos.col, format!("type {ot} has no field '{name}'"))),
                }
            }
            other => {
                let pos = other.pos();
                Err(self.err("E_TYPE_010", pos.line, pos.col, "invalid assignment target"))
            }
        }
    }

    fn check_expr(&mut self, expr: &Expr, scopes: &mut Scopes) -> Result<Type, Diag> {
        self.check_expr_expected(expr, scopes, None)
    }

    /// The expected-type-aware entry point (unreleased, language-gaps C2).
    /// A `lambda` gets its parameter/return types from the expected
    /// `closure(...) -> ...` or `fn(...) -> ...` type; the surrounding
    /// container forms propagate the expectation to their elements so
    /// `f: closure(int) -> int = lambda x: x + 1` and
    /// `fs: [closure(int) -> int; 2] = [lambda x: x + 1, lambda x: x * 2]`
    /// both work without spelling the types twice.
    /// True only for a call to the BUILT-IN typed-hole constructor `todo(...)`.
    /// A user function/generic/type named `todo`, or a local/parameter that
    /// shadows the name, is an ordinary callable and gets no hole semantics.
    fn is_builtin_todo_call(&self, expr: &Expr, scopes: &Scopes) -> bool {
        let Expr::Call { name, .. } = expr else { return false };
        name == "todo"
            && !self.sigs.contains_key(name)
            && !self.generics.contains_key(name)
            && !self.structs.contains_key(name)
            && !self.enums.contains_key(name)
            && !self.traits.contains_key(name)
            && !scopes.contains_key(name)
    }

    fn check_expr_expected(&mut self, expr: &Expr, scopes: &mut Scopes, expected: Option<&Type>) -> Result<Type, Diag> {
        // typed hole: the BUILT-IN `todo("message")` is a bottom/diverging
        // placeholder — it checks against any expected type, records a W002
        // warning naming the expected type, and traps at runtime. A user
        // definition/shadowing named `todo` is an ordinary callable, not a hole.
        if self.is_builtin_todo_call(expr, scopes) {
            let Expr::Call { args, pos, .. } = expr else { unreachable!() };
            if args.len() != 1 || !matches!(args[0].value, Expr::Str(..)) {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, "todo() takes exactly one string message: todo(\"what is missing\")"));
            }
            let Expr::Str(msg, _) = &args[0].value else { unreachable!() };
            let ty = expected.cloned().unwrap_or(Type::Int);
            crate::push_warning(Diag::warn(
                "type",
                self.cur_file,
                pos.line,
                pos.col,
                "W002",
                format!("typed hole (expected {ty}): {msg}"),
            ));
            self.hole_types.insert(expr as *const Expr as usize, ty.clone());
            return Ok(ty);
        }
        // `T` widens into `T | None`: a lambda is a plain T value, so an
        // expected nullable closure still gives it the inner closure context.
        if let Some(Type::Opt(inner)) = expected {
            if matches!(expr, Expr::Lambda { .. }) {
                return self.check_lambda(expr, scopes, Some(inner));
            }
        }
        match expr {
            Expr::Lambda { .. } => self.check_lambda(expr, scopes, expected),
            Expr::IfExp { then_expr, cond, else_expr, pos } => {
                self.check_if_exp(then_expr, cond, else_expr, *pos, scopes, expected)
            }
            Expr::ArrayLit { elems, pos, .. }
                if matches!(expected, Some(Type::Array { .. })) && expected.is_some_and(mentions_callable) =>
            {
                let Type::Array { elem, len } = expected.unwrap() else { unreachable!() };
                if elems.len() != *len {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                        "array literal has {} element(s), but the expected type has length {len}",
                        elems.len()
                    )));
                }
                for e in elems {
                    let t = self.check_expr_expected(e, scopes, Some(elem))?;
                    if !assignable(elem, &t) {
                        return Err(self.err("E_TYPE_002", e.pos().line, e.pos().col, format!(
                            "array element must be {elem}, found {t}"
                        )));
                    }
                }
                Ok(Type::Array { elem: elem.clone(), len: *len })
            }
            Expr::DictLit { entries, .. }
                if matches!(expected, Some(Type::Dict(_))) && expected.is_some_and(mentions_callable) =>
            {
                let Type::Dict(val) = expected.unwrap() else { unreachable!() };
                for (k, v) in entries {
                    let kt = self.check_expr(k, scopes)?;
                    if kt != Type::Str {
                        return Err(self.err("E_TYPE_002", k.pos().line, k.pos().col, format!("dict keys must be strings, found {kt}")));
                    }
                    let vt = self.check_expr_expected(v, scopes, Some(val))?;
                    if !assignable(val, &vt) {
                        return Err(self.err("E_TYPE_002", v.pos().line, v.pos().col, format!(
                            "dict value must be {val}, found {vt}"
                        )));
                    }
                }
                Ok(Type::Dict(val.clone()))
            }
            Expr::TupleLit { elems, pos }
                if matches!(expected, Some(Type::Tuple(_))) && expected.is_some_and(mentions_callable) =>
            {
                let Type::Tuple(want) = expected.unwrap() else { unreachable!() };
                if elems.len() != want.len() {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                        "tuple has {} element(s), but the expected type has {}",
                        elems.len(),
                        want.len()
                    )));
                }
                for (e, w) in elems.iter().zip(want) {
                    let t = self.check_expr_expected(e, scopes, Some(w))?;
                    if !assignable(w, &t) {
                        return Err(self.err("E_TYPE_002", e.pos().line, e.pos().col, format!(
                            "tuple element must be {w}, found {t}"
                        )));
                    }
                }
                Ok(Type::Tuple(want.clone()))
            }
            _ => self.check_expr_inner(expr, scopes),
        }
    }

    fn check_expr_inner(&mut self, expr: &Expr, scopes: &mut Scopes) -> Result<Type, Diag> {
        match expr {
            // `ref e` is not a value (unreleased, A1). It is accepted in
            // exactly two places, each checked where it is legal: a `ref`
            // parameter's argument (`check_arg_against`) and the right side
            // of a reference binding (`Stmt::Let`). Reaching here means it
            // was written somewhere else — an array, a call that takes a
            // value, a return, a condition — and every one of those would
            // let the reference outlive the object it names.
            Expr::RefOf { pos, .. } => Err(self.err("E_TYPE_006", 
                pos.line,
                pos.col,
                "`ref x` is only valid as the argument of a `ref` parameter or as the value bound to a `ref` variable (`r = ref x`)",
            )),
            Expr::Lambda { pos, .. } => Err(Diag::internal_at(
                self.cur_file,
                pos.line,
                pos.col,
                "internal error: lambda expression reached the checker without an expected type",
            )),
            Expr::SizeOf { ty, pos } => {
                // sizeof(T) (unreleased): the C representation's byte size.
                // void/None have no value representation; an uninferred
                // generic length has no size until instantiation.
                if matches!(ty, Type::Void | Type::None) {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("sizeof({ty}) is not defined ({ty} has no value representation)")));
                }
                if has_generic_len(ty) {
                    return Err(self.err("E_TYPE_007", pos.line, pos.col, "sizeof needs a concrete array length (the generic length is only known at the call site)"));
                }
                resolve_ty(ty, self.structs).map_err(|m| self.err("E_TYPE_003", pos.line, pos.col, format!("sizeof: {m}")))?;
                Ok(Type::Int)
            }
            Expr::Cast { expr: inner, to, pos } => {
                // no type of a conversion may carry a reference: a reference
                // is BOUND to a live object (`r = ref x`), never produced by
                // a conversion — and a function-pointer type that named one
                // would promise a `ref` at the call site that an indirect
                // call has no way to enforce
                if contains_ref(to) {
                    return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                        "`ref` cannot be a cast target: a reference is bound to an object with `r = ref x`, never produced by a conversion (`{to}`)"
                    )));
                }
                let from = self.check_expr(inner, scopes)?;
                let ok = matches!(
                    (&from, to),
                    (Type::Int, Type::Float)
                        | (Type::Float, Type::Int)
                        | (Type::Int, Type::Int)
                        | (Type::Float, Type::Float)
                        | (Type::Bool, Type::Bool)
                        | (Type::Str, Type::Str)
                        | (Type::Bool, Type::Int)
                        | (Type::Int, Type::Bool)
                        // v0.40.0: `as` is also the re-interpretation escape
                        // hatch — an int address becomes a callable function
                        // pointer and back (a COM vtable slot, a Win32 thunk)
                        | (Type::Int, Type::FnPtr { .. })
                        | (Type::FnPtr { .. }, Type::Int)
                );
                if !ok {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("invalid cast from {from} to {to}")));
                }
                Ok(to.clone())
            }
            Expr::Int(..) => Ok(Type::Int),
            Expr::Float(..) => Ok(Type::Float),
            Expr::Str(..) => Ok(Type::Str),
            Expr::Bool(..) => Ok(Type::Bool),
            Expr::NoneLit(..) => Ok(Type::None),
            Expr::Var { name, pos } => match scopes.get(name).cloned() {
                // A `ref T` variable used as a value IS the object it names
                // (unreleased, A1): every read below sees `T`, so operators,
                // calls, field access and indexing need no ref arm at all.
                // Writing through it is `Stmt::Let`/`Stmt::Assign` on the same
                // name; the reference itself shows only in `ref p` and in a
                // `ref` argument, which read the declaration directly.
                Some(Type::Ref(inner)) => {
                    self.require_bound(name, *pos)?;
                    self.local_reads.insert(name.clone());
                    Ok((*inner).clone())
                }
                Some(t) => {
                    // W001: reading a local counts as a use. `x += e` reaches
                    // here through the parser's desugaring (`x = x + e`), so
                    // augmented assignment counts too.
                    self.local_reads.insert(name.clone());
                    Ok(t)
                }
                // a bare TRAIT name is a type, not a value (unreleased, C4
                // residual): say what to write instead of "unknown variable"
                None if self.traits.contains_key(name) => Err(self.err("E_TYPE_003", 
                    pos.line,
                    pos.col,
                    format!(
                        "'{name}' is a trait, not a value: bind a concrete struct to a trait-typed variable (`s: {name} = ...`), pass one to a generic `where T: {name}`, or call a method on a trait-typed value"
                    ),
                )),
                // a bare function name in value position is its address
                // (v0.40.0): `cb = handler` yields a function pointer typed by
                // the declaration. Locals shadow globals because `scopes` is
                // consulted first.
                None => match self.sigs.get(name) {
                    Some(sig) => {
                        // a function with a `ref` parameter cannot be a
                        // value: its function-pointer type would have to
                        // carry `ref`, and an indirect call cannot enforce
                        // the `ref x` spelling at the call site
                        if sig.params.iter().any(|p| matches!(p, Type::Ref(_))) {
                            return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                                "function '{name}' takes a reference parameter, so it cannot be used as a value (a function-pointer type cannot carry `ref`)"
                            )));
                        }
                        Ok(Type::FnPtr {
                            ret: Box::new(sig.ret.clone()),
                            params: sig.params.clone(),
                        })
                    }
                    None => Err(self.err("E_TYPE_003", pos.line, pos.col, format!("unknown variable '{name}'"))),
                },
            },
            Expr::Index { arr, idx, pos } => {
                let at = self.check_expr(arr, scopes)?;
                let it = self.check_expr(idx, scopes)?;
                match at {
                    Type::Array { elem, .. } => {
                        if it != Type::Int {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("array index must be int, found {it}")));
                        }
                        Ok(*elem)
                    }
                    // a dict index is a STRING key, and a missing one raises
                    // at runtime (v0.40.0)
                    Type::Dict(val) => {
                        if it != Type::Str {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("dict key must be a string, found {it}")));
                        }
                        Ok(*val)
                    }
                    // a set has no index at all (unreleased, E7): membership is
                    // `x in s`, insertion is `set_add(s, x)`
                    Type::Set(_) => Err(self.err("E_TYPE_002", pos.line, pos.col, "cannot index a set: it has no positions (test membership with `x in s`, add with `set_add(s, x)`)" )),
                    // `s[i]` on a string is ONE BYTE as a string (v0.51.2),
                    // the same byte-wise contract `len(s)` already has.
                    Type::Str => {
                        if it != Type::Int {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("string index must be int, found {it}")));
                        }
                        Ok(Type::Str)
                    }
                    // `t[N]` on a tuple (unreleased): the index must be a
                    // LITERAL in range, because the element type differs per
                    // index and a dynamic index has no static type
                    Type::Tuple(elems) => {
                        let dynamic = || {
                            self.err("E_TYPE_011", 
                                pos.line,
                                pos.col,
                                "a tuple element needs a literal index (t[0]): a dynamic index has no static type",
                            )
                        };
                        let raw = match idx.as_ref() {
                            Expr::Int(v, _) => *v,
                            Expr::Unary { op: UnOp::Neg, expr, .. } => match expr.as_ref() {
                                Expr::Int(v, _) => -v,
                                _ => return Err(dynamic()),
                            },
                            _ => return Err(dynamic()),
                        };
                        // `t[-1]` is the last element, mirroring `s[-1]`
                        let n = if raw < 0 { raw + elems.len() as i64 } else { raw };
                        if n < 0 || n as usize >= elems.len() {
                            return Err(self.err("E_TYPE_011", 
                                pos.line,
                                pos.col,
                                format!("tuple index {raw} is out of range (the tuple has {} elements)", elems.len()),
                            ));
                        }
                        Ok(elems[n as usize].clone())
                    }
                    other => Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot index a value of type {other} (only [T; N] arrays, dicts, tuples and strings are indexable)"))),
                }
            }
            Expr::Slice { base, from, to, pos } => {
                let bt = self.check_expr(base, scopes)?;
                if bt != Type::Str {
                    return Err(self.err("E_TYPE_002", pos.line, pos.col, slice_msg(&bt)));
                }
                for bound in [from, to].into_iter().flatten() {
                    let t = self.check_expr(bound, scopes)?;
                    if t != Type::Int {
                        return Err(self.err("E_TYPE_002", bound.pos().line, bound.pos().col, format!("slice bound must be int, found {t}")));
                    }
                }
                Ok(Type::Str)
            }
            Expr::Field { obj, name, pos } => {
                let ot = self.check_expr(obj, scopes)?;
                if let Some(tname) = is_trait_type(&ot, self.traits) {
                    return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                        "cannot access field '{name}' on trait value {tname}: a trait value is opaque — call a method declared by trait '{tname}' instead"
                    )));
                }
                match field_type(&ot, name, self.structs) {
                    Some(fty) => Ok(fty.clone()),
                    None => Err(self.err("E_TYPE_003", pos.line, pos.col, format!("type {ot} has no field '{name}'"))),
                }
            }
            Expr::ArrayLit { elems, pos, .. } => {
                if elems.is_empty() {
                    return Err(self.err("E_TYPE_011", pos.line, pos.col, "empty array literals are not allowed"));
                }
                let first = self.check_expr(&elems[0], scopes)?;
                let mut elem = first.clone();
                // v0.40.0: `[1, None, 3]` infers `[int | None; 3]` — the one
                // nullable join the language makes implicitly, because a
                // literal is where absence shows up in practice. The
                // unreleased C4 residual adds a second join: a concrete
                // struct and a trait it implements join at the trait, so
                // `[s, c]` (s: Shape, c: Circle) is a `[Shape; 2]` and the
                // concrete element is boxed.
                if elems.len() > 1 {
                    let mut saw_none = first == Type::None;
                    let mut inner: Option<Type> = if first == Type::None { None } else { Some(first) };
                    for e in &elems[1..] {
                        let t = self.check_expr(e, scopes)?;
                        if t == Type::None {
                            saw_none = true;
                        } else if let Some(prev) = &inner {
                            if *prev != t {
                                if let Some(w) = self.join_types(prev, &t) {
                                    inner = Some(w);
                                } else {
                                    return Err(self.err("E_TYPE_002", e.pos().line, e.pos().col, format!("array literal elements must share one type: found {prev} and {t}")));
                                }
                            }
                        } else {
                            inner = Some(t);
                        }
                    }
                    elem = match (saw_none, inner) {
                        (true, Some(t)) => Type::Opt(Box::new(t)),
                        (true, None) => Type::None,
                        (false, Some(t)) => t,
                        (false, None) => unreachable!(),
                    };
                }
                Ok(Type::Array { elem: Box::new(elem), len: elems.len() })
            }
            Expr::TupleLit { elems, pos } => {
                // `(a, b)` (unreleased): element types are positional and may
                // differ — that is what makes a tuple a tuple. Void has no
                // value and None only exists inside a nullable, so neither can
                // be an element.
                let mut tys = Vec::with_capacity(elems.len());
                for e in elems {
                    let t = self.check_expr(e, scopes)?;
                    if t == Type::Void || t == Type::None {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{t} cannot be a tuple element")));
                    }
                    tys.push(t);
                }
                Ok(Type::Tuple(tys))
            }
            Expr::Comp { dict, key, expr, var, iter, cond, pos } => {
                // `[e for v in a]` / `{k: v for v in src [if p]}` (unreleased)
                let st = self.check_expr(iter, scopes)?;
                let (elem_ty, len) = match &st {
                    Type::Array { elem, len } => ((**elem).clone(), Some(*len)),
                    Type::Dict(_) | Type::Str if *dict => (Type::Str, None),
                    other => {
                        let what = if *dict { "an array, a dict or a string" } else { "an array" };
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("a comprehension iterates {what}, found {other}")));
                    }
                };
                if cond.is_some() && !*dict {
                    return Err(self.err("E_TYPE_011", 
                        pos.line,
                        pos.col,
                        "a list comprehension cannot filter: an array's length is part of its type, so `[x for x in a if p]` has no type to return (use a dict comprehension or an explicit loop)",
                    ));
                }
                if scopes.contains_key(var) {
                    return Err(self.err("E_TYPE_001", 
                        pos.line,
                        pos.col,
                        format!("the comprehension variable '{var}' is already declared in this function; give it a fresh name"),
                    ));
                }
                scopes.insert(var.clone(), elem_ty.clone());
                let body_ty: Result<Type, Diag> = if *dict {
                    match key.as_deref() {
                        Some(k) => match self.check_expr(k, scopes) {
                            Err(e) => Err(e),
                            Ok(kt) if kt != Type::Str => Err(self.err("E_TYPE_002", 
                                k.pos().line,
                                k.pos().col,
                                format!("dict comprehension keys must be strings, found {kt}"),
                            )),
                            Ok(_) => match self.check_expr(expr, scopes) {
                                Err(e) => Err(e),
                                Ok(vt) if vt == Type::Void || vt == Type::None => Err(self.err("E_TYPE_002", 
                                    expr.pos().line,
                                    expr.pos().col,
                                    format!("a dict cannot hold a {vt} value"),
                                )),
                                Ok(vt) => Ok(Type::Dict(Box::new(vt))),
                            },
                        },
                        None => Err(Diag::internal_at(self.cur_file, pos.line, pos.col, "internal: dict comprehension without a key")),
                    }
                } else {
                    match self.check_expr(expr, scopes) {
                        Err(e) => Err(e),
                        Ok(t) if t == Type::Void || t == Type::None => Err(self.err("E_TYPE_002", 
                            expr.pos().line,
                            expr.pos().col,
                            format!("a {t} cannot be a list element"),
                        )),
                        Ok(t) => Ok(Type::Array { elem: Box::new(t), len: len.expect("array source") }),
                    }
                };
                let cond_ok = match (body_ty.is_ok(), cond.as_deref()) {
                    (true, Some(c)) => match self.check_expr(c, scopes) {
                        Err(e) => Err(e),
                        Ok(t) if t != Type::Bool => Err(self.err("E_TYPE_002", 
                            c.pos().line,
                            c.pos().col,
                            format!("a comprehension filter must be bool, found {t}"),
                        )),
                        Ok(_) => Ok(()),
                    },
                    _ => Ok(()),
                };
                scopes.remove(var);
                let ty = body_ty?;
                cond_ok?;
                Ok(ty)
            }
            Expr::ArrayRep { elem, count, pos, .. } => {
                if *count == 0 {
                    return Err(self.err("E_TYPE_011", pos.line, pos.col, "array replication count must be positive"));
                }
                let t = self.check_expr(elem, scopes)?;
                Ok(Type::Array { elem: Box::new(t), len: *count })
            }
            Expr::DictLit { entries, pos, .. } => {
                // dict literal (v0.40.0): string keys, one value type
                let mut val: Option<Type> = None;
                for (k, v) in entries {
                    let kt = self.check_expr(k, scopes)?;
                    if kt != Type::Str {
                        return Err(self.err("E_TYPE_002", k.pos().line, k.pos().col, format!("dict keys must be strings, found {kt}")));
                    }
                    let vt = self.check_expr(v, scopes)?;
                    if vt == Type::Void {
                        return Err(self.err("E_TYPE_002", v.pos().line, v.pos().col, "a dict cannot hold a void value"));
                    }
                    match &val {
                        Some(prev) if *prev != vt => {
                            return Err(self.err("E_TYPE_002", v.pos().line, v.pos().col, format!("dict values must share one type: found {prev} and {vt}")))
                        }
                        _ => val = Some(vt),
                    }
                }
                // `{}` alone cannot infer its value type; `dict()` is not a
                // thing, so an empty literal is only valid with an annotation
                let _ = pos;
                match val {
                    Some(v) => Ok(Type::Dict(Box::new(v))),
                    None => Err(self.err("E_TYPE_011", pos.line, pos.col, "an empty dict literal needs an annotation: d: dict[int] = {}")),
                }
            }
            Expr::SetLit { elems, pos, .. } => {
                // set literal (unreleased, language-gaps E7): one comparable
                // element type (int / float / bool / string). `{a, b}` and
                // `{a}` are sets; `{}` reaches this arm only without an
                // annotation, where the element type is unknowable.
                if elems.is_empty() {
                    return Err(self.err("E_TYPE_011", pos.line, pos.col, "an empty set literal needs an annotation: s: set[int] = {}"));
                }
                let first = self.check_expr(&elems[0], scopes)?;
                let comparable = matches!(first, Type::Int | Type::Float | Type::Bool | Type::Str);
                if !comparable {
                    return Err(self.err("E_TYPE_002", 
                        elems[0].pos().line,
                        elems[0].pos().col,
                        format!("a set element must be int, float, bool or string, found {first}"),
                    ));
                }
                for e in &elems[1..] {
                    let t = self.check_expr(e, scopes)?;
                    if t != first {
                        return Err(self.err("E_TYPE_002", 
                            e.pos().line,
                            e.pos().col,
                            format!("set literal elements must share one type: found {first} and {t}"),
                        ));
                    }
                }
                Ok(Type::Set(Box::new(first)))
            }
            Expr::StructLit { name, fields, pos, .. } => {
                if self.traits.contains_key(name) {
                    return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                        "cannot construct trait '{name}': a trait value comes from a concrete struct that implements it (`impl {name} for SomeStruct:`), e.g. `s: {name} = SomeStruct(...)`"
                    )));
                }
                let layout = self.structs.get(name).ok_or_else(|| self.err("E_TYPE_003", pos.line, pos.col, format!("unknown struct '{name}'")))?;
                // every field exactly once (any order), types must match
                for (fname, fexpr) in fields {
                    let fty = layout
                        .field_type(fname)
                        .ok_or_else(|| self.err("E_TYPE_003", fexpr.pos().line, fexpr.pos().col, format!("struct '{name}' has no field '{fname}'")))?;
                    let t = self.check_expr(fexpr, scopes)?;
                    if !self.assignable(fty, &t) {
                        let note = self.trait_mismatch_note(fty, &t).unwrap_or_default();
                        return Err(self.err("E_TYPE_002", fexpr.pos().line, fexpr.pos().col, format!(
                                "field '{fname}' of '{name}' must be {fty}, found {t}{note}"
                            )));
                    }
                }
                if fields.len() != layout.fields.len() {
                    let provided: HashSet<&str> = fields.iter().map(|f| f.0.as_str()).collect();
                    let missing: Vec<String> = layout
                        .fields
                        .iter()
                        .filter(|(n, _)| !provided.contains(n.as_str()))
                        .map(|(n, _)| n.clone())
                        .collect();
                    return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                            "struct literal '{}' is missing field(s): {}",
                            name,
                            missing.join(", ")
                        )));
                }
                // duplicate field names in the literal (the error points at
                // the first occurrence, as before)
                let mut seen: HashMap<&str, usize> = HashMap::new();
                for (i, (fname, _)) in fields.iter().enumerate() {
                    if let Some(&first) = seen.get(fname.as_str()) {
                        let fpos = fields[first].1.pos();
                        return Err(self.err("E_TYPE_001", fpos.line, fpos.col, format!("field '{fname}' given more than once in struct literal")));
                    }
                    seen.insert(fname.as_str(), i);
                }
                Ok(Type::Struct(name.clone()))
            }
            // `p.norm(args)` — a METHOD CALL (unreleased, language-gaps C4).
            // A method is a top-level function declared `def Point.norm(
            // self: Point, ...)`; the receiver's struct type picks the
            // function `Point.norm`. The receiver is an ORDINARY value
            // argument (value semantics stay the default): `self` is the
            // first parameter, passed by value, and a method that must write
            // to the caller's object returns the new value or works on a heap
            // handle — the same rules as every other function. A `ref`
            // receiver is refused by name (see the `ref` check in pass 1):
            // `f(ref x)` spells the word at the call, and `p.m()` does not.
            Expr::MethodCall { recv, name, args, pos, .. } => {
                // enum variant construction (unreleased, language-gaps B1):
                // `Shape.Circle(1.5)` parses as a method call on the bare name
                // `Shape` — when that names an enum in scope (not a local
                // variable), it is a VARIANT construction, not a method call.
                if let Expr::Var { name: rname, .. } = recv.as_ref() {
                    if !scopes.contains_key(rname) {
                        if let Some(einfo) = self.enums.get(rname).cloned() {
                            let Some((_, fields)) = einfo.variant(name) else {
                                return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                                    "enum '{rname}' has no variant '{name}'"
                                )));
                            };
                            if args.iter().any(|a| a.name.is_some()) {
                                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                    "enum variant '{rname}.{name}' takes positional arguments only"
                                )));
                            }
                            if args.len() != fields.len() {
                                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                    "variant '{rname}.{name}' expects {} argument(s), found {}",
                                    fields.len(),
                                    args.len()
                                )));
                            }
                            for (i, a) in args.iter().enumerate() {
                                let want = fields[i].1.clone();
                                self.check_arg_against(&a.value, &want, i, &format!("{rname}.{name}"), scopes)?;
                            }
                            return Ok(Type::Struct(rname.clone()));
                        }
                    }
                }
                let rt = self.check_expr(recv, scopes)?;
                // `s.m(args)` where `s: SomeTrait` (unreleased, C4 residual):
                // a TRAIT-typed value is opaque — the call is resolved against
                // the trait's declared methods and dispatched at runtime
                // through the box's vtable. The call_map entry carries the
                // `@trait:<Trait>:<method>` marker so codegen emits the
                // dispatch helper instead of a direct call.
                if let Some(tname) = is_trait_type(&rt, self.traits) {
                    let tinfo = self.traits.get(&tname).cloned().expect("trait in table");
                    let Some(tm) = tinfo.methods.iter().find(|m| m.name == *name).cloned() else {
                        let declared: Vec<String> = tinfo.methods.iter().map(|m| format!("'{}'", m.name)).collect();
                        return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                            "trait '{tname}' has no method '{name}' (declared methods: {}); a trait value is opaque — only the trait's own methods can be called on it",
                            declared.join(", ")
                        )));
                    };
                    if args.iter().any(|a| a.name.is_some()) {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("method '{name}' takes positional arguments only")));
                    }
                    if args.len() != tm.params.len() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                            "method '{name}' of trait '{tname}' expects {} argument(s), found {}",
                            tm.params.len(),
                            args.len()
                        )));
                    }
                    for (i, a) in args.iter().enumerate() {
                        let want = tm.params[i].1.clone();
                        self.check_arg_against(&a.value, &want, i, &format!("{tname}.{name}"), scopes)?;
                    }
                    self.call_map.insert(expr as *const Expr as usize, format!("@trait:{tname}:{name}"));
                    return Ok(tm.ret);
                }
                let mname = match &rt {
                    Type::Struct(s) => format!("{s}.{name}"),
                    other => {
                        return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                            "cannot call method '{name}' on a value of type {other}: methods are declared on a struct type (`def Type.{name}(self: Type, ...)`)"
                        )))
                    }
                };
                let ret = self.check_method_call(&mname, &rt, name, recv, args, pos, scopes)?;
                // the emitter needs the resolved flat name (the receiver's
                // type may not be spelled in the call itself) — the same
                // address-keyed table generic calls use
                self.call_map.insert(expr as *const Expr as usize, mname);
                Ok(ret)
            }
            Expr::Call { name, args, pos, .. } => {
                // enum variant construction (unreleased, language-gaps B1):
                // `Shape.Circle(1.5)` — a dotted name `Enum.Variant` whose
                // first segment is an enum in the table. Variant fields are
                // POSITIONAL at construction.
                if let Some((ename, vname)) = name.split_once('.') {
                    if let Some(einfo) = self.enums.get(ename).cloned() {
                        let Some((_, fields)) = einfo.variant(vname) else {
                            return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                                "enum '{ename}' has no variant '{vname}'"
                            )));
                        };
                        if args.iter().any(|a| a.name.is_some()) {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                "enum variant '{ename}.{vname}' takes positional arguments only"
                            )));
                        }
                        if args.len() != fields.len() {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                "variant '{ename}.{vname}' expects {} argument(s), found {}",
                                fields.len(),
                                args.len()
                            )));
                        }
                        for (i, a) in args.iter().enumerate() {
                            let want = fields[i].1.clone();
                            self.check_arg_against(&a.value, &want, i, name, scopes)?;
                        }
                        return Ok(Type::Struct(ename.to_string()));
                    }
                }
                // `Any` builtins (unreleased, language-gaps B1): a boxed
                // runtime-tagged scalar.
                if name == "any_wrap" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "any_wrap expects exactly 1 positional argument (a scalar value)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if !t.is_printable() {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                            "any_wrap takes an int, float, bool or string, found {t}"
                        )));
                    }
                    return Ok(Type::Any);
                }
                if name == "any_tag" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "any_tag expects exactly 1 positional argument (an Any)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Any {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("any_tag expects Any, found {t}")));
                    }
                    // "int" / "float" / "bool" / "string"
                    return Ok(Type::Str);
                }
                if name == "any_int" || name == "any_float" || name == "any_bool" || name == "any_str" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument (an Any)")));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Any {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects Any, found {t}")));
                    }
                    let ret = if name == "any_int" {
                        Type::Int
                    } else if name == "any_float" {
                        Type::Float
                    } else if name == "any_bool" {
                        Type::Bool
                    } else {
                        Type::Str
                    };
                    return Ok(ret);
                }
                // runtime reflection (unreleased, language-gaps A4): type
                // metadata queries, value-level struct field access and the
                // boxed ReflectValue layer. Routed BEFORE user signatures —
                // the names are reserved builtins, exactly like `len`.
                if let Some(t) = self.check_reflection_call(name, args, *pos, scopes)? {
                    return Ok(t);
                }
                // builtins first (they are not in the function table)
                // assert / exit / command-line arguments (v0.42.0)
                if name == "assert" {
                    if args.is_empty() || args.len() > 2 || args.iter().any(|a| a.name.is_some()) {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "assert expects (condition: bool[, message: string])"));
                    }
                    let ct = self.check_expr(&args[0].value, scopes)?;
                    if ct != Type::Bool {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("assert condition must be bool, found {ct}")));
                    }
                    if args.len() == 2 {
                        let mt = self.check_expr(&args[1].value, scopes)?;
                        if mt != Type::Str {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("assert message must be string, found {mt}")));
                        }
                    }
                    return Ok(Type::Void);
                }
                if name == "exit" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "exit expects exactly 1 positional argument (code: int)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Int {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("exit code must be int, found {t}")));
                    }
                    return Ok(Type::Void);
                }
                if name == "argc" {
                    if !args.is_empty() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "argc expects no arguments"));
                    }
                    return Ok(Type::Int);
                }
                if name == "arg" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "arg expects exactly 1 positional argument (index: int)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Int {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("arg index must be int, found {t}")));
                    }
                    return Ok(Type::Str);
                }
                if name == "print" {
                    // v0.51.0: Python's `print` takes any number of values and
                    // separates them with one space; `print()` prints an empty
                    // line. Keyword arguments (`sep=`/`end=`) stay refused —
                    // they would be the first keyword arguments in the
                    // language, and half of them is not a feature, it is a
                    // question.
                    if args.iter().any(|a| a.name.is_some()) {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "print takes positional arguments only"));
                    }
                    for a in args {
                        let t = self.check_expr(&a.value, scopes)?;
                        if !t.is_printable() {
                            return Err(self.err("E_TYPE_002", a.value.pos().line, a.value.pos().col, format!("print requires int, float, bool, or string, found {t}")));
                        }
                    }
                    return Ok(Type::Void);
                }
                if name == "len" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "len expects exactly 1 positional argument"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if !matches!(t, Type::Array { .. } | Type::Str | Type::Dict(_) | Type::Set(_)) {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("len requires an array, string, dict or set, found {t}")));
                    }
                    return Ok(Type::Int);
                }
                // set operations (unreleased, language-gaps E7): one element
                // type, all comparable — the same comparability the `in`
                // operator uses.
                if name == "set_add" || name == "set_has" || name == "set_del" {
                    let ok_args = args.len() == 2 && args.iter().all(|a| a.name.is_none());
                    if !ok_args {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (set, element)")));
                    }
                    let st = self.check_expr(&args[0].value, scopes)?;
                    let et = self.check_expr(&args[1].value, scopes)?;
                    let Type::Set(elem) = st.clone() else {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} requires a set, found {st}")));
                    };
                    if et != *elem {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} element must be {}, found {et}", elem)));
                    }
                    if name == "set_add" || name == "set_del" {
                        return Ok(Type::Bool);
                    }
                    return Ok(Type::Bool);
                }
                if name == "set_len" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "set_len expects exactly 1 positional argument (s: set)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if !matches!(t, Type::Set(_)) {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("set_len requires a set, found {t}")));
                    }
                    return Ok(Type::Int);
                }
                if name == "set_clear" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "set_clear expects exactly 1 positional argument (s: set)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if !matches!(t, Type::Set(_)) {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("set_clear requires a set, found {t}")));
                    }
                    return Ok(Type::Void);
                }
                if name == "set_union" || name == "set_intersect" || name == "set_diff" {
                    let ok_args = args.len() == 2 && args.iter().all(|a| a.name.is_none());
                    if !ok_args {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (set, set)")));
                    }
                    let a = self.check_expr(&args[0].value, scopes)?;
                    let b = self.check_expr(&args[1].value, scopes)?;
                    if a != b || !matches!(a, Type::Set(_)) {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} requires two sets of the same element type, found {a} and {b}")));
                    }
                    return Ok(a);
                }
                // dict membership / deletion (v0.40.0)
                if name == "dict_has" || name == "dict_del" {
                    let ok_args = args.len() == 2 && args.iter().all(|a| a.name.is_none());
                    if !ok_args {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (dict, key)")));
                    }
                    let dt = self.check_expr(&args[0].value, scopes)?;
                    let kt = self.check_expr(&args[1].value, scopes)?;
                    if !matches!(dt, Type::Dict(_)) {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} requires a dict, found {dt}")));
                    }
                    if kt != Type::Str {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} key must be a string, found {kt}")));
                    }
                    return Ok(Type::Bool);
                }
                if name == "str" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "str expects exactly 1 positional argument"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if !t.is_printable() {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot convert {t} to string")));
                    }
                    return Ok(Type::Str);
                }
                // f-string format specifiers (unreleased): the parser lowers
                // `f"{x:.2f}"` to `str_fmt(x, ".2f")`. The spec is a
                // COMPILE-TIME string literal, validated against the value's
                // type here and re-parsed by codegen into a C format it
                // builds itself (never the literal spec text).
                if name == "str_fmt" {
                    if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "str_fmt expects (value, spec)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    let spec = match &args[1].value {
                        Expr::Str(s, _) => s.as_str(),
                        other => {
                            let p = other.pos();
                            return Err(self.err("E_TYPE_004", p.line, p.col, "an f-string format specifier must be literal text"));
                        }
                    };
                    match t {
                        Type::Float => {
                            crate::fmt_spec::parse_float(spec).map_err(|m| self.err("E_TYPE_012", pos.line, pos.col, m))?;
                        }
                        Type::Int => {
                            crate::fmt_spec::parse_int(spec).map_err(|m| self.err("E_TYPE_012", pos.line, pos.col, m))?;
                        }
                        other => {
                            return Err(self.err("E_TYPE_002", 
                                pos.line,
                                pos.col,
                                format!("a format specifier needs an int or float, found {other}"),
                            ))
                        }
                    }
                    return Ok(Type::Str);
                }
                // explicit scalar conversions (lowered to Expr::Cast semantics
                // at codegen): to_int(x) truncates toward zero, to_float(x)
                // widens (int/float are type keywords, so the builtins carry
                // a to_ prefix)
                if name == "to_int" || name == "to_float" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument")));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    // to_int on a function pointer yields its raw address
                    // (v0.40.0) — the escape hatch that feeds a COM vtable or
                    // any other runtime-resolved call slot.
                    if name == "to_int" && matches!(t, Type::FnPtr { .. }) {
                        return Ok(Type::Int);
                    }
                    if !matches!(t, Type::Int | Type::Float | Type::Bool) {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name}() requires int, float, or bool, found {t}")));
                    }
                    return Ok(if name == "to_int" { Type::Int } else { Type::Float });
                }
                // float <-> IEEE-754 bit pattern (unreleased, language-gaps
                // D4). `to_bits(float) -> int` is the sign/exponent/mantissa
                // word; `from_bits(int) -> float` reinterprets any 64 bits as
                // a double. This is the missing half of the numeric library
                // story: with `inf`/`nan` literals and these two, a program
                // can build and inspect any IEEE value (subnormals included)
                // without an extern.
                if name == "to_bits" || name == "from_bits" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument")));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    let want = if name == "to_bits" { Type::Float } else { Type::Int };
                    if t != want {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name}() requires {want}, found {t}")));
                    }
                    return Ok(if name == "to_bits" { Type::Int } else { Type::Float });
                }
                // raw memory primitives (the self-hosting escape hatch):
                // addresses are plain `int` (pointer-sized); use with care
                if name == "load_i64" || name == "load_f64" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument (address: int)")));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Int {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} address must be int, found {t}")));
                    }
                    if name == "load_f64" {
                        return Ok(Type::Float);
                    }
                    return Ok(Type::Int);
                }
                if name == "load_u8" || name == "store_u8" {
                    // byte access with offset; the base may be an `int`
                    // address or a `string` (bytes of the string)
                    let want_args = if name == "load_u8" { 2 } else { 3 };
                    if args.len() != want_args || args.iter().any(|a| a.name.is_some()) {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                "{name} expects ({}, offset: int{})",
                                if name == "load_u8" { "base: int|string)" } else { "base: int|string, value: int)" },
                                if name == "store_u8" { ")" } else { "" }
                            )));
                    }
                    let bt = self.check_expr(&args[0].value, scopes)?;
                    let ot = self.check_expr(&args[1].value, scopes)?;
                    if (bt != Type::Int && bt != Type::Str) || ot != Type::Int {
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} base/offset must be (int|string, int), found ({bt}, {ot})")));
                    }
                    if name == "store_u8" {
                        let vt = self.check_expr(&args[2].value, scopes)?;
                        if vt != Type::Int {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("store_u8 value must be int, found {vt}")));
                        }
                        return Ok(Type::Void);
                    }
                    return Ok(Type::Int);
                }
                if name == "store_i64" || name == "store_f64" {
                    if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (address: int, value)")));
                    }
                    let at = self.check_expr(&args[0].value, scopes)?;
                    let vt = self.check_expr(&args[1].value, scopes)?;
                    let want = if name == "store_f64" { Type::Float } else { Type::Int };
                    if at != Type::Int || vt != want {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (int, {}), found ({at}, {vt})", want)));
                    }
                    return Ok(Type::Void);
                }
                if name == "target_os" {
                    // compile-time platform query: "windows" | "linux" | "macos" | "other"
                    if !args.is_empty() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "target_os expects no arguments"));
                    }
                    return Ok(Type::Str);
                }
                if name == "as_string" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "as_string expects exactly 1 positional argument (ptr: int)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Int {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("as_string expects int, found {t}")));
                    }
                    return Ok(Type::Str);
                }
                if name == "as_ptr" {
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "as_ptr expects exactly 1 positional argument (s: string)"));
                    }
                    let t = self.check_expr(&args[0].value, scopes)?;
                    if t != Type::Str {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("as_ptr expects string, found {t}")));
                    }
                    return Ok(Type::Int);
                }
                if name == "addr_of" {
                    // addr_of(x) (unreleased): the address of an LVALUE as a
                    // plain int. Like the load/store family this is an
                    // unchecked escape hatch; the address is live (writes
                    // through it are seen by the owner) and only valid while
                    // the owner lives.
                    //
                    // EVERY lvalue has one (unreleased, language-gaps A2). The
                    // first spelling accepted int/float/bool/struct/array only,
                    // which left a generic container unable to copy an element
                    // of any other type — and `string` is the most common
                    // element type there is. What the address IS follows from
                    // the type, and the caller has to know it: for a string, a
                    // dict or a function pointer it is the 8-byte slot that
                    // HOLDS the value (not `as_ptr`, not `to_int`); for a
                    // `T | None` it is the tagged carrier, `sizeof(T | None)`
                    // bytes a container copies wholesale.
                    if args.len() != 1 || args[0].name.is_some() {
                        return Err(self.err("E_TYPE_004", pos.line, pos.col, "addr_of expects exactly 1 positional argument (an lvalue: variable, field, or array element)"));
                    }
                    let target = &args[0].value;
                    if !target.is_lvalue() {
                        return Err(self.err("E_TYPE_004", target.pos().line, target.pos().col, "addr_of requires an lvalue (a variable, field, or array element); a temporary has no address"));
                    }
                    // A reference variable NAMES an object, so its address is
                    // that object's — the pointer the variable holds, never
                    // the pointer's own slot (a `T**` read back as a `T`).
                    // This is how a callee writes through to the caller's
                    // storage with something other than a plain assignment
                    // (`memcpy(addr_of(out), src, sizeof(T))`), which is what
                    // a generic container's read has to do. A path THROUGH it
                    // (`p.x`) is an ordinary lvalue and goes on to the rule
                    // below.
                    if let Expr::Var { name, pos: vpos } = target {
                        if matches!(scopes.get(name), Some(Type::Ref(_))) {
                            self.require_bound(name, *vpos)?;
                            self.local_reads.insert(name.clone());
                            return Ok(Type::Int);
                        }
                    }
                    let _ = self.check_expr(target, scopes)?;
                    // The one lvalue that has no single address here: a
                    // nullable local INSIDE a narrowing branch. Un-narrowed it
                    // is the `ax_opt` carrier and `&x` is that carrier. But a
                    // narrowed read means `.value` and a narrowed write sets
                    // the tag too, so "the address of x" there would be a
                    // guess — hand out the carrier's address and a reader
                    // expecting the payload finds the tag, or the reverse.
                    let mut root = target;
                    loop {
                        match root {
                            Expr::Field { obj, .. } => root = obj,
                            Expr::Index { arr, .. } => root = arr,
                            _ => break,
                        }
                    }
                    if let Expr::Var { name, .. } = root {
                        // narrowing rewrites `scopes` in place; the declared
                        // Opt type rides `self.narrowed`. Narrowed NOW means
                        // "declared Opt, and the scope shows something else".
                        let declared_opt = matches!(self.narrowed.get(name), Some(Type::Opt(_)));
                        let shown = scopes.get(name).cloned();
                        if declared_opt && !matches!(shown, Some(Type::Opt(_))) {
                            return Err(self.err("E_TYPE_010", target.pos().line, target.pos().col, format!(
                                "cannot take the address of '{name}' here: it is narrowed to {} in this branch, and a narrowed nullable has no single address (a read is its payload, a write also sets the tag). Take the address outside the branch, or copy the value to a plain variable first",
                                shown.unwrap_or(Type::Void)
                            )));
                        }
                    }
                    return Ok(Type::Int);
                }
                // `next(g)` (unreleased, language-gaps C3): pull the next
                // value out of a generator. CONTEXTUAL BY ARGUMENT TYPE: when
                // the single argument is a generator the builtin applies and
                // answers `T | None` (`None` = exhausted, so `x = next(g)`
                // narrows with the ordinary `is None` / `is not None` rules);
                // for every other argument the name is an ordinary call, so a
                // program that declares its own `next` keeps working
                // unchanged — and can coexist with the builtin.
                if name == "next" {
                    let user_defined = self.sigs.contains_key("next") || self.generics.contains_key("next");
                    // a `ref x` argument can never be a generator: leave it to
                    // ordinary resolution (check_expr would reject the `ref`
                    // spelling outside a `ref` parameter's argument)
                    let probe = args.len() == 1
                        && args[0].name.is_none()
                        && !matches!(args[0].value, Expr::RefOf { .. });
                    if !probe {
                        if !user_defined {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, "next expects exactly 1 positional argument (a generator)"));
                        }
                        // fall through: a user function named `next` may take
                        // any signature; ordinary resolution reports arity
                    } else {
                        let t = self.check_expr(&args[0].value, scopes)?;
                        if let Type::Generator(elem) = t {
                            // remember the site: stepping the generator runs
                            // its body, which may raise
                            self.gen_sites.insert(expr as *const Expr as usize);
                            return Ok(Type::Opt(elem));
                        }
                        if !user_defined {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("next(g) requires a generator, found {t}")));
                        }
                        // a user-defined `next(...)` handles non-generator
                        // arguments; fall through to ordinary resolution (the
                        // argument was checked once already — checking it
                        // again is side-effect free)
                    }
                }
                // generic call: unify arguments, monomorphize
                if self.sigs.get(name).is_none() {
                    if self.generics.contains_key(name) {
                        return self.instantiate_call(name, args, *pos, expr, scopes);
                    }
                    if let Some(layout) = self.structs.get(name) {
                        // `structs` is a shared reference with the checker's
                        // lifetime — the layout borrow is independent of `self`
                        return self.check_struct_construction(name, layout, args, *pos, scopes);
                    }
                    // indirect call through a function pointer (v0.40.0)
                    if let Some(Type::FnPtr { ret, params }) = scopes.get(name).cloned() {
                        // W001: calling through the local READS it (a call
                        // spells the callee as a bare name, so the `Var` arm
                        // never sees it)
                        self.local_reads.insert(name.clone());
                        if args.iter().any(|a| a.name.is_some()) {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("function pointer '{name}' takes positional arguments only")));
                        }
                        if args.len() != params.len() {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                    "function pointer '{name}' expects {} argument(s), found {}",
                                    params.len(),
                                    args.len()
                                )));
                        }
                        for (i, a) in args.iter().enumerate() {
                            let t = self.check_expr(&a.value, scopes)?;
                            if !self.assignable(&params[i], &t) {
                                return Err(self.err("E_TYPE_004", a.value.pos().line, a.value.pos().col, format!(
                                        "argument {} of '{}' must be {}, found {}",
                                        i + 1,
                                        name,
                                        params[i],
                                        t
                                    )));
                            }
                        }
                        return Ok(*ret);
                    }
                    // indirect call through a closure value (unreleased, C2)
                    if let Some(Type::Closure { ret, params }) = scopes.get(name).cloned() {
                        self.local_reads.insert(name.clone());
                        if args.iter().any(|a| a.name.is_some()) {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("closure '{name}' takes positional arguments only")));
                        }
                        if args.len() != params.len() {
                            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                                "closure '{name}' expects {} argument(s), found {}",
                                params.len(),
                                args.len()
                            )));
                        }
                        for (i, a) in args.iter().enumerate() {
                            self.check_arg_against(&a.value, &params[i], i, name, scopes)?;
                        }
                        return Ok(*ret);
                    }
                    return Err(self.err("E_TYPE_003", pos.line, pos.col, format!("call to undefined function or struct '{name}'")));
                }
                // borrow the signature piecewise: params/ret are read between
                // argument checks, never across a `&mut self` call
                let nparams = self.sigs[name].params.len();
                let required = self.sigs[name].required;
                if args.iter().any(|a| a.name.is_some()) {
                    return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("function '{}' takes positional arguments only", name)));
                }
                if args.len() < required || args.len() > nparams {
                    return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                            "function '{}' expects {} argument(s), found {}",
                            name,
                            if required == nparams { format!("{nparams}") } else { format!("{required} to {nparams}") },
                            args.len()
                        )));
                }
                for (i, a) in args.iter().enumerate() {
                    let want = self.sigs[name].params[i].clone();
                    self.check_arg_against(&a.value, &want, i, name, scopes)?;
                }
                Ok(self.sigs[name].ret.clone())
            }
            Expr::Unary { op, expr: inner, pos } => {
                let t = if matches!(op, UnOp::Not) && self.is_builtin_todo_call(inner, scopes) {
                    self.check_expr_expected(inner, scopes, Some(&Type::Bool))?
                } else {
                    self.check_expr(inner, scopes)?
                };
                // `-p` / `~p` / `not p` on a struct (unreleased, language-gaps
                // C5): an operator method `def Point.op_neg(self: Point) ->
                // Point` makes the operator mean that function. With no
                // method the builtin error below fires unchanged.
                if let Type::Struct(s) = &t {
                    if let Some(proto) = op.overload_method() {
                        let mname = format!("{s}.{proto}");
                        if let Some(sig) = self.sigs.get(&mname).cloned() {
                            if sig.params.len() != 1 || sig.params[0] != t {
                                return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                                    "operator method '{mname}' must take exactly one parameter of type {t} (the value the operator applies to)"
                                )));
                            }
                            if matches!(op, UnOp::Not) && sig.ret != Type::Bool {
                                return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                                    "operator method '{mname}' for `not` must return bool, found {}",
                                    sig.ret
                                )));
                            }
                            self.call_map.insert(expr as *const Expr as usize, mname);
                            return Ok(sig.ret);
                        }
                    }
                }
                match (op, t) {
                    (UnOp::Not, Type::Bool) => Ok(Type::Bool),
                    (UnOp::Not, other) => Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'!' requires bool, found {other}"))),
                    (UnOp::Neg, Type::Int) => Ok(Type::Int),
                    (UnOp::Neg, Type::Float) => Ok(Type::Float),
                    (UnOp::Neg, other) => Err(self.err("E_TYPE_002", pos.line, pos.col, format!("unary '-' requires int or float, found {other}"))),
                    (UnOp::BitNot, Type::Int) => Ok(Type::Int),
                    (UnOp::BitNot, other) => Err(self.err("E_TYPE_002", pos.line, pos.col, format!("unary '~' requires int, found {other}"))),
                }
            }
            Expr::Binary { op, lhs, rhs, pos } => {
                // A bottom `todo(...)` operand takes its expected type from
                // the operator: bool operands for `and`/`or`, otherwise the
                // other operand's type. This keeps `true and todo("x")`,
                // `todo("x") + 1.0` and `1.0 + todo("x")` type-clean while
                // still recording the hole and warning with the adopted type.
                let lhs_hole = self.is_builtin_todo_call(lhs, scopes);
                let rhs_hole = self.is_builtin_todo_call(rhs, scopes);
                let (lt, rt) = if matches!(op, BinOp::And | BinOp::Or) {
                    let lt = self.check_expr_expected(lhs, scopes, Some(&Type::Bool))?;
                    let rt = self.check_expr_expected(rhs, scopes, Some(&Type::Bool))?;
                    (lt, rt)
                } else if lhs_hole && !rhs_hole {
                    let rt = self.check_expr(rhs, scopes)?;
                    let lt = self.check_expr_expected(lhs, scopes, Some(&rt))?;
                    (lt, rt)
                } else if rhs_hole && !lhs_hole {
                    let lt = self.check_expr(lhs, scopes)?;
                    let rt = self.check_expr_expected(rhs, scopes, Some(&lt))?;
                    (lt, rt)
                } else {
                    let lt = self.check_expr(lhs, scopes)?;
                    let rt = self.check_expr(rhs, scopes)?;
                    (lt, rt)
                };
                // a nullable value has no operators: point at the narrowing
                // that unlocks it instead of "cannot compare X with Y"
                if matches!(lt, Type::Opt(_)) || matches!(rt, Type::Opt(_)) {
                    let none_test = matches!(op, Is | IsNot) && (lt == Type::None || rt == Type::None);
                    if !none_test {
                        let side = if matches!(lt, Type::Opt(_)) { "left" } else { "right" };
                        let t = if matches!(lt, Type::Opt(_)) { &lt } else { &rt };
                        return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                "the {side} operand is {t}: a nullable value cannot be used here — test it with `is None` / `is not None` first"
                            )));
                    }
                }
                use BinOp::*;
                // Operator overloading (unreleased, language-gaps C5): a
                // STRUCT left operand opts an operator in by declaring the
                // protocol method `def T.op_<name>(self: T, other: <the right
                // operand type>) -> R`. The LEFT operand's type is the only
                // one consulted (no reflected `__radd__`: `1 + p` stays a
                // named error). Builtin types never overload: `1 + 2.0` is
                // still a type error, because a builtin type has no methods
                // and an implicit conversion is exactly the determinism the
                // language refuses. `is` / `is not` / `in` / `not in` / `and`
                // / `or` are never overloadable.
                if let Some(proto) = op.overload_method() {
                    if let Type::Struct(s) = &lt {
                        let mname = format!("{s}.{proto}");
                        if let Some(sig) = self.sigs.get(&mname).cloned() {
                            if sig.params.len() != 2 {
                                return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                                    "operator method '{mname}' must take two parameters (self and the other operand)"
                                )));
                            }
                            if sig.params[0] != lt {
                                return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                                    "operator method '{mname}' must take its receiver type {lt} first, found {}",
                                    sig.params[0]
                                )));
                            }
                            if !self.assignable(&sig.params[1], &rt) {
                                return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                                    "'{}' on {lt} calls '{mname}', which expects a {} as its right operand, found {rt}",
                                    op_str(*op), sig.params[1]
                                )));
                            }
                            if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) && sig.ret != Type::Bool {
                                return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                                    "operator method '{mname}' for '{}' must return bool, found {}",
                                    op_str(*op), sig.ret
                                )));
                            }
                            self.call_map.insert(expr as *const Expr as usize, mname);
                            return Ok(sig.ret);
                        }
                    }
                }
                match op {
                    // `is` / `is not` exist for the nullable test (v0.40.0):
                    // one side must be the `None` literal. Anything else is a
                    // type error rather than a silent `==`, because identity on
                    // a value type has no meaning worth guessing at.
                    Is | IsNot => {
                        let nullable = matches!(lt, Type::None | Type::Opt(_)) || matches!(rt, Type::None | Type::Opt(_));
                        if !nullable {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                    "'{}' compares against None; found ({lt}, {rt})",
                                    op_str(*op)
                                )));
                        }
                        Ok(Type::Bool)
                    }
                    In | NotIn => {
                        // Membership (v0.51.2). The RIGHT side is the container
                        // and says which question is being asked: an array is
                        // scanned for the element, a string for the
                        // substring, a dict for the key. The left side is the
                        // needle, and it must be comparable — a struct or an
                        // array has no equality, so the answer would be a lie.
                        let comparable = |t: &Type| matches!(t, Type::Int | Type::Float | Type::Bool | Type::Str);
                        if !comparable(&lt) {
                            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                    "'{}' needs a comparable left operand, found {lt} (structs and arrays have no equality)",
                                    op_str(*op)
                                )));
                        }
                        match &rt {
                            Type::Str if lt == Type::Str => Ok(Type::Bool),
                            Type::Array { elem, .. } if comparable(elem) && lt == **elem => Ok(Type::Bool),
                            Type::Dict(_) if lt == Type::Str => Ok(Type::Bool),
                            // `x in s` on a set (unreleased, E7): membership
                            Type::Set(elem) if comparable(elem) && lt == **elem => Ok(Type::Bool),
                            other => Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                    "'{}' cannot test a {lt} against {other}: a string is searched for the substring, \
                                     an array for the element, a dict for the key",
                                    op_str(*op)
                                ))),
                        }
                    }
                    And | Or => {
                        if lt == Type::Bool && rt == Type::Bool {
                            Ok(Type::Bool)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'{}' requires bool operands, found ({lt}, {rt})", op_str(*op))))
                        }
                    }
                    Eq | Ne => {
                        if lt.is_compound() || rt.is_compound() {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot compare compound type {lt} with {rt}")))
                        } else if lt == rt && lt != Type::Void {
                            Ok(Type::Bool)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot compare {lt} with {rt}")))
                        }
                    }
                    Lt | Le | Gt | Ge => {
                        if lt == Type::Str && rt == Type::Str {
                            Ok(Type::Bool)
                        } else {
                            let numeric = (lt == Type::Int || lt == Type::Float) && lt == rt;
                            if numeric {
                                Ok(Type::Bool)
                            } else {
                                Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                        "'{}' requires two int, two float, or two string operands, found ({lt}, {rt})",
                                        op_str(*op)
                                    )))
                            }
                        }
                    }
                    Add => {
                        if lt == Type::Str || rt == Type::Str {
                            if lt == Type::Str && rt == Type::Str {
                                Ok(Type::Str)
                            } else {
                                Err(self.err("E_TYPE_002", pos.line, pos.col, format!("cannot concatenate {lt} with {rt}")))
                            }
                        } else if (lt == Type::Int || lt == Type::Float) && lt == rt {
                            Ok(lt)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                    "'+' requires two int or two float operands, found ({lt}, {rt})"
                                )))
                        }
                    }
                    Sub | Mul | Div => {
                        if (lt == Type::Int || lt == Type::Float) && lt == rt {
                            Ok(lt)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                    "'{}' requires two int or two float operands, found ({lt}, {rt})",
                                    op_str(*op)
                                )))
                        }
                    }
                    Mod => {
                        if lt == Type::Int && rt == Type::Int {
                            Ok(Type::Int)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!("'%' requires two int operands, found ({lt}, {rt})")))
                        }
                    }
                    // `**` (v0.51.0): two ints or two floats, like every other
                    // arithmetic operator — there is no promotion, so
                    // `2 ** 0.5` is an error and `to_float(2) ** 0.5` is how
                    // you ask for a fractional power. int**int is exact
                    // (exponentiation by squaring); Python would return a
                    // float for a negative exponent, which int cannot
                    // hold, so Aoxn yields 0 instead.
                    Pow => {
                        if (lt == Type::Int || lt == Type::Float) && lt == rt {
                            Ok(lt)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                    "'**' requires two int or two float operands, found ({lt}, {rt})"
                                )))
                        }
                    }
                    // Bitwise and shift operators are int-only, exactly like
                    // `%`: there is no implicit promotion to float, because
                    // Aoxn has no implicit int/float conversion at all.
                    Shl | Shr | BitAnd | BitOr | BitXor => {
                        if lt == Type::Int && rt == Type::Int {
                            Ok(Type::Int)
                        } else {
                            Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                                "'{}' requires two int operands, found ({lt}, {rt})",
                                op_str(*op)
                            )))
                        }
                    }
                }
            }
            Expr::IfExp { then_expr, cond, else_expr, pos } => {
                self.check_if_exp(then_expr, cond, else_expr, *pos, scopes, None)
            }
        }
    }

    // ---- runtime reflection (unreleased, language-gaps A4) ----

    /// Check one call to a reflection builtin; `Ok(None)` means `name` is not
    /// one of them and the ordinary call machinery should handle it.
    ///
    /// This is where "unknown / wrong-type" becomes a NAMED compile
    /// diagnostic: a TypeInfo query on an int, a field getter on an enum, a
    /// setter on a temporary, a wrong value type. What only run time can
    /// judge — a field NAME that does not exist, an index out of range, the
    /// active variant, the boxed value's runtime kind — is a catchable
    /// runtime error raised through the ordinary error slot.
    fn check_reflection_call(
        &mut self,
        name: &str,
        args: &[Arg],
        pos: Pos,
        scopes: &mut Scopes,
    ) -> Result<Option<Type>, Diag> {
        if !crate::reflection::is_builtin(name) {
            return Ok(None);
        }
        if args.iter().any(|a| a.name.is_some()) {
            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} takes positional arguments only")));
        }
        // ---- type queries: one TypeInfo argument ----
        if matches!(
            name,
            "type_name"
                | "type_kind"
                | "type_size"
                | "field_count"
                | "variant_count"
                | "array_len"
                | "tuple_len"
                | "fn_param_count"
                | "elem_type"
                | "fn_ret_type"
        ) {
            if args.len() != 1 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument (a TypeInfo)")));
            }
            self.reflect_ti_arg(name, 0, args, scopes)?;
            let ret = match name {
                "type_name" | "type_kind" => Type::Str,
                "elem_type" | "fn_ret_type" => Type::TypeInfo,
                _ => Type::Int,
            };
            return Ok(Some(ret));
        }
        // ---- (TypeInfo, int) ----
        if matches!(
            name,
            "field_name" | "field_kind" | "field_type" | "variant_name" | "variant_arity" | "tuple_type" | "fn_param_type"
        ) {
            if args.len() != 2 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (a TypeInfo, index: int)")));
            }
            self.reflect_ti_arg(name, 0, args, scopes)?;
            self.reflect_int_arg(name, 1, args, scopes, "index")?;
            let ret = match name {
                "field_type" | "tuple_type" | "fn_param_type" => Type::TypeInfo,
                "field_name" | "field_kind" | "variant_name" => Type::Str,
                _ => Type::Int,
            };
            return Ok(Some(ret));
        }
        // ---- (TypeInfo, name: string) ----
        if name == "field_index" || name == "variant_index" {
            if args.len() != 2 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (a TypeInfo, name: string)")));
            }
            self.reflect_ti_arg(name, 0, args, scopes)?;
            self.reflect_str_arg(name, 1, args, scopes, "name")?;
            return Ok(Some(Type::Int));
        }
        // ---- (TypeInfo, variant index, field index) ----
        if matches!(name, "variant_field_name" | "variant_field_kind" | "variant_field_type") {
            if args.len() != 3 {
                return Err(self.err("E_TYPE_004", 
                    pos.line,
                    pos.col,
                    format!("{name} expects (a TypeInfo, variant_index: int, field_index: int)"),
                ));
            }
            self.reflect_ti_arg(name, 0, args, scopes)?;
            self.reflect_int_arg(name, 1, args, scopes, "variant index")?;
            self.reflect_int_arg(name, 2, args, scopes, "field index")?;
            let ret = if name == "variant_field_type" { Type::TypeInfo } else { Type::Str };
            return Ok(Some(ret));
        }
        // ---- type_of(value) / reflect(value) ----
        if name == "type_of" || name == "reflect" {
            if args.len() != 1 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument (a value)")));
            }
            let t = self.check_expr(&args[0].value, scopes)?;
            // void is not a value and `None` has no type of its own: it is
            // the absence of one, only meaningful in a nullable slot.
            if t == Type::Void || t == Type::None {
                return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("{name} requires a value, found {t}")));
            }
            if name == "reflect" && t == Type::ReflectValue {
                return Err(self.err("E_TYPE_002", pos.line, pos.col, "reflect expects an Aoxn value, found ReflectValue (it is already boxed)".to_string()));
            }
            return Ok(Some(if name == "type_of" { Type::TypeInfo } else { Type::ReflectValue }));
        }
        // ---- value-level struct field access: (struct, name) ----
        if matches!(name, "has_field" | "get_field_int" | "get_field_float" | "get_field_bool" | "get_field_str") {
            if args.len() != 2 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (a struct value, field name: string)")));
            }
            self.reflect_struct_arg(name, 0, args, scopes)?;
            self.reflect_str_arg(name, 1, args, scopes, "field name")?;
            let ret = match name {
                "has_field" | "get_field_bool" => Type::Bool,
                "get_field_int" => Type::Int,
                "get_field_float" => Type::Float,
                _ => Type::Str,
            };
            return Ok(Some(ret));
        }
        // ---- set_field_*: (struct lvalue, name, value) ----
        if matches!(name, "set_field_int" | "set_field_float" | "set_field_bool" | "set_field_str") {
            if args.len() != 3 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (a struct lvalue, field name: string, value)")));
            }
            self.reflect_struct_lvalue_arg(name, 0, args, scopes)?;
            self.reflect_str_arg(name, 1, args, scopes, "field name")?;
            let want = match name {
                "set_field_int" => Type::Int,
                "set_field_float" => Type::Float,
                "set_field_bool" => Type::Bool,
                _ => Type::Str,
            };
            let vt = self.check_expr(&args[2].value, scopes)?;
            if vt != want {
                let p = args[2].value.pos();
                return Err(self.err("E_TYPE_002", p.line, p.col, format!("{name} value must be {want}, found {vt}")));
            }
            return Ok(Some(Type::Void));
        }
        // ---- ReflectValue accessors: (rv) ----
        if matches!(
            name,
            "reflect_type"
                | "reflect_kind"
                | "reflect_int"
                | "reflect_float"
                | "reflect_bool"
                | "reflect_str"
                | "reflect_len"
                | "reflect_variant_index"
                | "reflect_variant_name"
                | "reflect_is_none"
                | "reflect_unwrap"
        ) {
            if args.len() != 1 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects exactly 1 positional argument (a ReflectValue)")));
            }
            self.reflect_rv_arg(name, 0, args, scopes)?;
            let ret = match name {
                "reflect_type" => Type::TypeInfo,
                "reflect_kind" | "reflect_str" | "reflect_variant_name" => Type::Str,
                "reflect_float" => Type::Float,
                "reflect_int" | "reflect_len" | "reflect_variant_index" => Type::Int,
                "reflect_bool" | "reflect_is_none" => Type::Bool,
                _ => Type::ReflectValue,
            };
            return Ok(Some(ret));
        }
        // ---- ReflectValue accessors: (rv, name: string) ----
        if name == "reflect_field" || name == "reflect_has_field" {
            if args.len() != 2 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (a ReflectValue, name: string)")));
            }
            self.reflect_rv_arg(name, 0, args, scopes)?;
            self.reflect_str_arg(name, 1, args, scopes, "name")?;
            return Ok(Some(if name == "reflect_has_field" { Type::Bool } else { Type::ReflectValue }));
        }
        // ---- ReflectValue accessors: (rv, index: int) ----
        if name == "reflect_elem" || name == "reflect_variant_field" {
            if args.len() != 2 {
                return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("{name} expects (a ReflectValue, index: int)")));
            }
            self.reflect_rv_arg(name, 0, args, scopes)?;
            self.reflect_int_arg(name, 1, args, scopes, "index")?;
            return Ok(Some(Type::ReflectValue));
        }
        // ---- reflect_set_field(rv, name, value: ReflectValue) ----
        if name == "reflect_set_field" {
            if args.len() != 3 {
                return Err(self.err("E_TYPE_004", 
                    pos.line,
                    pos.col,
                    "reflect_set_field expects (a ReflectValue, name: string, value: ReflectValue)".to_string(),
                ));
            }
            self.reflect_rv_arg(name, 0, args, scopes)?;
            self.reflect_str_arg(name, 1, args, scopes, "name")?;
            self.reflect_rv_arg(name, 2, args, scopes)?;
            return Ok(Some(Type::Void));
        }
        // Every name in reflection::BUILTIN_NAMES is handled above; reaching
        // here would mean the two lists drifted apart.
        Err(Diag::internal_at(self.cur_file, pos.line, pos.col, format!("internal error: reflection builtin '{name}' has no checker rule")))
    }

    /// Check that argument `i` is a `TypeInfo` (from `type_of`).
    fn reflect_ti_arg(&mut self, name: &str, i: usize, args: &[Arg], scopes: &mut Scopes) -> Result<(), Diag> {
        let t = self.check_expr(&args[i].value, scopes)?;
        if t != Type::TypeInfo {
            let p = args[i].value.pos();
            return Err(self.err("E_TYPE_004", 
                p.line,
                p.col,
                format!("argument {} of '{name}' must be a TypeInfo (from type_of(x)), found {t}", i + 1),
            ));
        }
        Ok(())
    }

    /// Check that argument `i` is an `int` (an index) — `what` names it.
    fn reflect_int_arg(&mut self, name: &str, i: usize, args: &[Arg], scopes: &mut Scopes, what: &str) -> Result<(), Diag> {
        let t = self.check_expr(&args[i].value, scopes)?;
        if t != Type::Int {
            let p = args[i].value.pos();
            return Err(self.err("E_TYPE_004", p.line, p.col, format!("{name} {what} must be int, found {t}")));
        }
        Ok(())
    }

    /// Check that argument `i` is a `string` — `what` names it.
    fn reflect_str_arg(&mut self, name: &str, i: usize, args: &[Arg], scopes: &mut Scopes, what: &str) -> Result<(), Diag> {
        let t = self.check_expr(&args[i].value, scopes)?;
        if t != Type::Str {
            let p = args[i].value.pos();
            return Err(self.err("E_TYPE_004", p.line, p.col, format!("{name} {what} must be a string, found {t}")));
        }
        Ok(())
    }

    /// Check that argument `i` is a `ReflectValue` (from `reflect`).
    fn reflect_rv_arg(&mut self, name: &str, i: usize, args: &[Arg], scopes: &mut Scopes) -> Result<(), Diag> {
        let t = self.check_expr(&args[i].value, scopes)?;
        if t != Type::ReflectValue {
            let p = args[i].value.pos();
            return Err(self.err("E_TYPE_004", p.line, p.col, format!("{name} expects a ReflectValue (from reflect(x)), found {t}")));
        }
        Ok(())
    }

    /// Check that argument `i` is a STRUCT value (an enum is `Type::Struct`
    /// internally too, so the enum table decides): the value-level field
    /// getters only know plain structs.
    fn reflect_struct_arg(&mut self, name: &str, i: usize, args: &[Arg], scopes: &mut Scopes) -> Result<(), Diag> {
        let p = args[i].value.pos();
        let t = self.check_expr(&args[i].value, scopes)?;
        match &t {
            Type::Struct(s) if !self.enums.contains_key(s) => Ok(()),
            Type::Struct(s) => Err(self.err("E_TYPE_002", 
                p.line,
                p.col,
                format!(
                    "{name} requires a struct value, found enum {s} (an enum is a handle: read its variant metadata from type_of(v) — variant_count / variant_name / variant_field_* — or box the value with reflect(v))"
                ),
            )),
            other => Err(self.err("E_TYPE_002", p.line, p.col, format!("{name} requires a struct value, found {other}"))),
        }
    }

    /// Like `reflect_struct_arg`, and argument `i` must be an LVALUE the
    /// write can reach (variable, struct field or array element), not a
    /// temporary. A narrowed nullable root is refused for the same reason
    /// `addr_of` refuses it: the C slot is the tagged carrier, not the
    /// struct.
    fn reflect_struct_lvalue_arg(&mut self, name: &str, i: usize, args: &[Arg], scopes: &mut Scopes) -> Result<(), Diag> {
        let target = &args[i].value;
        let p = target.pos();
        if !target.is_lvalue() {
            return Err(self.err("E_TYPE_004", 
                p.line,
                p.col,
                format!("{name} first argument must be an lvalue (a variable, a struct field or an array element) so the write reaches the caller's value; a temporary has no address"),
            ));
        }
        self.reflect_struct_arg(name, i, args, scopes)?;
        let mut root = target;
        loop {
            match root {
                Expr::Field { obj, .. } => root = obj,
                Expr::Index { arr, .. } => root = arr,
                _ => break,
            }
        }
        if let Expr::Var { name: vname, .. } = root {
            let declared_opt = matches!(self.narrowed.get(vname), Some(Type::Opt(_)));
            let shown = scopes.get(vname).cloned();
            if declared_opt && !matches!(shown, Some(Type::Opt(_))) {
                return Err(self.err("E_TYPE_010", 
                    p.line,
                    p.col,
                    format!(
                        "cannot write a field of '{vname}' here: it is narrowed to {} in this branch, and a narrowed nullable has no single address (a read is its payload, a write also sets the tag). Work on a plain copy and assign it back, or write the whole value with `{vname} = ...`",
                        shown.unwrap_or(Type::Void)
                    ),
                ));
            }
        }
        Ok(())
    }

    /// One argument of a direct call against its parameter (unreleased, A1
    /// added the two `ref` shapes; the value shape is the rule that has
    /// always been here, with its diagnostic unchanged).
    ///
    /// A `ref` parameter is the one place a reference may be handed over, and
    /// the call must SAY so: `f(ref x)` for a `ref` parameter, plain `f(x)`
    /// for a value one. Requiring the word at the call is what makes a call
    /// that can modify its argument readable at the call site — without it,
    /// `bump(p)` would silently write through to the caller's object.
    fn check_arg_against(&mut self, value: &Expr, want: &Type, i: usize, callee: &str, scopes: &mut Scopes) -> Result<(), Diag> {
        match (want, value) {
            (Type::Ref(_), Expr::RefOf { .. }) => {
                let rt = self.check_ref_of(value, scopes)?;
                if *want != rt {
                    return Err(self.err("E_TYPE_004", 
                        value.pos().line,
                        value.pos().col,
                        format!("argument {} of '{}' must be {want}, found {rt}", i + 1, callee),
                    ));
                }
            }
            (Type::Ref(inner), _) => {
                let t = self.check_expr(value, scopes)?;
                return Err(self.err("E_TYPE_006", value.pos().line, value.pos().col, format!(
                    "argument {} of '{}' is a reference parameter (`ref {inner}`): pass `ref <variable>` so the call shows that the argument may be modified (found a value of type {t})",
                    i + 1,
                    callee
                )));
            }
            (_, Expr::RefOf { pos, .. }) => {
                return Err(self.err("E_TYPE_006", 
                    pos.line,
                    pos.col,
                    format!("argument {} of '{}' takes a value, not a reference: remove the `ref`", i + 1, callee),
                ));
            }
            _ => {
                let t = self.check_expr_expected(value, scopes, Some(want))?;
                if !self.assignable(want, &t) {
                    let note = self.trait_mismatch_note(want, &t).unwrap_or_default();
                    return Err(self.err("E_TYPE_004", 
                        value.pos().line,
                        value.pos().col,
                        format!("argument {} of '{}' must be {want}, found {t}{note}", i + 1, callee),
                    ));
                }
            }
        }
        Ok(())
    }

    /// type of the `ref e` expression `expr` (which the caller matched):
    /// `ref T` where `T` is the type of the object `e` names
    fn check_ref_of(&mut self, expr: &Expr, scopes: &mut Scopes) -> Result<Type, Diag> {
        let Expr::RefOf { expr: target, pos } = expr else {
            return Err(Diag::internal_at(expr.pos().file, expr.pos().line, expr.pos().col, "internal: check_ref_of on a non-ref expression"));
        };
        self.ref_target_type(target, *pos, scopes)
    }

    /// The type of the reference `target` yields — or why it cannot yield one
    /// (unreleased, language-gaps A1).
    ///
    /// What may be named: a plain variable (a parameter or a local, its
    /// object lives in the caller's or in this frame), a struct field, an
    /// array element, or a path of those. A `ref` variable forwards the
    /// object IT names — `ref p` is that object, never the pointer slot.
    /// What may not: a temporary (nothing owns it once the expression is
    /// done), and a nullable variable or anything inside one (its slot is a
    /// tagged carrier, so "the value" has no single address — the same
    /// reason `addr_of` refuses one, narrowed or not).
    fn ref_target_type(&mut self, target: &Expr, pos: Pos, scopes: &mut Scopes) -> Result<Type, Diag> {
        // A lambda captures its free variables BY VALUE (unreleased, C2):
        // inside its body there is no caller object to name, only the thunk's
        // private copy. Taking a reference there would silently write to a
        // copy that disappears when the call returns.
        if self.lambda_depth > 0 {
            return Err(self.err("E_TYPE_006", 
                pos.line,
                pos.col,
                "`ref` cannot be used inside a lambda: a lambda captures its free variables by value, so a reference there would name the thunk's private copy, not the caller's object (take the reference outside the lambda, or pass a heap handle)",
            ));
        }
        if let Expr::Var { name, .. } = target {
            // forwarding: `ref p` passes the pointer on
            if let Some(Type::Ref(inner)) = scopes.get(name).cloned() {
                self.require_bound(name, pos)?;
                self.local_reads.insert(name.clone());
                return Ok(Type::Ref(inner));
            }
            // the DECLARED type decides (narrowing rewrites `scopes` in
            // place while a branch is checked; the declaration rides
            // `self.narrowed`)
            let declared = self.narrowed.get(name).cloned().or_else(|| scopes.get(name).cloned());
            let t = match declared {
                Some(t) => t,
                None => {
                    return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                        "'{name}' is not a variable: a reference names a variable, a struct field or an array element"
                    )));
                }
            };
            if !is_refable(&t) {
                return Err(self.err("E_TYPE_006", pos.line, pos.col, format!("cannot take a reference to '{name}': it is {t} and {}", unrefable_why(&t))));
            }
            // naming the object is using it (W001): a call that writes
            // through the reference is the read the binding was for
            self.local_reads.insert(name.clone());
            return Ok(Type::Ref(Box::new(t)));
        }
        if !target.is_lvalue() {
            return Err(self.err("E_TYPE_006", 
                pos.line,
                pos.col,
                "a `ref` needs a variable, a struct field or an array element to name: a temporary value has no address",
            ));
        }
        // the path's root decides: a nullable root is refused even inside a
        // narrowed branch
        let mut root = target;
        loop {
            match root {
                Expr::Field { obj, .. } => root = obj,
                Expr::Index { arr, .. } => root = arr,
                _ => break,
            }
        }
        if let Expr::Var { name, .. } = root {
            let declared = self.narrowed.get(name).cloned().or_else(|| scopes.get(name).cloned());
            if matches!(declared, Some(Type::Opt(_))) {
                return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                    "cannot take a reference into '{name}': it is {} and a nullable slot is a tagged carrier, not the value",
                    declared.unwrap_or(Type::Void)
                )));
            }
        }
        let t = self.check_expr(target, scopes)?;
        if !is_refable(&t) {
            return Err(self.err("E_TYPE_006", pos.line, pos.col, format!("cannot take a reference to a value of type {t}: {}", unrefable_why(&t))));
        }
        Ok(Type::Ref(Box::new(t)))
    }

    /// `a if c else b` (v0.51.0). The condition is `bool` like every other
    /// condition, and both branches must have the SAME type — Aoxn has no
    /// implicit conversion, and admitting a pair that only "unifies" would
    /// mean inventing a conversion rule at exactly the place a reader is
    /// least looking for one.
    fn check_if_exp(
        &mut self,
        then_expr: &Expr,
        cond: &Expr,
        else_expr: &Expr,
        pos: Pos,
        scopes: &mut Scopes,
        expected: Option<&Type>,
    ) -> Result<Type, Diag> {
        let ct = self.check_expr(cond, scopes)?;
        if ct != Type::Bool {
            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!("the condition of a conditional expression must be bool, found {ct}")));
        }
        let tt = self.check_expr_expected(then_expr, scopes, expected)?;
        let et = self.check_expr_expected(else_expr, scopes, expected)?;
        if tt != et {
            return Err(self.err("E_TYPE_002", pos.line, pos.col, format!(
                    "both branches of a conditional expression must have the same type, found {tt} and {et}"
                )));
        }
        Ok(tt)
    }

    /// Check one `lambda` expression (unreleased, language-gaps C2).
    ///
    /// Captures are BY VALUE and fixed at creation time: the lambda's
    /// environment stores a copy of every outer local its body reads. A
    /// `ref` variable captures the object it currently names (its value), and
    /// a narrowed nullable captures the payload the branch sees. This keeps
    /// Aoxn's value semantics: mutating an outer variable after the lambda is
    /// created does not change what the closure sees, and the closure cannot
    /// write back into the caller's frame. A heap handle (dict / set / Vec /
    /// TVec) still shares its storage, as everywhere else.
    fn check_lambda(&mut self, expr: &Expr, scopes: &mut Scopes, expected: Option<&Type>) -> Result<Type, Diag> {
        let Expr::Lambda { params, ret, body, pos } = expr else {
            return Err(Diag::internal_at(expr.pos().file, expr.pos().line, expr.pos().col, "internal: check_lambda on a non-lambda expression"));
        };
        let expected_sig: Option<(Vec<Type>, Type, bool)> = match expected {
            Some(Type::Closure { ret, params }) => Some((params.clone(), (**ret).clone(), false)),
            Some(Type::FnPtr { ret, params }) => Some((params.clone(), (**ret).clone(), true)),
            Some(other) => {
                return Err(self.err("E_TYPE_002", 
                    pos.line,
                    pos.col,
                    format!("a lambda has a callable type (`closure(...) -> ...` or `fn(...) -> ...`), so it cannot be used where {other} is expected"),
                ))
            }
            None => None,
        };
        if let Some((ep, _, _)) = &expected_sig {
            if ep.len() != params.len() {
                return Err(self.err("E_TYPE_004", 
                    pos.line,
                    pos.col,
                    format!("lambda has {} parameter(s), but the expected callable takes {}", params.len(), ep.len()),
                ));
            }
        }
        for (i, p) in params.iter().enumerate() {
            if params[..i].iter().any(|q| q.name == p.name) {
                return Err(self.err("E_TYPE_001", p.pos.line, p.pos.col, format!("duplicate lambda parameter '{}'", p.name)));
            }
        }
        let mut param_tys: Vec<Type> = Vec::with_capacity(params.len());
        for (i, p) in params.iter().enumerate() {
            let annotated = match &p.ty {
                Some(t) => {
                    if *t == Type::Void {
                        return Err(self.err("E_TYPE_002", p.pos.line, p.pos.col, format!("lambda parameter '{}' cannot have type void", p.name)));
                    }
                    if contains_ref(t) {
                        return Err(self.err("E_TYPE_006", 
                            p.pos.line,
                            p.pos.col,
                            format!("lambda parameter '{}' cannot be a reference: {REF_NOT_STORED}", p.name),
                        ));
                    }
                    resolve_ty(t, self.structs).map_err(|m| self.err("E_TYPE_003", p.pos.line, p.pos.col, format!("lambda parameter '{}': {m}", p.name)))?;
                    Some(t.clone())
                }
                None => None,
            };
            let ty = match (annotated, expected_sig.as_ref()) {
                (Some(t), Some((ep, _, _))) => {
                    if t != ep[i] {
                        return Err(self.err("E_TYPE_004", 
                            p.pos.line,
                            p.pos.col,
                            format!("lambda parameter '{}' is {t}, but the expected callable says {}", p.name, ep[i]),
                        ));
                    }
                    t
                }
                (Some(t), None) => t,
                (None, Some((ep, _, _))) => ep[i].clone(),
                (None, None) => {
                    return Err(self.err("E_TYPE_008", 
                        p.pos.line,
                        p.pos.col,
                        format!(
                            "cannot infer the type of lambda parameter '{}': give the target a callable type (`f: closure(int) -> int = lambda {}: ...`) or write `lambda ({}: int) -> int: ...`",
                            p.name, p.name, p.name
                        ),
                    ))
                }
            };
            param_tys.push(ty);
        }
        let ann_ret: Option<Type> = match ret {
            Some(t) => {
                if contains_ref(t) {
                    return Err(self.err("E_TYPE_006", body.pos().line, body.pos().col, format!("lambda return type cannot be a reference: {REF_NOT_STORED}")));
                }
                resolve_ty(t, self.structs).map_err(|m| self.err("E_TYPE_003", pos.line, pos.col, format!("lambda return type: {m}")))?;
                Some(t.clone())
            }
            None => None,
        };
        // The free names of the body that are OUTER locals become captures.
        // Lambda parameters are bound by the lambda itself; globals (functions,
        // structs, enums) are not captured.
        let mut free: BTreeSet<String> = BTreeSet::new();
        let mut bound: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
        collect_lambda_free_vars(body, &mut bound, scopes, &mut free);
        let mut captures: Vec<(String, Type)> = Vec::new();
        for name in &free {
            if let Some(outer_ty) = scopes.get(name).cloned() {
                let cap_ty = match outer_ty {
                    Type::Ref(inner) => {
                        self.require_bound(name, *pos)?;
                        (*inner).clone()
                    }
                    other => other,
                };
                // using a local inside a lambda counts as reading it (W001)
                self.local_reads.insert(name.clone());
                captures.push((name.clone(), cap_ty));
            }
        }
        let mut inner = scopes.clone();
        for (p, ty) in params.iter().zip(&param_tys) {
            // A lambda is a nested function scope: its parameters may shadow
            // an outer local without changing the outer binding.
            inner.insert(p.name.clone(), ty.clone());
        }
        // The body's expected type is the lambda's declared/expected return
        // type, so a lambda returning a closure can itself use an unannotated
        // inner lambda: `lambda (n: int) -> closure(int) -> int: lambda x: x + n`.
        let body_expected: Option<Type> = match (&expected_sig, &ann_ret) {
            (Some((_, er, _)), _) => Some(er.clone()),
            (None, Some(a)) => Some(a.clone()),
            (None, None) => None,
        };
        self.lambda_depth += 1;
        let body_res = self.check_expr_expected(body, &mut inner, body_expected.as_ref());
        self.lambda_depth -= 1;
        let body_ty = body_res?;
        let (effective_ret, ty) = match (expected_sig, ann_ret) {
            (Some((ep, er, raw)), ann) => {
                if let Some(a) = ann {
                    if !assignable(&er, &a) {
                        return Err(self.err("E_TYPE_002", 
                            body.pos().line,
                            body.pos().col,
                            format!("lambda returns {a}, but the expected callable returns {er}"),
                        ));
                    }
                }
                if !assignable(&er, &body_ty) {
                    return Err(self.err("E_TYPE_002", 
                        body.pos().line,
                        body.pos().col,
                        format!("lambda body has type {body_ty}, but the expected return type is {er}"),
                    ));
                }
                let ty = if raw {
                    if !captures.is_empty() {
                        let names: Vec<&str> = captures.iter().map(|(n, _)| n.as_str()).collect();
                        return Err(self.err("E_TYPE_014", 
                            pos.line,
                            pos.col,
                            format!(
                                "this lambda captures {} and cannot be a raw `fn(...) -> ...` function pointer: give the target a `closure(...) -> ...` type instead (a closure carries its environment)",
                                names.join(", ")
                            ),
                        ));
                    }
                    Type::FnPtr { ret: Box::new(er.clone()), params: ep.clone() }
                } else {
                    Type::Closure { ret: Box::new(er.clone()), params: ep.clone() }
                };
                (er, ty)
            }
            (None, Some(a)) => {
                if !assignable(&a, &body_ty) {
                    return Err(self.err("E_TYPE_002", 
                        body.pos().line,
                        body.pos().col,
                        format!("lambda body has type {body_ty}, but its return annotation is {a}"),
                    ));
                }
                (a.clone(), Type::Closure { ret: Box::new(a), params: param_tys.clone() })
            }
            (None, None) => {
                let ty = Type::Closure { ret: Box::new(body_ty.clone()), params: param_tys.clone() };
                (body_ty, ty)
            }
        };
        let raw = matches!(ty, Type::FnPtr { .. });
        self.closure_info.insert(
            expr as *const Expr as usize,
            ClosureInfo { ty: ty.clone(), params: param_tys, ret: effective_ret, captures, raw },
        );
        Ok(ty)
    }

    /// `p.name(args)` — resolve the method `Type.name` on the receiver's
    /// struct type (unreleased, language-gaps C4). The method's FIRST
    /// parameter is the receiver (conventionally `self`), so argument i of
    /// the call checks against parameter i+1. A `ref` receiver is refused by
    /// name: the `ref` spelling belongs at a call site, and `p.m()` has no
    /// place to say it; `Point.m(ref p)` is the verifiable spelling.
    ///
    /// Generic methods are not supported: a method name is `<Type>.<name>`
    /// in the flat table, and the monomorphizer keys instances by a plain
    /// base name. Declare a free generic function instead.
    #[allow(clippy::too_many_arguments)]
    fn check_method_call(
        &mut self,
        mname: &str,
        rt: &Type,
        name: &str,
        recv: &Expr,
        args: &[Arg],
        pos: &Pos,
        scopes: &mut Scopes,
    ) -> Result<Type, Diag> {
        if self.generics.contains_key(mname) {
            return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                "generic method '{mname}' is not supported: declare a free generic function and call it as a function"
            )));
        }
        let sig = match self.sigs.get(mname).cloned() {
            Some(s) => s,
            None => {
                return Err(self.err("E_TYPE_003", pos.line, pos.col, format!(
                    "type {rt} has no method '{name}' (declare it as `def {rt}.{name}(self: {rt}, ...)`)"
                )))
            }
        };
        if let Some(Type::Ref(inner)) = sig.params.first() {
            return Err(self.err("E_TYPE_006", pos.line, pos.col, format!(
                "method '{name}' of {rt} takes its receiver by reference (`self: ref {inner}`): a `ref` call must spell `ref` at the call site, and `p.{name}()` does not — declare `def {rt}.{name}(self: {rt})` or call the function by name"
            )));
        }
        // the receiver is argument 0, the explicit args are 1..
        let total = 1 + args.len();
        if total < sig.required || total > sig.params.len() {
            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                "method '{name}' of {rt} expects {} argument(s), found {}",
                if sig.required == sig.params.len() {
                    format!("{}", sig.params.len().saturating_sub(1))
                } else {
                    format!("{} to {}", sig.required.saturating_sub(1), sig.params.len().saturating_sub(1))
                },
                args.len()
            )));
        }
        if args.iter().any(|a| a.name.is_some()) {
            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("method '{name}' takes positional arguments only")));
        }
        self.check_arg_against(recv, &sig.params[0].clone(), 0, mname, scopes)?;
        for (i, a) in args.iter().enumerate() {
            let want = sig.params[i + 1].clone();
            self.check_arg_against(&a.value, &want, i + 1, mname, scopes)?;
        }
        Ok(sig.ret)
    }

    /// Unify one already-checked argument against the generic declaration's
    /// parameter `i`, with the reference-word diagnostics in one place.
    fn unify_call_arg(
        &mut self,
        name: &str,
        i: usize,
        value: &Expr,
        at: &Type,
        subst_t: &mut HashMap<String, Type>,
        len_subst: &mut HashMap<usize, usize>,
    ) -> Result<(), Diag> {
        let g = &self.generics[name];
        // `ref x` handed to a VALUE parameter (unreleased, A1): the word
        // is the mismatch, so say that rather than "must be T"
        if matches!(at, Type::Ref(_)) && !matches!(g.params[i].ty, Type::Ref(_)) {
            return Err(self.err("E_TYPE_006", value.pos().line, value.pos().col, format!(
                "argument {} of '{}' takes a value, not a reference: remove the `ref`",
                i + 1,
                name
            )));
        }
        if !unify(&g.params[i].ty, at, &g.type_params, subst_t, len_subst) {
            // the one mismatch worth naming: a value handed to a `ref`
            // parameter is missing the word, not the type
            if matches!(g.params[i].ty, Type::Ref(_)) && !matches!(at, Type::Ref(_)) {
                return Err(self.err("E_TYPE_006", value.pos().line, value.pos().col, format!(
                    "argument {} of '{}' is a reference parameter (`{}`): pass `ref <variable>` so the call shows that the argument may be modified (found a value of type {at})",
                    i + 1,
                    name,
                    g.params[i].ty
                )));
            }
            return Err(self.err("E_TYPE_004", value.pos().line, value.pos().col, format!(
                "argument {} of '{}' must be {}, found {}",
                i + 1,
                name,
                g.params[i].ty,
                at
            )));
        }
        Ok(())
    }

    /// unify arguments against the generic declaration, create/reuse the
    /// monomorphized instance, and route codegen to it via call_map
    fn instantiate_call(
        &mut self,
        name: &str,
        args: &[Arg],
        pos: Pos,
        call_expr: &Expr,
        scopes: &mut Scopes,
    ) -> Result<Type, Diag> {
        if args.iter().any(|a| a.name.is_some()) {
            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!("function '{name}' takes positional arguments only")));
        }
        // arity check from a borrow — the signature pieces are only cloned
        // when a new instance actually needs to be created
        if args.len() != self.generics[name].params.len() {
            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                    "function '{name}' expects {} argument(s), found {}",
                    self.generics[name].params.len(),
                    args.len()
                )));
        }
        // Two passes: check and unify the non-lambda arguments first, so a
        // lambda argument can take its parameter types from the now-concrete
        // expected type (`apply(lambda x: x + 1, 3)` with `def apply[T](f:
        // closure(T) -> T, x: T)` sees T = int before checking the lambda).
        let mut arg_types: Vec<Option<Type>> = vec![None; args.len()];
        let mut subst_t: HashMap<String, Type> = HashMap::new();
        // length-parameter sentinel index -> concrete length, one entry per
        // `[T; N]`-style parameter actually inferred at the call site
        let mut len_subst: HashMap<usize, usize> = HashMap::new();
        for (i, a) in args.iter().enumerate() {
            if matches!(a.value, Expr::Lambda { .. }) {
                continue;
            }
            // a `ref` argument contributes its REFERENCE type (unreleased,
            // A1), so `def swap[T](a: ref T, b: ref T)` unifies `T` with the
            // type of the object named — the same body then serves every type
            let t = match &a.value {
                Expr::RefOf { .. } => self.check_ref_of(&a.value, scopes)?,
                other => self.check_expr(other, scopes)?,
            };
            self.unify_call_arg(name, i, &a.value, &t, &mut subst_t, &mut len_subst)?;
            arg_types[i] = Some(t);
        }
        for (i, a) in args.iter().enumerate() {
            if !matches!(a.value, Expr::Lambda { .. }) {
                continue;
            }
            let expected = {
                let g = &self.generics[name];
                let concrete = subst_type(&g.params[i].ty, &subst_t, &len_subst).ok();
                concrete.filter(|t| !mentions_type_param(t, &g.type_params))
            };
            let t = self.check_expr_expected(&a.value, scopes, expected.as_ref())?;
            self.unify_call_arg(name, i, &a.value, &t, &mut subst_t, &mut len_subst)?;
            arg_types[i] = Some(t);
        }
        let ret = subst_type(&self.generics[name].ret, &subst_t, &len_subst).map_err(|m| self.err("E_TYPE_007", pos.line, pos.col, m))?;
        let key = mangle(name, &self.generics[name].type_params, &subst_t, &len_subst, &self.generics[name].len_params);
        self.call_map.insert(call_expr as *const Expr as usize, key.clone());
        if !self.done.contains(&key) {
            // `where` constraints (unreleased, language-gaps B5): check the
            // concrete type bound to each constrained parameter. A capability
            // (`Eq` `Ord` ...) is checked against the type's operators/protocol
            // methods; any other name is a `trait` (unreleased, C4 residual)
            // and the concrete type must have a validated `impl` for it (a
            // trait value itself satisfies its own trait).
            for (tp, cap) in &self.generics[name].constraints {
                if let Some(actual) = subst_t.get(tp) {
                    let checked = if self.traits.contains_key(cap) {
                        check_trait_constraint(actual, cap, self.traits, self.impls)
                    } else {
                        check_constraint(actual, cap, &self.sigs, self.structs)
                    };
                    checked.map_err(|m| {
                        self.err("E_TYPE_007", pos.line, pos.col, format!("constraint `{tp}: {cap}` of '{name}' is not satisfied by {actual}: {m}"))
                    })?;
                }
            }
            self.done.insert(key.clone());
            let mut inst = self.generics[name].clone();
            inst.name = key;
            inst.type_params = Vec::new();
            inst.constraints = Vec::new();
            for p in &mut inst.params {
                p.ty = subst_type(&p.ty, &subst_t, &len_subst).map_err(|m| Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_007",  m))?;
                // `ref T` is legal as a declaration; the instantiated type
                // still has to be one a reference can name (`ref int | None`,
                // `ref dict[int]` and `ref fn(..)` are not)
                if matches!(p.ty, Type::Ref(_)) {
                    resolve_ty(&p.ty, self.structs).map_err(|m| Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_003",  m))?;
                }
            }
            inst.ret = ret.clone();
            let lps = self.generics[name].len_params.clone();
            subst_block_types(&mut inst.body, &subst_t, &len_subst, &lps).map_err(|m| self.err("E_TYPE_007", pos.line, pos.col, m))?;
            // checked in pass 4 as the same object codegen will emit
            self.queue.push_back(inst);
        }
        Ok(ret)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_struct_construction(
        &mut self,
        name: &str,
        layout: &StructInfo,
        args: &[Arg],
        pos: Pos,
        scopes: &mut Scopes,
    ) -> Result<Type, Diag> {
        // a trait name lives in the struct table as an empty entry (so it
        // resolves as a type); it is not constructible — a trait value comes
        // from a concrete struct widened into it (unreleased, C4 residual)
        if self.traits.contains_key(name) {
            return Err(self.err("E_TYPE_007", pos.line, pos.col, format!(
                "cannot construct trait '{name}': a trait value comes from a concrete struct that implements it (`impl {name} for SomeStruct:`), e.g. `s: {name} = SomeStruct(...)`"
            )));
        }
        // all arguments must be named
        for a in args {
            if a.name.is_none() {
                return Err(self.err("E_TYPE_004", a.value.pos().line, a.value.pos().col, format!("struct '{name}' must be constructed with named fields: {name}(field=value, ...)")));
            }
        }
        for a in args {
            let fname = a.name.as_ref().unwrap();
            let fty = layout
                .field_type(fname)
                .ok_or_else(|| self.err("E_TYPE_003", a.value.pos().line, a.value.pos().col, format!("struct '{name}' has no field '{fname}'")))?;
            let t = self.check_expr_expected(&a.value, scopes, Some(fty))?;
            if !self.assignable(fty, &t) {
                let note = self.trait_mismatch_note(fty, &t).unwrap_or_default();
                return Err(self.err("E_TYPE_002", a.value.pos().line, a.value.pos().col, format!("field '{fname}' of '{name}' must be {fty}, found {t}{note}")));
            }
        }
        // duplicates (error points at the duplicate argument itself)
        let mut seen: HashMap<&str, ()> = HashMap::new();
        for a in args.iter() {
            let an = a.name.as_ref().unwrap();
            if seen.insert(an.as_str(), ()).is_some() {
                return Err(self.err("E_TYPE_001", a.value.pos().line, a.value.pos().col, format!("field '{an}' given more than once in '{name}'")));
            }
        }
        // completeness
        if args.len() != layout.fields.len() {
            let provided: HashSet<&str> = args
                .iter()
                .map(|a| a.name.as_deref().unwrap_or_default())
                .collect();
            let missing: Vec<String> = layout
                .fields
                .iter()
                .filter(|(n, _)| !provided.contains(n.as_str()))
                .map(|(n, _)| n.clone())
                .collect();
            return Err(self.err("E_TYPE_004", pos.line, pos.col, format!(
                    "struct literal '{name}' is missing field(s): {}",
                    missing.join(", ")
                )));
        }
        Ok(Type::Struct(name.to_string()))
    }
}

// ---- generic helpers ----

/// unify a declared (possibly generic) type against a concrete type;
/// T-params fill subst_t, each length-parameter sentinel fills its own
/// entry in `len_subst` (keyed by the parameter's index — unreleased,
/// language-gaps B5). Returns false on mismatch.
fn unify(
    declared: &Type,
    actual: &Type,
    params: &[String],
    subst_t: &mut HashMap<String, Type>,
    len_subst: &mut HashMap<usize, usize>,
) -> bool {
    match declared {
        // a `ref` unifies with a `ref` only, element-wise (unreleased, A1):
        // `def swap[T](a: ref T, b: ref T)` binds T to the object type
        Type::Ref(de) => match actual {
            Type::Ref(ae) => unify(de, ae, params, subst_t, len_subst),
            _ => false,
        },
        // a type parameter binds to a VALUE type: `def f[T](x: T)` is never
        // instantiated with `ref int`, because the instance would then hold
        // a reference in a position the caller never spelled `ref` for
        Type::Struct(d) if params.contains(d) && matches!(actual, Type::Ref(_)) => false,
        Type::Struct(d) if params.contains(d) => match subst_t.get(d) {
            Some(prev) => prev == actual,
            None => {
                subst_t.insert(d.clone(), actual.clone());
                true
            }
        },
        Type::Array { elem: de, len: dl } if is_generic_len(*dl) => match actual {
            Type::Array { elem: ae, len: al } => {
                let idx = generic_len_index(*dl).unwrap_or(0);
                match len_subst.get(&idx) {
                    Some(&prev) => {
                        if prev != *al {
                            return false;
                        }
                    }
                    None => {
                        len_subst.insert(idx, *al);
                    }
                }
                unify(de, ae, params, subst_t, len_subst)
            }
            _ => false,
        },
        Type::Array { elem: de, len: dl } => match actual {
            Type::Array { elem: ae, len: al } if dl == al => unify(de, ae, params, subst_t, len_subst),
            _ => false,
        },
        // a generic parameter may sit inside a tuple: `def f[T](p: (T, int))`
        Type::Tuple(delems) => match actual {
            Type::Tuple(aelems) if delems.len() == aelems.len() => delems
                .iter()
                .zip(aelems)
                .all(|(d, a)| unify(d, a, params, subst_t, len_subst)),
            _ => false,
        },
        // `def f[T](s: set[T])` binds T to the ELEMENT type (unreleased, E7)
        Type::Set(de) => match actual {
            Type::Set(ae) => unify(de, ae, params, subst_t, len_subst),
            _ => false,
        },
        // closures (unreleased, C2): the signature unifies element-wise. A
        // raw function pointer also matches a closure parameter (the caller
        // will wrap it in an environment-less closure).
        Type::Closure { ret: dr, params: dp } => match actual {
            Type::Closure { ret: ar, params: ap } | Type::FnPtr { ret: ar, params: ap } => {
                dp.len() == ap.len()
                    && dp.iter().zip(ap).all(|(d, a)| unify(d, a, params, subst_t, len_subst))
                    && unify(dr, ar, params, subst_t, len_subst)
            }
            _ => false,
        },
        _ => declared == actual,
    }
}

/// substitute type params (T) and every length-parameter sentinel.
/// `len_subst` maps a length parameter's INDEX to its concrete length
/// (unreleased, language-gaps B5: more than one length parameter).
fn subst_type(t: &Type, subst_t: &HashMap<String, Type>, len_subst: &HashMap<usize, usize>) -> Result<Type, String> {
    match t {
        Type::Struct(d) => Ok(subst_t.get(d).cloned().unwrap_or_else(|| t.clone())),
        Type::Ref(inner) => Ok(Type::Ref(Box::new(subst_type(inner, subst_t, len_subst)?))),
        Type::Array { elem, len } => {
            let e = subst_type(elem, subst_t, len_subst)?;
            let l = if is_generic_len(*len) {
                let idx = generic_len_index(*len).unwrap_or(0);
                match len_subst.get(&idx) {
                    Some(&v) => v,
                    None => {
                        return Err(match idx {
                            0 => "cannot infer array length N (use it in a parameter)".into(),
                            i => format!("cannot infer array length {} (use it in a parameter)", generic_len_name(i)),
                        })
                    }
                }
            } else {
                *len
            };
            Ok(Type::Array { elem: Box::new(e), len: l })
        }
        Type::Tuple(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for e in elems {
                out.push(subst_type(e, subst_t, len_subst)?);
            }
            Ok(Type::Tuple(out))
        }
        Type::Set(inner) => Ok(Type::Set(Box::new(subst_type(inner, subst_t, len_subst)?))),
        Type::Dict(inner) => Ok(Type::Dict(Box::new(subst_type(inner, subst_t, len_subst)?))),
        Type::Generator(inner) => Ok(Type::Generator(Box::new(subst_type(inner, subst_t, len_subst)?))),
        Type::FnPtr { ret, params } => Ok(Type::FnPtr {
            ret: Box::new(subst_type(ret, subst_t, len_subst)?),
            params: params.iter().map(|p| subst_type(p, subst_t, len_subst)).collect::<Result<Vec<_>, _>>()?,
        }),
        Type::Closure { ret, params } => Ok(Type::Closure {
            ret: Box::new(subst_type(ret, subst_t, len_subst)?),
            params: params.iter().map(|p| subst_type(p, subst_t, len_subst)).collect::<Result<Vec<_>, _>>()?,
        }),
        other => Ok(other.clone()),
    }
}

/// the display name of a length-parameter index: N, M, N2, N3 ... (mirrors
/// `Type`'s Display so diagnostics and resolved bodies agree)
fn generic_len_name(idx: usize) -> String {
    match idx {
        0 => "N".to_string(),
        1 => "M".to_string(),
        i => format!("N{i}"),
    }
}

/// Check one `where` capability (`Eq`, `Ord`, `Add`, `Sub`, `Mul`, `Div`,
/// `Mod`, `Neg`, `Print`) against a concrete type (unreleased, language-gaps
/// B5). A builtin type satisfies it from its own operators; a struct
/// satisfies an operator capability through its protocol method (`op_eq`,
/// `op_lt`, ... — unreleased C5) declared in `sigs`.
fn check_constraint(
    t: &Type,
    cap: &str,
    sigs: &SigMap,
    structs: &StructTable,
) -> Result<(), String> {
    let ok = match cap {
        "Eq" => matches!(t, Type::Int | Type::Float | Type::Bool | Type::Str | Type::Set(_)),
        "Ord" => matches!(t, Type::Int | Type::Float | Type::Str),
        "Add" | "Sub" | "Mul" | "Div" | "Neg" => matches!(t, Type::Int | Type::Float),
        "Mod" => matches!(t, Type::Int),
        "Print" => t.is_printable(),
        other => return Err(format!("unknown capability '{other}'")),
    };
    if ok {
        return Ok(());
    }
    if let Type::Struct(s) = t {
        let proto = match cap {
            "Eq" => Some("op_eq"),
            "Ord" => Some("op_lt"),
            "Add" => Some("op_add"),
            "Sub" => Some("op_sub"),
            "Mul" => Some("op_mul"),
            "Div" => Some("op_div"),
            "Mod" => Some("op_mod"),
            "Neg" => Some("op_neg"),
            _ => None,
        };
        if let Some(proto) = proto {
            if structs.contains_key(s) && sigs.contains_key(&format!("{s}.{proto}")) {
                return Ok(());
            }
        }
    }
    Err(format!("{t} does not satisfy `{cap}`"))
}

/// Check a `where T: Trait` constraint (unreleased, C4 residual) against the
/// concrete type bound to T at an instantiation. A concrete struct satisfies
/// it exactly when a validated `impl Trait for Struct:` exists; a trait value
/// satisfies its own trait (so a generic function can be called with a
/// dynamically dispatched value and its body then dispatches on that value).
fn check_trait_constraint(actual: &Type, trait_name: &str, traits: &TraitTable, impls: &ImplSet) -> Result<(), String> {
    match actual {
        Type::Struct(s) if s == trait_name => Ok(()),
        Type::Struct(s) => {
            if impls.contains(&(trait_name.to_string(), s.clone())) {
                Ok(())
            } else if traits.contains_key(s) {
                Err(format!(
                    "trait '{s}' does not implement trait '{trait_name}' (a trait value only satisfies its own trait)"
                ))
            } else if traits.contains_key(trait_name) {
                Err(format!("type {s} does not implement trait '{trait_name}' (add `impl {trait_name} for {s}:`)"))
            } else {
                Err(format!("unknown trait '{trait_name}'"))
            }
        }
        other => Err(format!("{other} cannot implement trait '{trait_name}': only a struct can implement a trait")),
    }
}

/// may a value of type `actual` be stored where `declared` is expected?
///
/// v0.40.0 added exactly one widening: a `T` (or `None`) goes into a
/// `T | None` slot. Nothing else is implicit: in particular an `int` never
/// becomes a `float`, and a `T | None` never becomes a bare `T` (narrow it
/// with `is None` first). C2 adds the fn-pointer -> closure coercion.
fn assignable(declared: &Type, actual: &Type) -> bool {
    if declared == actual {
        return true;
    }
    match declared {
        Type::Opt(inner) => matches!(actual, Type::None) || **inner == *actual,
        // A named function is a raw C pointer; a closure value is `{code,
        // env}`. A raw function can be wrapped without an environment, so
        // `fn(...) -> ...` coerces into `closure(...) -> ...` of the SAME
        // signature. The reverse is not allowed: a capturing closure cannot
        // become a bare C function pointer.
        Type::Closure { ret: dr, params: dp } => match actual {
            Type::FnPtr { ret: ar, params: ap } => dr == ar && dp == ap,
            Type::Closure { ret: ar, params: ap } => dr == ar && dp == ap,
            _ => false,
        },
        _ => false,
    }
}

/// `None` on one side, a nullable variable on the other: yields the name and
/// the type each branch sees. `None` for either side of the tuple means "no
/// narrowing here" is impossible — the caller only uses the Some case.
fn narrow_target(cond: &Expr, scopes: &Scopes) -> Option<(String, Type, Type)> {
    let Expr::Binary { op, lhs, rhs, .. } = cond else { return None };
    let is_not = match op {
        crate::ast::BinOp::Is => false,
        crate::ast::BinOp::IsNot => true,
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
    let Type::Opt(inner) = scopes.get(name)?.clone() else { return None };
    let (then_ty, else_ty) = if is_not { ((*inner).clone(), Type::None) } else { (Type::None, (*inner).clone()) };
    Some((name.clone(), then_ty, else_ty))
}

fn has_generic_len(t: &Type) -> bool {
    match t {
        Type::Array { elem, len } => is_generic_len(*len) || has_generic_len(elem),
        Type::Tuple(elems) => elems.iter().any(has_generic_len),
        Type::Ref(inner) => has_generic_len(inner),
        Type::Set(inner) | Type::Dict(inner) | Type::Opt(inner) | Type::Generator(inner) => has_generic_len(inner),
        Type::FnPtr { ret, params } | Type::Closure { ret, params } => {
            has_generic_len(ret) || params.iter().any(has_generic_len)
        }
        _ => false,
    }
}

/// Does `t` still mention one of the generic declaration's type parameters?
/// Used by `instantiate_call` to decide whether an expected closure type is
/// concrete enough to give an unannotated lambda its parameter types.
fn mentions_type_param(t: &Type, type_params: &[String]) -> bool {
    match t {
        Type::Struct(n) => type_params.iter().any(|p| p == n),
        Type::Opt(i) | Type::Dict(i) | Type::Set(i) | Type::Ref(i) => mentions_type_param(i, type_params),
        Type::Array { elem, .. } => mentions_type_param(elem, type_params),
        Type::Tuple(elems) => elems.iter().any(|e| mentions_type_param(e, type_params)),
        Type::FnPtr { ret, params } | Type::Closure { ret, params } => {
            mentions_type_param(ret, type_params) || params.iter().any(|p| mentions_type_param(p, type_params))
        }
        Type::Generator(inner) => mentions_type_param(inner, type_params),
        _ => false,
    }
}

/// Does `t` mention a closure or raw function pointer? Expected-type
/// propagation into array/dict/tuple literals is used only for these: the
/// older inference paths keep their exact diagnostics for everything else.
fn mentions_callable(t: &Type) -> bool {
    match t {
        Type::Closure { .. } | Type::FnPtr { .. } => true,
        Type::Opt(i) | Type::Dict(i) | Type::Set(i) | Type::Ref(i) => mentions_callable(i),
        Type::Array { elem, .. } => mentions_callable(elem),
        Type::Tuple(elems) => elems.iter().any(mentions_callable),
        Type::Generator(inner) => mentions_callable(inner),
        _ => false,
    }
}

/// may a value of this type be named by a reference? (unreleased, A1) The
/// answer is "yes" for every type with a plain C value representation that a
/// variable can simply hold.
fn is_refable(t: &Type) -> bool {
    matches!(t, Type::Int | Type::Float | Type::Bool | Type::Str | Type::Struct(_) | Type::Array { .. } | Type::Tuple(_) | Type::Closure { .. })
}

/// why a value of type `t` cannot be named by a reference (unreleased, A1)
fn unrefable_why(t: &Type) -> &'static str {
    match t {
        Type::Dict(_) => "a dict is already a shared handle (every copy sees the same entries), so passing it by value already shares it",
        Type::Set(_) => "a set is already a shared handle (every copy sees the same elements), so passing it by value already shares it",
        Type::Generator(_) => "a generator is already a shared handle (every copy resumes the same iteration), so passing it by value already shares it",
        Type::Opt(_) | Type::None => "a nullable slot is a tagged carrier, not the value — bind the value to a plain local first (`v = x` inside an `is not None` branch)",
        Type::FnPtr { .. } => "a function pointer is a plain value (its raw address is to_int(f))",
        Type::Void => "void has no value to name",
        Type::TypeInfo | Type::ReflectValue => "a reflection handle is a plain pointer value: copy the binding instead of taking a reference to it",
        _ => "only an int, float, bool, string, struct, array, tuple or closure value can be named",
    }
}

/// does this type mention a `ref` anywhere? (unreleased, A1) A reference may
/// be the whole type of a parameter or of an annotated binding and nothing
/// else, so every position that STORES a type asks this.
fn contains_ref(t: &Type) -> bool {
    match t {
        Type::Ref(_) => true,
        Type::Array { elem, .. } | Type::Opt(elem) | Type::Dict(elem) | Type::Set(elem) | Type::Generator(elem) => contains_ref(elem),
        Type::Tuple(elems) => elems.iter().any(contains_ref),
        Type::FnPtr { ret, params } | Type::Closure { ret, params } => contains_ref(ret) || params.iter().any(contains_ref),
        _ => false,
    }
}

/// The "you cannot put a `ref` there" sentence (unreleased, A1). ONE text,
/// for the same reason `slice_msg` is one text: a rule that reads differently
/// depending on which arm fired reads as two rules.
const REF_NOT_STORED: &str =
    "a `ref` can only be the whole type of a parameter or of a binding (`ref T`); it is never stored inside another type";

/// How many leading parameters a call MUST pass (v0.51.0): the ones with no
/// default. The declaration check already rejects a defaulted parameter
/// followed by a plain one, so the defaulted ones are always a suffix and
/// counting the prefix is exact.
fn required_arity(params: &[Param]) -> usize {
    params.iter().take_while(|p| p.default.is_none()).count()
}

/// The outer locals an expression reads without binding them (unreleased,
/// language-gaps C2). Used by `check_lambda` to decide what goes into the
/// closure's environment. Parameters of nested lambdas and comprehension
/// variables are bound where they appear; a name that is not in `scopes` is a
/// global (function / struct / enum / builtin) and is never captured.
fn collect_lambda_free_vars(e: &Expr, bound: &mut Vec<String>, scopes: &Scopes, out: &mut BTreeSet<String>) {
    let is_free = |name: &str, bound: &[String]| !bound.iter().any(|b| b == name) && scopes.contains_key(name);
    match e {
        Expr::Var { name, .. } => {
            if is_free(name, bound) {
                out.insert(name.clone());
            }
        }
        Expr::Call { name, args, .. } => {
            // a call to a local closure / function pointer names that local
            if is_free(name, bound) {
                out.insert(name.clone());
            }
            for a in args {
                collect_lambda_free_vars(&a.value, bound, scopes, out);
            }
        }
        Expr::MethodCall { recv, args, .. } => {
            collect_lambda_free_vars(recv, bound, scopes, out);
            for a in args {
                collect_lambda_free_vars(&a.value, bound, scopes, out);
            }
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => {
            collect_lambda_free_vars(expr, bound, scopes, out)
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_lambda_free_vars(lhs, bound, scopes, out);
            collect_lambda_free_vars(rhs, bound, scopes, out);
        }
        Expr::Index { arr, idx, .. } => {
            collect_lambda_free_vars(arr, bound, scopes, out);
            collect_lambda_free_vars(idx, bound, scopes, out);
        }
        Expr::Slice { base, from, to, .. } => {
            collect_lambda_free_vars(base, bound, scopes, out);
            if let Some(x) = from {
                collect_lambda_free_vars(x, bound, scopes, out);
            }
            if let Some(x) = to {
                collect_lambda_free_vars(x, bound, scopes, out);
            }
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            collect_lambda_free_vars(then_expr, bound, scopes, out);
            collect_lambda_free_vars(cond, bound, scopes, out);
            collect_lambda_free_vars(else_expr, bound, scopes, out);
        }
        Expr::Field { obj, .. } => collect_lambda_free_vars(obj, bound, scopes, out),
        Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } => {
            for x in elems {
                collect_lambda_free_vars(x, bound, scopes, out);
            }
        }
        Expr::ArrayRep { elem, .. } => collect_lambda_free_vars(elem, bound, scopes, out),
        Expr::DictLit { entries, .. } => {
            for (k, v) in entries {
                collect_lambda_free_vars(k, bound, scopes, out);
                collect_lambda_free_vars(v, bound, scopes, out);
            }
        }
        Expr::SetLit { elems, .. } => {
            for x in elems {
                collect_lambda_free_vars(x, bound, scopes, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                collect_lambda_free_vars(v, bound, scopes, out);
            }
        }
        Expr::Comp { key, expr, iter, cond, var, .. } => {
            collect_lambda_free_vars(iter, bound, scopes, out);
            bound.push(var.clone());
            if let Some(k) = key {
                collect_lambda_free_vars(k, bound, scopes, out);
            }
            collect_lambda_free_vars(expr, bound, scopes, out);
            if let Some(c) = cond {
                collect_lambda_free_vars(c, bound, scopes, out);
            }
            bound.pop();
        }
        Expr::Lambda { params, body, .. } => {
            let n = params.len();
            for p in params {
                bound.push(p.name.clone());
            }
            collect_lambda_free_vars(body, bound, scopes, out);
            for _ in 0..n {
                bound.pop();
            }
        }
        Expr::Int(..) | Expr::Float(..) | Expr::Str(..) | Expr::Bool(..) | Expr::NoneLit(_) | Expr::SizeOf { .. } => {}
    }
}

/// The first variable an expression names that `is_forbidden` accepts, for
/// the default-value check above. Every sub-expression is visited: a default
/// may legally nest a call, and a parameter reference can hide inside one.
fn first_var_naming(e: &Expr, is_forbidden: &dyn Fn(&str) -> bool) -> Option<String> {
    match e {
        Expr::Var { name, .. } => is_forbidden(name).then(|| name.clone()),
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => first_var_naming(expr, is_forbidden),
        Expr::Binary { lhs, rhs, .. } => first_var_naming(lhs, is_forbidden).or_else(|| first_var_naming(rhs, is_forbidden)),
        Expr::Index { arr, idx, .. } => first_var_naming(arr, is_forbidden).or_else(|| first_var_naming(idx, is_forbidden)),
        Expr::Slice { base, from, to, .. } => first_var_naming(base, is_forbidden)
            .or_else(|| from.as_deref().and_then(|b| first_var_naming(b, is_forbidden)))
            .or_else(|| to.as_deref().and_then(|b| first_var_naming(b, is_forbidden))),
        Expr::IfExp { then_expr, cond, else_expr, .. } => first_var_naming(cond, is_forbidden)
            .or_else(|| first_var_naming(then_expr, is_forbidden))
            .or_else(|| first_var_naming(else_expr, is_forbidden)),
        Expr::Field { obj, .. } => first_var_naming(obj, is_forbidden),
        Expr::ArrayLit { elems, .. } => elems.iter().find_map(|x| first_var_naming(x, is_forbidden)),
        Expr::TupleLit { elems, .. } => elems.iter().find_map(|x| first_var_naming(x, is_forbidden)),
        Expr::Comp { key, expr, iter, cond, .. } => first_var_naming(iter, is_forbidden)
            .or_else(|| key.as_deref().and_then(|k| first_var_naming(k, is_forbidden)))
            .or_else(|| first_var_naming(expr, is_forbidden))
            .or_else(|| cond.as_deref().and_then(|c| first_var_naming(c, is_forbidden))),
        Expr::ArrayRep { elem, .. } => first_var_naming(elem, is_forbidden),
        Expr::DictLit { entries, .. } => entries
            .iter()
            .find_map(|(k, v)| first_var_naming(k, is_forbidden).or_else(|| first_var_naming(v, is_forbidden))),
        Expr::SetLit { elems, .. } => elems.iter().find_map(|e| first_var_naming(e, is_forbidden)),
        Expr::StructLit { fields, .. } => fields.iter().find_map(|(_, v)| first_var_naming(v, is_forbidden)),
        // A lambda's own parameters are bound inside its body; any other
        // name it reads is still evaluated where the lambda is created, so
        // the same default-value rule applies.
        Expr::Lambda { params, body, .. } => {
            let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
            first_var_naming(body, &|n| !names.contains(&n) && is_forbidden(n))
        }
        Expr::Call { args, .. } => args.iter().find_map(|a| first_var_naming(&a.value, is_forbidden)),
        // `p.norm(x)`: the receiver and the explicit arguments; the method
        // name is a type member, never a variable
        Expr::MethodCall { recv, args, .. } => first_var_naming(recv, is_forbidden)
            .or_else(|| args.iter().find_map(|a| first_var_naming(&a.value, is_forbidden))),
        Expr::Int(..) | Expr::Float(..) | Expr::Str(..) | Expr::Bool(..) | Expr::NoneLit(_) | Expr::SizeOf { .. } => None,
    }
}

fn subst_block_types(
    block: &mut Block,
    subst_t: &HashMap<String, Type>,
    len_subst: &HashMap<usize, usize>,
    len_params: &[String],
) -> Result<(), String> {
    for stmt in &mut block.stmts {
        subst_stmt_types(stmt, subst_t, len_subst, len_params)?;
    }
    Ok(())
}

fn subst_stmt_types(
    stmt: &mut Stmt,
    subst_t: &HashMap<String, Type>,
    len_subst: &HashMap<usize, usize>,
    len_params: &[String],
) -> Result<(), String> {
    match stmt {
        Stmt::Let { ty: Some(t), expr, .. } => {
            *t = subst_type(t, subst_t, len_subst)?;
            subst_expr(expr, subst_t, len_subst, len_params)
        }
        Stmt::Let { expr, .. } => {
            subst_expr(expr, subst_t, len_subst, len_params)
        }
        Stmt::Assign { target, expr, .. } => {
            subst_expr(target, subst_t, len_subst, len_params)?;
            subst_expr(expr, subst_t, len_subst, len_params)
        }
        Stmt::If { cond, then_block, else_block, .. } => {
            subst_expr(cond, subst_t, len_subst, len_params)?;
            subst_block_types(then_block, subst_t, len_subst, len_params)?;
            if let Some(eb) = else_block {
                subst_block_types(eb, subst_t, len_subst, len_params)?;
            }
            Ok(())
        }
        Stmt::While { cond, body, .. } => {
            subst_expr(cond, subst_t, len_subst, len_params)?;
            subst_block_types(body, subst_t, len_subst, len_params)
        }
        Stmt::For { iter, body, .. } => {
            match iter {
                ForIter::Range(args) => {
                    for a in args {
                        subst_expr(a, subst_t, len_subst, len_params)?;
                    }
                }
                ForIter::Array(e) | ForIter::Dict(e) => subst_expr(e, subst_t, len_subst, len_params)?,
            }
            subst_block_types(body, subst_t, len_subst, len_params)
        }
        Stmt::Return { expr: Some(e), .. } => {
            subst_expr(e, subst_t, len_subst, len_params)
        }
        Stmt::ExprStmt { expr } => {
            subst_expr(expr, subst_t, len_subst, len_params)
        }
        Stmt::With { expr, body, .. } => {
            subst_expr(expr, subst_t, len_subst, len_params)?;
            subst_block_types(body, subst_t, len_subst, len_params)
        }
        Stmt::Yield { expr, .. } => subst_expr(expr, subst_t, len_subst, len_params),
        _ => Ok(()),
    }
}

/// replace every length parameter with its concrete int constant in
/// expressions, and a `sizeof(T)` operand with its instantiated type
/// (unreleased). `len_params` maps each length parameter NAME to its index
/// into `len_subst` (unreleased, language-gaps B5).
fn subst_expr(
    e: &mut Expr,
    subst_t: &HashMap<String, Type>,
    len_subst: &HashMap<usize, usize>,
    len_params: &[String],
) -> Result<(), String> {
    if let Expr::SizeOf { ty, .. } = e {
        *ty = subst_type(ty, subst_t, len_subst)?;
        return Ok(());
    }
    match e {
        Expr::Var { name, .. } => {
            if let Some(idx) = len_params.iter().position(|p| p == name) {
                if let Some(&v) = len_subst.get(&idx) {
                    *e = Expr::Int(v as i64, Pos { line: 0, col: 0, file: u32::MAX });
                }
            }
        }
        Expr::Unary { expr, .. } | Expr::RefOf { expr, .. } => subst_expr(expr, subst_t, len_subst, len_params)?,
        Expr::Binary { lhs, rhs, .. } => {
            subst_expr(lhs, subst_t, len_subst, len_params)?;
            subst_expr(rhs, subst_t, len_subst, len_params)?;
        }
        Expr::Index { arr, idx, .. } => {
            subst_expr(arr, subst_t, len_subst, len_params)?;
            subst_expr(idx, subst_t, len_subst, len_params)?;
        }
        Expr::Slice { base, from, to, .. } => {
            subst_expr(base, subst_t, len_subst, len_params)?;
            if let Some(f) = from {
                subst_expr(f, subst_t, len_subst, len_params)?;
            }
            if let Some(t) = to {
                subst_expr(t, subst_t, len_subst, len_params)?;
            }
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            subst_expr(cond, subst_t, len_subst, len_params)?;
            subst_expr(then_expr, subst_t, len_subst, len_params)?;
            subst_expr(else_expr, subst_t, len_subst, len_params)?;
        }
        Expr::Field { obj, .. } => subst_expr(obj, subst_t, len_subst, len_params)?,
        Expr::ArrayLit { elems, .. } => {
            for x in elems {
                subst_expr(x, subst_t, len_subst, len_params)?;
            }
        }
        Expr::ArrayRep { elem, .. } => subst_expr(elem, subst_t, len_subst, len_params)?,
        Expr::Comp { key, expr, iter, cond, .. } => {
            subst_expr(iter, subst_t, len_subst, len_params)?;
            if let Some(k) = key {
                subst_expr(k, subst_t, len_subst, len_params)?;
            }
            subst_expr(expr, subst_t, len_subst, len_params)?;
            if let Some(c) = cond {
                subst_expr(c, subst_t, len_subst, len_params)?;
            }
        }
        Expr::DictLit { entries, .. } => {
            for (k, v) in entries {
                subst_expr(k, subst_t, len_subst, len_params)?;
                subst_expr(v, subst_t, len_subst, len_params)?;
            }
        }
        Expr::SetLit { elems, .. } => {
            for e in elems {
                subst_expr(e, subst_t, len_subst, len_params)?;
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                subst_expr(&mut a.value, subst_t, len_subst, len_params)?;
            }
        }
        Expr::MethodCall { recv, args, .. } => {
            subst_expr(recv, subst_t, len_subst, len_params)?;
            for a in args {
                subst_expr(&mut a.value, subst_t, len_subst, len_params)?;
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, fe) in fields {
                subst_expr(fe, subst_t, len_subst, len_params)?;
            }
        }
        Expr::Cast { expr, .. } => subst_expr(expr, subst_t, len_subst, len_params)?,
        Expr::Lambda { params, ret, body, .. } => {
            for p in params {
                if let Some(t) = &mut p.ty {
                    *t = subst_type(t, subst_t, len_subst)?;
                }
            }
            if let Some(r) = ret {
                *r = subst_type(r, subst_t, len_subst)?;
            }
            subst_expr(body, subst_t, len_subst, len_params)?;
        }
        _ => {}
    }
    Ok(())
}

/// deterministic mangled name for an instance: `name.<slug>...<len0>...<lenK>`
/// — the length suffixes are in length-parameter order (unreleased B5; a
/// single length parameter keeps the one-suffix spelling exactly).
fn mangle(
    name: &str,
    params: &[String],
    subst_t: &HashMap<String, Type>,
    len_subst: &HashMap<usize, usize>,
    len_params: &[String],
) -> String {
    let mut key = String::from(name);
    for p in params {
        match subst_t.get(p) {
            Some(t) => {
                key.push('.');
                key.push_str(&type_slug(t));
            }
            None => {
                // param unused in the body — still part of the key
                key.push_str(".?");
            }
        }
    }
    for (idx, _) in len_params.iter().enumerate() {
        if let Some(len) = len_subst.get(&idx) {
            key.push('.');
            key.push_str(&len.to_string());
        }
    }
    key
}

fn type_slug(t: &Type) -> String {
    match t {
        Type::Int => "i".into(),
        Type::Float => "f".into(),
        Type::Bool => "b".into(),
        Type::Str => "s".into(),
        Type::Void => "v".into(),
        Type::None => "z".into(),
        Type::Opt(inner) => format!("n{}", type_slug(inner)),
        Type::Dict(inner) => format!("d{}", type_slug(inner)),
        Type::Set(inner) => format!("e{}", type_slug(inner)),
        Type::Generator(inner) => format!("g{}", type_slug(inner)),
        // a reference to T is `r` + T's slug: `swap[T](a: ref T)` and a
        // by-value twin never share an instance name
        Type::Ref(inner) => format!("r{}", type_slug(inner)),
        Type::Array { elem, len } => format!("a{}x{}", type_slug(elem), len),
        Type::Struct(n) => format!("s_{n}"),
        // `Any` has one runtime representation for every element type
        Type::Any => "y".into(),
        // the reflection handles (unreleased, language-gaps A4) are pointers;
        // each gets its own generic-instance slug so `show[T](x: T)` over
        // `TypeInfo` and over `int` never share an instance name
        Type::TypeInfo => "ti".into(),
        Type::ReflectValue => "ry".into(),
        // two structurally equal tuples ARE the same type, so the slug has to
        // be built from the element slugs
        Type::Tuple(elems) => {
            let mut slug = String::from("t");
            for e in elems {
                slug.push('_');
                slug.push_str(&type_slug(e));
            }
            slug
        }
        // a function pointer is part of a generic instance's identity: two
        // instances differing only in a callback's signature are different
        // functions (v0.40.0)
        Type::FnPtr { ret, params } => {
            let mut slug = format!("fn_{}", type_slug(ret));
            for p in params {
                slug.push('_');
                slug.push_str(&type_slug(p));
            }
            slug
        }
        // A closure is part of a generic instance's identity exactly like a
        // function pointer: `closure(int) -> int` and `closure(string) -> int`
        // are different types.
        Type::Closure { ret, params } => {
            let mut slug = format!("cl_{}", type_slug(ret));
            for p in params {
                slug.push('_');
                slug.push_str(&type_slug(p));
            }
            slug
        }
    }
}

// ---- struct table construction ----

/// the eight builtin `where` capabilities (unreleased, B5). Any other name in
/// a `where` clause must be a declared `trait` (unreleased, C4 residual).
fn is_capability(name: &str) -> bool {
    matches!(name, "Eq" | "Ord" | "Add" | "Sub" | "Mul" | "Div" | "Mod" | "Neg" | "Print")
}

/// Collect `trait Name:` declarations into a `TraitTable` (unreleased, C4
/// residual). Traits share the type-name space with structs and enums: every
/// trait name is FIRST reserved as an empty `StructTable` entry, so a
/// trait-typed value is an ordinary `Type::Struct(trait)` handle that can sit
/// in a field, array, nullable or generic, and signatures that mention the
/// trait (including each method's `self: <Trait>`) resolve through the same
/// `resolve_ty` every other annotation uses.
///
/// The contract is validated here, at the declaration:
///   * the name is not a builtin capability and not already a struct/enum;
///   * at least one method (an empty trait has no vtable to dispatch through);
///   * method names are unique in the trait;
///   * the first parameter is the receiver `self: <Trait>`;
///   * no default values, no `ref` parameters or return, no void parameter;
///   * every parameter/return type resolves.
/// The method ORDER is the runtime vtable slot order.
/// Names of the `trait` declarations, validated before anything else: a
/// duplicate trait name and a name reserved for a builtin `where` capability
/// are rejected here. The names themselves are reserved in the struct table by
/// `collect_structs_with_enums` (so a struct FIELD may have a trait type — the
/// field pass then resolves it like any other type name).
fn check_trait_names(decls: &[TraitDecl]) -> Result<(), Diag> {
    let mut seen: Vec<&str> = Vec::new();
    for t in decls {
        if seen.contains(&t.name.as_str()) {
            return Err(Diag::at("type", t.pos.file,  t.pos.line,  t.pos.col, "E_TYPE_001",  format!("trait '{}' is defined more than once", t.name)));
        }
        if is_capability(&t.name) {
            return Err(Diag::at(
                "type",
                t.pos.file,
                t.pos.line,
                t.pos.col,
                "E_TYPE_013",
                format!("trait name '{}' is reserved for a builtin `where` capability; choose another name", t.name),
            ));
        }
        seen.push(&t.name);
    }
    Ok(())
}

/// Collect `trait Name:` declarations into a `TraitTable` (unreleased, C4
/// residual). Traits share the type-name space with structs and enums: the
/// trait names were already reserved as EMPTY `StructTable` entries by
/// `collect_structs_with_enums`, so a trait-typed value is an ordinary
/// `Type::Struct(trait)` handle that can sit in a field, array, nullable or
/// generic, and signatures that mention the trait (including each method's
/// `self: <Trait>`) resolve through the same `resolve_ty` every other
/// annotation uses.
///
/// The contract is validated here, at the declaration:
///   * at least one method (an empty trait has no vtable to dispatch through);
///   * method names are unique in the trait;
///   * the first parameter is the receiver `self: <Trait>`;
///   * no default values, no `ref` parameters or return, no void parameter;
///   * every parameter/return type resolves.
/// The method ORDER is the runtime vtable slot order.
fn collect_traits(decls: &[TraitDecl], structs: &StructTable) -> Result<TraitTable, Diag> {
    let mut table: TraitTable = HashMap::default();
    for t in decls {
        table.insert(t.name.clone(), TraitInfo { methods: Vec::new() });
    }
    for t in decls {
        let mut methods: Vec<TraitMethod> = Vec::new();
        for m in &t.methods {
            if methods.iter().any(|x| x.name == m.name) {
                return Err(Diag::at("type", m.pos.file,  m.pos.line,  m.pos.col, "E_TYPE_001",  format!("trait '{}' declares method '{}' more than once", t.name, m.name)));
            }
            let Some(first) = m.params.first() else {
                return Err(Diag::at(
                    "type",
                    m.pos.file,
                    m.pos.line,
                    m.pos.col,
                    "E_TYPE_007",
                    format!("trait method '{}.{}' needs a receiver parameter: write `def {}(self: {}, ...) -> ...`", t.name, m.name, m.name, t.name),
                ));
            };
            if first.ty != Type::Struct(t.name.clone()) {
                return Err(Diag::at(
                    "type",
                    first.pos.file,
                    first.pos.line,
                    first.pos.col,
                    "E_TYPE_007",
                    format!(
                        "trait method '{}.{}' must take the trait itself as its receiver (`self: {}`), found `{}: {}`",
                        t.name, m.name, t.name, first.name, first.ty
                    ),
                ));
            }
            for (i, p) in m.params.iter().enumerate() {
                if m.params[..i].iter().any(|q| q.name == p.name) {
                    return Err(Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_001",  format!("duplicate parameter '{}' in trait method '{}.{}'", p.name, t.name, m.name)));
                }
                if p.default.is_some() {
                    return Err(Diag::at(
                        "type",
                        p.pos.file,
                        p.pos.line,
                        p.pos.col,
                        "E_TYPE_007",
                        format!(
                            "a trait method cannot have a default parameter value (found '{}' in '{}.{}'): every impl must match the declared arity",
                            p.name, t.name, m.name
                        ),
                    ));
                }
                if p.ty == Type::Void {
                    return Err(Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_002",  format!("parameter '{}' of trait method '{}.{}' cannot have type void", p.name, t.name, m.name)));
                }
                if contains_ref(&p.ty) {
                    return Err(Diag::at(
                        "type",
                        p.pos.file,
                        p.pos.line,
                        p.pos.col,
                        "E_TYPE_007",
                        format!("a trait method cannot take a reference parameter ('{}'): a reference is non-escaping and cannot cross a dynamic dispatch call", p.name),
                    ));
                }
                resolve_ty(&p.ty, structs).map_err(|msg| Diag::at("type", p.pos.file,  p.pos.line,  p.pos.col, "E_TYPE_003",  msg))?;
            }
            if contains_ref(&m.ret) {
                return Err(Diag::at("type", m.pos.file,  m.pos.line,  m.pos.col, "E_TYPE_006",  format!("trait method '{}.{}' cannot return a reference", t.name, m.name)));
            }
            resolve_ty(&m.ret, structs).map_err(|msg| Diag::at("type", m.pos.file,  m.pos.line,  m.pos.col, "E_TYPE_003",  msg))?;
            methods.push(TraitMethod {
                name: m.name.clone(),
                params: m.params[1..].iter().map(|p| (p.name.clone(), p.ty.clone())).collect(),
                ret: m.ret.clone(),
                pos: m.pos,
            });
        }
        table.get_mut(&t.name).unwrap().methods = methods;
    }
    Ok(table)
}

/// Structural validation of every `impl Trait for Type:` block (unreleased,
/// C4 residual): the trait is declared, the target is a concrete struct (not
/// a trait, not an enum, not an unknown name), and a trait is implemented at
/// most once per struct. Run BEFORE pass 1 so a duplicate impl is reported as
/// a duplicate IMPL (not as a duplicate `<Type>.<method>` function), and an
/// unknown target as an impl-target error.
fn check_impl_targets(
    decls: &[ImplDecl],
    traits: &TraitTable,
    structs: &StructTable,
    enums: &EnumTable,
) -> Result<(), Diag> {
    let mut seen: ImplSet = HashSet::default();
    for imp in decls {
        let (tr, ty) = (&imp.trait_name, &imp.type_name);
        let diag = |file: u32, line: usize, col: usize, code: &'static str, msg: String| Diag::at("type", file, line, col, code, msg);
        if !traits.contains_key(tr) {
            return Err(diag(
                imp.pos.file,
                imp.pos.line,
                imp.pos.col,
                "E_TYPE_007",
                format!("impl of unknown trait '{tr}' for '{ty}': declare `trait {tr}:` (or import it) before implementing it"),
            ));
        }
        if traits.contains_key(ty) {
            return Err(diag(
                imp.pos.file,
                imp.pos.line,
                imp.pos.col,
                "E_TYPE_007",
                format!("a trait cannot implement another trait (`impl {tr} for {ty}`): implement {tr} for a struct instead"),
            ));
        }
        if enums.contains_key(ty) {
            return Err(diag(
                imp.pos.file,
                imp.pos.line,
                imp.pos.col,
                "E_TYPE_007",
                format!("only a struct can implement a trait: '{ty}' is an enum (an enum value is already a heap handle — `match` on it instead)"),
            ));
        }
        if !structs.contains_key(ty) {
            return Err(diag(
                imp.pos.file,
                imp.pos.line,
                imp.pos.col,
                "E_TYPE_007",
                format!("impl target '{ty}' is not a known struct type: `impl {tr} for {ty}:` needs a struct declared in this program or imported"),
            ));
        }
        if !seen.insert((tr.clone(), ty.clone())) {
            return Err(diag(
                imp.pos.file,
                imp.pos.line,
                imp.pos.col,
                "E_TYPE_001",
                format!("duplicate impl of trait '{tr}' for type '{ty}': a trait is implemented at most once per struct"),
            ));
        }
    }
    Ok(())
}

/// Validate every `impl Trait for Type:` block (unreleased, C4 residual)
/// against the trait and the signatures pass 1 collected. The impl's methods
/// are already ordinary `<Type>.<name>` functions in `sigs`; this pass proves
/// the block is a COMPLETE, EXACT implementation:
///
///   * the trait is declared; the target is a concrete struct (not a trait,
///     not an enum, not an unknown name);
///   * a trait is implemented at most once per struct (duplicate impl);
///   * every trait method is implemented, and nothing the trait does not
///     declare is (a block may only contain the trait's methods — extra
///     behavior is an ordinary `def Type.name` outside the block);
///   * each method takes `self: <Type>` first, has no defaults, and matches
///     the trait's explicit parameter types and return type exactly.
fn collect_impls(
    decls: &[ImplDecl],
    traits: &TraitTable,
    structs: &StructTable,
    enums: &EnumTable,
    sigs: &SigMap,
) -> Result<ImplSet, Diag> {
    check_impl_targets(decls, traits, structs, enums)?;
    let mut set: ImplSet = HashSet::default();
    for imp in decls {
        let (tr, ty) = (&imp.trait_name, &imp.type_name);
        let diag = |file: u32, line: usize, col: usize, code: &'static str, msg: String| Diag::at("type", file, line, col, code, msg);
        let tinfo = traits.get(tr).expect("validated by check_impl_targets");
        set.insert((tr.clone(), ty.clone()));
        // a method the trait does not declare is not part of the contract
        for (mname, mpos) in &imp.methods {
            if !tinfo.methods.iter().any(|m| &m.name == mname) {
                let declared: Vec<String> = tinfo.methods.iter().map(|m| m.name.clone()).collect();
                return Err(diag(
                    mpos.file,
                    mpos.line,
                    mpos.col,
                    "E_TYPE_007",
                    format!(
                        "method '{mname}' in `impl {tr} for {ty}` is not declared by trait '{tr}' (trait methods: {}); put extra behavior in an ordinary `def {ty}.{mname}(...)` outside the impl block",
                        declared.join(", ")
                    ),
                ));
            }
        }
        // every trait method must be present with the exact signature
        for tm in &tinfo.methods {
            let Some((_, mpos)) = imp.methods.iter().find(|(n, _)| n == &tm.name) else {
                return Err(diag(
                    imp.pos.file,
                    imp.pos.line,
                    imp.pos.col,
                    "E_TYPE_007",
                    format!(
                        "impl of trait '{tr}' for '{ty}' is missing method '{}': add `def {}(self: {ty}, ...) -> ...` to the impl block",
                        tm.name, tm.name
                    ),
                ));
            };
            let fname = format!("{ty}.{}", tm.name);
            let Some(sig) = sigs.get(&fname) else {
                return Err(Diag::internal_at(mpos.file, mpos.line, mpos.col,
                    format!("internal error: impl method '{fname}' was not registered as a function signature")));
            };
            // the expected and actual signatures, spelled the way the source does
            let mut exp_parts: Vec<String> = vec![format!("self: {ty}")];
            for (n, t) in &tm.params {
                exp_parts.push(format!("{n}: {t}"));
            }
            let expected = format!("def {}({}) -> {}", tm.name, exp_parts.join(", "), tm.ret);
            let mut got_parts: Vec<String> = Vec::new();
            for (i, t) in sig.params.iter().enumerate() {
                let pn = if i == 0 {
                    "self".to_string()
                } else {
                    tm.params.get(i - 1).map(|(n, _)| n.clone()).unwrap_or_else(|| format!("arg{i}"))
                };
                got_parts.push(format!("{pn}: {t}"));
            }
            let found = format!("def {}({}) -> {}", tm.name, got_parts.join(", "), sig.ret);
            if sig.params.first() != Some(&Type::Struct(ty.clone())) {
                let got = sig
                    .params
                    .first()
                    .map(|t| format!("{t}"))
                    .unwrap_or_else(|| "no parameters".to_string());
                return Err(diag(
                    mpos.file,
                    mpos.line,
                    mpos.col,
                    "E_TYPE_007",
                    format!(
                        "method '{}' of `impl {tr} for {ty}` must take `self: {ty}` as its first parameter, found {got}",
                        tm.name
                    ),
                ));
            }
            if sig.required != sig.params.len() {
                return Err(diag(
                    mpos.file,
                    mpos.line,
                    mpos.col,
                    "E_TYPE_007",
                    format!(
                        "method '{}' of `impl {tr} for {ty}` cannot have default parameter values: trait '{tr}' fixes the signature `{expected}`",
                        tm.name
                    ),
                ));
            }
            let expected_params: Vec<Type> = std::iter::once(Type::Struct(ty.clone()))
                .chain(tm.params.iter().map(|(_, t)| t.clone()))
                .collect();
            if sig.params != expected_params || sig.ret != tm.ret {
                return Err(diag(
                    mpos.file,
                    mpos.line,
                    mpos.col,
                    "E_TYPE_007",
                    format!("method '{}' of `impl {tr} for {ty}` does not match trait '{tr}': expected `{expected}`, found `{found}`", tm.name),
                ));
            }
        }
    }
    Ok(set)
}

/// Collect the `enum` declarations into an `EnumTable` (unreleased,
/// language-gaps B1). A variant's fields are positional; their declared
/// names are kept for diagnostics. An enum may refer to itself or to sibling
/// enums: the value is a HEAP HANDLE, so recursion has no size penalty and is
/// allowed (unlike a struct's by-value fields).
fn collect_enums(decls: &[EnumDecl], structs: &StructTable) -> Result<EnumTable, Diag> {
    let mut table: EnumTable = HashMap::default();
    for e in decls {
        if table.contains_key(&e.name) {
            return Err(Diag::at("type", e.pos.file,  e.pos.line,  e.pos.col, "E_TYPE_001",  format!("enum '{}' is defined more than once", e.name)));
        }
        let mut variants: Vec<(String, Vec<(String, Type)>)> = Vec::new();
        for v in &e.variants {
            if variants.iter().any(|(n, _)| n == &v.name) {
                return Err(Diag::at("type", v.pos.file,  v.pos.line,  v.pos.col, "E_TYPE_001",  format!("duplicate variant '{}' in enum '{}'", v.name, e.name)));
            }
            let mut fields: Vec<(String, Type)> = Vec::new();
            for (i, f) in v.fields.iter().enumerate() {
                if v.fields[..i].iter().any(|q| q.name == f.name) {
                    return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("duplicate field '{}' in variant '{}'", f.name, v.name)));
                }
                resolve_ty(&f.ty, structs).map_err(|m| Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_003",  m))?;
                if contains_ref(&f.ty) {
                    return Err(Diag::at(
                        "type",
                        f.pos.file,
                        f.pos.line,
                        f.pos.col,
                        "E_TYPE_006",
                        format!("variant field '{}' cannot hold a reference: {REF_NOT_STORED}", f.name),
                    ));
                }
                fields.push((f.name.clone(), f.ty.clone()));
            }
            variants.push((v.name.clone(), fields));
        }
        table.insert(e.name.clone(), EnumInfo { variants });
    }
    Ok(table)
}

// Test-only observation of actual DFS expansion, isolated per test thread.
// Both the counter and its increment compile out of non-test builds.
#[cfg(test)]
std::thread_local! {
    static STRUCT_CYCLE_EXPANSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn collect_structs_with_enums(decls: &[StructDecl], enum_decls: &[EnumDecl], trait_decls: &[TraitDecl]) -> Result<StructTable, Diag> {
    let mut table: StructTable = HashMap::default();

    // pass 1: reserve all names (allows forward references between structs).
    // An enum name shares the type-name space: it is reserved here too as an
    // EMPTY entry (an enum value is a heap handle, so it never appears as a
    // by-value struct field and the cycle pass leaves it alone).
    for s in decls {
        if table.contains_key(&s.name) {
            return Err(Diag::at("type", s.pos.file,  s.pos.line,  s.pos.col, "E_TYPE_001",  format!("struct '{}' is defined more than once", s.name)));
        }
        table.insert(s.name.clone(), StructInfo::new(Vec::new()));
    }
    for e in enum_decls {
        if table.contains_key(&e.name) {
            return Err(Diag::at("type", e.pos.file,  e.pos.line,  e.pos.col, "E_TYPE_001",  format!("'{}' is already defined as a struct or enum", e.name)));
        }
        table.insert(e.name.clone(), StructInfo::new(Vec::new()));
    }
    // A trait name is a TYPE name and is reserved the same way — before the
    // field pass below, so `struct Scene: main: Shape` resolves (unreleased,
    // C4 residual). Its entry stays empty: a trait value is a box handle, not
    // a by-value field, and the cycle pass leaves it alone.
    for t in trait_decls {
        if table.contains_key(&t.name) {
            return Err(Diag::at("type", t.pos.file,  t.pos.line,  t.pos.col, "E_TYPE_001",  format!("'{}' is already defined as a struct or enum", t.name)));
        }
        table.insert(t.name.clone(), StructInfo::new(Vec::new()));
    }

    // pass 2: resolve field types
    for s in decls {
        let mut fields: Vec<(String, Type)> = Vec::new();
        for (i, f) in s.fields.iter().enumerate() {
            if s.fields[..i].iter().any(|q| q.name == f.name) {
                return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_001",  format!("duplicate field '{}' in struct '{}'", f.name, s.name)));
            }
            resolve_ty(&f.ty, &table).map_err(|m| Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_003",  m))?;
            if f.ty == Type::Void {
                return Err(Diag::at("type", f.pos.file,  f.pos.line,  f.pos.col, "E_TYPE_002",  format!("field '{}' cannot have type void", f.name)));
            }
            // A field outlives the call that stored into it. A reference in a
            // field could therefore name a frame that has already gone (or a
            // struct that was copied, leaving the pointer behind), which is
            // the dangling this language does not have — so it is not one.
            if contains_ref(&f.ty) {
                return Err(Diag::at(
                    "type",
                    f.pos.file,
                    f.pos.line,
                    f.pos.col,
                    "E_TYPE_006",
                    format!("field '{}' cannot hold a reference: {REF_NOT_STORED}", f.name),
                ));
            }
            fields.push((f.name.clone(), f.ty.clone()));
        }
        table.insert(s.name.clone(), StructInfo::new(fields));
    }

    // pass 3: reject recursive structs (they would have infinite size).
    // Proper DFS with gray/black marking: a struct appearing in multiple
    // sibling fields is fine; only a struct on the current path is a cycle.
    fn cycles(name: &str, table: &StructTable, gray: &mut HashSet<String>, black: &mut HashSet<String>) -> Option<String> {
        if black.contains(name) {
            return None;
        }
        if gray.contains(name) {
            return Some(name.to_string());
        }
        gray.insert(name.to_string());
        #[cfg(test)]
        STRUCT_CYCLE_EXPANSIONS.with(|count| count.set(count.get() + 1));
        if let Some(info) = table.get(name) {
            for (_, t) in &info.fields {
                if let Type::Struct(inner) = t {
                    if let Some(c) = cycles(inner, table, gray, black) {
                        return Some(c);
                    }
                }
            }
        }
        gray.remove(name);
        black.insert(name.to_string());
        None
    }

    // A black node has already proved its entire reachable subgraph acyclic,
    // not merely the path from one root. Retain that proof across roots: a
    // chain of N declarations must not re-walk its tail N times. Keep roots
    // in declaration order so the first failing root (and diagnostic) stays
    // exactly the same. Gray is path-local and is empty after a successful DFS.
    let mut gray: HashSet<String> = HashSet::new();
    let mut black: HashSet<String> = HashSet::new();
    for s in decls {
        if cycles(&s.name, &table, &mut gray, &mut black).is_some() {
            return Err(Diag::at("type", s.pos.file,  s.pos.line,  s.pos.col, "E_TYPE_013",  format!(
                    "recursive struct '{}' (a struct cannot contain itself, directly or indirectly)",
                    s.name
                )));
        }
    }

    Ok(table)
}

#[cfg(test)]
mod struct_cycle_tests {
    use super::*;

    /// the cycle tests predate `enum` declarations and only build structs
    fn collect_structs(decls: &[StructDecl]) -> Result<StructTable, Diag> {
        collect_structs_with_enums(decls, &[], &[])
    }

    fn declarations(edges: &[Vec<usize>], order: &[usize]) -> Vec<StructDecl> {
        let mut source = String::new();
        for &i in order {
            source.push_str(&format!("struct S{i}:\n    value: int\n"));
            for (field, &target) in edges[i].iter().enumerate() {
                source.push_str(&format!("    f{field}: S{target}\n"));
            }
        }
        crate::parser::parse(crate::lexer::lex(&source, 0).unwrap()).unwrap().structs
    }

    // Independent path-only reference: deliberately no completed-node cache.
    // This checks which SOURCE ROOT reports the cycle, not just acceptance.
    fn reaches_cycle(i: usize, edges: &[Vec<usize>], path: &mut Vec<usize>) -> bool {
        if path.contains(&i) {
            return true;
        }
        path.push(i);
        let hit = edges[i].iter().any(|&j| reaches_cycle(j, edges, path));
        path.pop();
        hit
    }

    #[test]
    fn struct_cycles_match_path_reference_for_every_three_node_graph() {
        for bits in 0..(1usize << 9) {
            let edges: Vec<Vec<usize>> = (0..3)
                .map(|i| (0..3).filter(|&j| bits & (1 << (i * 3 + j)) != 0).collect())
                .collect();
            for order in [&[0, 1, 2][..], &[2, 1, 0][..]] {
                let decls = declarations(&edges, order);
                let expected = order.iter().position(|&i| reaches_cycle(i, &edges, &mut Vec::new()));
                match (expected, collect_structs(&decls)) {
                    (None, Ok(table)) => assert_eq!(table.len(), 3),
                    (Some(index), Err(diag)) => {
                        let root = &decls[index];
                        assert_eq!(diag.stage, "type");
                        assert_eq!(diag.file, root.pos.file);
                        assert_eq!((diag.line, diag.col), (root.pos.line, root.pos.col));
                        assert_eq!(diag.message, format!(
                            "recursive struct '{}' (a struct cannot contain itself, directly or indirectly)", root.name));
                    }
                    _ => panic!("graph {bits}, order {order:?}: cycle result differs"),
                }
            }
        }
    }

    #[test]
    fn struct_cycles_preserve_diamond_and_wrapped_edge_rules() {
        let diamond = vec![vec![1, 2], vec![3], vec![3], vec![]];
        assert!(collect_structs(&declarations(&diamond, &[0, 1, 2, 3])).is_ok());
        for tail in [vec![3], vec![2]] {
            let mut edges = diamond.clone();
            edges[3] = tail;
            let diag = collect_structs(&declarations(&edges, &[0, 1, 2, 3])).unwrap_err();
            assert_eq!((diag.line, diag.col), (1, 1));
            assert!(diag.message.starts_with("recursive struct 'S0'"));
        }
        // This pass historically follows only DIRECT struct fields, not array
        // elements. Preserve that array-edge rule in this performance change.
        // Pin the checker pass itself; do not send infinite layouts to clang.
        let source = "struct A:\n    xs: [B; 1]\nstruct B:\n    a: A\n";
        let decls = crate::parser::parse(crate::lexer::lex(source, 0).unwrap()).unwrap().structs;
        assert!(collect_structs(&decls).is_ok());
    }

    #[test]
    fn struct_cycles_expand_shared_tail_once_across_all_roots() {
        let n = 256;
        let edges: Vec<Vec<usize>> = (0..n)
            .map(|i| if i + 1 < n { vec![i + 1, i + 1] } else { vec![] })
            .collect();
        for order in [(0..n).collect::<Vec<_>>(), (0..n).rev().collect()] {
            let decls = declarations(&edges, &order);
            STRUCT_CYCLE_EXPANSIONS.with(|count| count.set(0));
            assert!(collect_structs(&decls).is_ok());
            let expanded = STRUCT_CYCLE_EXPANSIONS.with(|count| count.get());
            assert_eq!(expanded, n, "all roots together must expand exactly V nodes");
            // Resetting black for each root (the old implementation) expands
            // n*(n+1)/2 nodes even though duplicate edges share a tail per root.
        }
    }

    #[test]
    fn struct_cycles_share_completed_tails_without_hiding_later_cycles() {
        let n = 256;
        let mut edges: Vec<Vec<usize>> = (0..n)
            .map(|i| if i + 1 < n { vec![i + 1, i + 1] } else { vec![] })
            .collect();
        let order: Vec<usize> = (0..n).collect();
        assert!(collect_structs(&declarations(&edges, &order)).is_ok());
        let reverse: Vec<usize> = order.iter().copied().rev().collect();
        assert!(collect_structs(&declarations(&edges, &reverse)).is_ok());
        // Complete the acyclic component first, then encounter a disjoint cycle.
        edges.push(vec![n + 1]);
        edges.push(vec![n]);
        let order: Vec<usize> = (0..n + 2).collect();
        let diag = collect_structs(&declarations(&edges, &order)).unwrap_err();
        assert!(diag.message.starts_with("recursive struct 'S256'"));
    }
}

/// validate a type annotation: struct names must exist, arrays recurse
fn resolve_ty(ty: &Type, structs: &StructTable) -> Result<(), String> {
    resolve_ty_at(ty, structs, true)
}

/// The element of a `set[T]` must be one of the comparable scalar types
/// (unreleased, language-gaps E7). Shared by annotations, literals and the
/// `set_*` builtins so every path gives the same sentence.
fn resolve_set_elem(t: &Type) -> Result<(), String> {
    match t {
        Type::Int | Type::Float | Type::Bool | Type::Str => Ok(()),
        other => Err(format!("a set element must be int, float, bool or string, found {other}")),
    }
}

/// `resolve_ty` with the one bit of context a `ref` needs (unreleased, A1):
/// `ref_ok` says whether a `ref` may stand at THIS node. It is true only for
/// the whole type of a parameter or of an annotated binding. Inside an
/// array, a tuple, a nullable or a dict a `ref` would be a STORED reference,
/// and a stored reference outlives the call it was taken in — so each of
/// those recurses with `false`.
fn resolve_ty_at(ty: &Type, structs: &StructTable, ref_ok: bool) -> Result<(), String> {
    match ty {
        Type::Ref(inner) => {
            if !ref_ok {
                return Err(REF_NOT_STORED.into());
            }
            if !is_refable(inner) {
                return Err(format!("ref {inner} is not a type: {}", unrefable_why(inner)));
            }
            resolve_ty_at(inner, structs, false)
        }
        Type::Int
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Void
        | Type::None
        | Type::Any
        | Type::TypeInfo
        | Type::ReflectValue => Ok(()),
        // an enum name shares the struct table (it is reserved there empty),
        // so a `Type::Struct(enum_name)` resolves the same way
        Type::Array { elem, .. } => resolve_ty_at(elem, structs, false),
        Type::Tuple(elems) => {
            for e in elems {
                if *e == Type::Void {
                    return Err("void cannot be a tuple element type".into());
                }
                resolve_ty_at(e, structs, false)?;
            }
            Ok(())
        }
        Type::Opt(inner) => {
            if **inner == Type::Void {
                Err("void cannot be nullable".into())
            } else {
                resolve_ty_at(inner, structs, false)
            }
        }
        Type::Dict(inner) => {
            if **inner == Type::Void {
                Err("void cannot be a dict value type".into())
            } else {
                resolve_ty_at(inner, structs, false)
            }
        }
        Type::Set(inner) => {
            if **inner == Type::Void {
                Err("void cannot be a set element type".into())
            } else if !matches!(**inner, Type::Int | Type::Float | Type::Bool | Type::Str) {
                Err(format!("set element type must be int, float, bool or string, found {inner}"))
            } else {
                resolve_ty_at(inner, structs, false)
            }
        }
        Type::Generator(inner) => {
            if **inner == Type::Void {
                return Err("void cannot be a generator element type".into());
            }
            if contains_ref(inner) {
                return Err(REF_NOT_STORED.into());
            }
            resolve_ty_at(inner, structs, false)
        }
        Type::Struct(name) => {
            if structs.contains_key(name) {
                Ok(())
            } else {
                Err(format!("unknown type '{name}'"))
            }
        }
        // function-pointer types are checked for a `ref` (which cannot be
        // carried through an indirect call) and then resolved element-wise.
        Type::FnPtr { ret, params } => {
            if contains_ref(ret) || params.iter().any(contains_ref) {
                return Err(REF_NOT_STORED.into());
            }
            for p in params {
                if *p == Type::Void {
                    return Err("void cannot be a function-pointer parameter type".into());
                }
                resolve_ty_at(p, structs, false)?;
            }
            resolve_ty_at(ret, structs, false)
        }
        // `closure(A, ...) -> R` (unreleased, C2): an environment-carrying
        // callable. No `ref` may be stored in its signature (a closure can
        // outlive the call that created it), and a parameter cannot be void.
        Type::Closure { ret, params } => {
            if contains_ref(ret) || params.iter().any(contains_ref) {
                return Err(REF_NOT_STORED.into());
            }
            for p in params {
                if *p == Type::Void {
                    return Err("void cannot be a closure parameter type".into());
                }
                resolve_ty_at(p, structs, false)?;
            }
            resolve_ty_at(ret, structs, false)
        }
    }
}

/// Constant boolean value of an expression, when it is syntactically known.
/// Used only for `and`/`or` short-circuit divergence analysis.
fn const_bool(expr: &Expr) -> Option<bool> {
    match expr {
        Expr::Bool(b, _) => Some(*b),
        Expr::Unary { op: UnOp::Not, expr, .. } => const_bool(expr).map(|b| !b),
        _ => None,
    }
}

/// True when evaluating this expression NECESSARILY reaches a recorded typed
/// hole (bottom), and therefore diverges (traps) before producing a value.
///
/// Bottom propagates through every strict subexpression: operands, arguments,
/// receivers, indices, fields, slices, casts, container literals and
/// comprehensions' source. It does NOT propagate into lambda bodies (not
/// evaluated at creation), through short-circuited `and`/`or` operands unless
/// the left side is statically known to evaluate the right, or out of a single
/// arm of a conditional expression (both arms must diverge, for an `if`
/// expression, the condition diverging alone is enough).
fn expr_diverges(expr: &Expr, holes: &HashMap<usize, Type>) -> bool {
    if holes.contains_key(&(expr as *const Expr as usize)) {
        return true;
    }
    match expr {
        Expr::Int(..) | Expr::Float(..) | Expr::Str(..) | Expr::Bool(..)
        | Expr::NoneLit(..) | Expr::Var { .. } | Expr::SizeOf { .. } | Expr::Lambda { .. } => false,
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            expr_diverges(cond, holes)
                || (expr_diverges(then_expr, holes) && expr_diverges(else_expr, holes))
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            if expr_diverges(lhs, holes) {
                return true;
            }
            match op {
                BinOp::And => const_bool(lhs) == Some(true) && expr_diverges(rhs, holes),
                BinOp::Or => const_bool(lhs) == Some(false) && expr_diverges(rhs, holes),
                _ => expr_diverges(rhs, holes),
            }
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::RefOf { expr, .. } => {
            expr_diverges(expr, holes)
        }
        Expr::Call { args, .. } => args.iter().any(|a| expr_diverges(&a.value, holes)),
        Expr::MethodCall { recv, args, .. } => {
            expr_diverges(recv, holes) || args.iter().any(|a| expr_diverges(&a.value, holes))
        }
        Expr::Index { arr, idx, .. } => expr_diverges(arr, holes) || expr_diverges(idx, holes),
        Expr::Slice { base, from, to, .. } => {
            expr_diverges(base, holes)
                || from.as_ref().is_some_and(|e| expr_diverges(e, holes))
                || to.as_ref().is_some_and(|e| expr_diverges(e, holes))
        }
        Expr::Field { obj, .. } => expr_diverges(obj, holes),
        Expr::ArrayLit { elems, .. } | Expr::SetLit { elems, .. } | Expr::TupleLit { elems, .. } => {
            elems.iter().any(|e| expr_diverges(e, holes))
        }
        Expr::ArrayRep { elem, .. } => expr_diverges(elem, holes),
        Expr::DictLit { entries, .. } => entries
            .iter()
            .any(|(k, v)| expr_diverges(k, holes) || expr_diverges(v, holes)),
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, v)| expr_diverges(v, holes)),
        // A comprehension always evaluates its source, but its body/key/filter
        // only run if the source has at least one element, so they are not
        // necessarily evaluated.
        Expr::Comp { iter, .. } => expr_diverges(iter, holes),
    }
}

fn stmt_expr_diverges(stmt: &Stmt, holes: &HashMap<usize, Type>) -> bool {
    match stmt {
        Stmt::ExprStmt { expr } | Stmt::Let { expr, .. } => expr_diverges(expr, holes),
        Stmt::Assign { target, expr, .. } => {
            expr_diverges(target, holes) || expr_diverges(expr, holes)
        }
        Stmt::MultiLet { expr, .. } => expr_diverges(expr, holes),
        Stmt::Raise { expr, .. } | Stmt::Yield { expr, .. } => expr_diverges(expr, holes),
        Stmt::With { expr, .. } => expr_diverges(expr, holes),
        _ => false,
    }
}

/// True if control flow cannot continue past this statement. A statement
/// diverges when every path through it either exits (`return`/uncaught
/// `raise`), necessarily evaluates to a bottom typed hole, or is a compound
/// statement all of whose arms diverge.
fn stmt_guarantees_return(stmt: &Stmt, try_depth: usize, holes: &HashMap<usize, Type>) -> bool {
    if stmt_expr_diverges(stmt, holes) {
        return true;
    }
    match stmt {
        Stmt::Return { .. } => true,
        // a raise leaves the block, but inside a `try` BODY it lands in that
        // try's own handler, so control continues (v0.40.0)
        Stmt::Raise { .. } => try_depth == 0,
        Stmt::If { cond, then_block, else_block, .. } => {
            expr_diverges(cond, holes)
                || (block_returns_all(then_block, holes)
                    && else_block.as_ref().map(|e| block_returns_all(e, holes)).unwrap_or(false))
        }
        // The try body may raise into the handler, so the handler decides
        // whether a RAISE leaves — but only once the body is known to end in a
        // `return` or a `raise`. A body that can simply complete falls through
        // to the statement AFTER the `try`, so "the handler decides" on its own
        // read `try: pass / except: return 0` as an exit. Three rules read this
        // verdict — all-paths-return, the nullable merge after an `if`, and the
        // definitely-bound set of a reference binding (unreleased, A1) — and
        // the last one made it a memory-safety hole: an `if` whose arm was such
        // a `try` and whose `else` bound `r = ref x` was followed by an
        // accepted write through an unbound reference.
        Stmt::Try { body, handler, .. } => block_ends_in_exit(body, holes) && block_returns_all(handler, holes),
        // a `with` body always runs, and its release runs before the `with`
        // completes; so the `with` leaves exactly when its body does
        Stmt::With { expr, body, .. } => {
            expr_diverges(expr, holes) || block_returns_all(body, holes)
        }
        // a `match` is exhaustive (the checker proved it), so every value
        // takes one arm — the statement leaves iff every arm leaves
        Stmt::Match { scrutinee, arms, .. } => {
            expr_diverges(scrutinee, holes)
                || arms.iter().all(|a| block_returns_all(&a.body, holes))
        }
        // A loop/while condition is evaluated at least once; its body may run
        // zero times, so only divergence in the condition/iterator makes the
        // statement itself necessarily diverge.
        Stmt::While { cond, .. } => expr_diverges(cond, holes),
        Stmt::For { iter, .. } => match iter {
            crate::ast::ForIter::Range(args) => args.iter().any(|e| expr_diverges(e, holes)),
            crate::ast::ForIter::Array(e) | crate::ast::ForIter::Dict(e) => expr_diverges(e, holes),
        },
        _ => false,
    }
}

/// Does every path through this block leave it? The one exit verdict behind
/// all-paths-return, "no unreachable statements", the nullable merge after an
/// `if` and the definitely-bound set of a reference binding — and the emitter
/// reads the same function (`codegen_c::block_returns_all`), because the
/// narrowed type it latches after an `if` must be the one the checker typed.
/// A `raise` always leaves the block being asked about: whether it is caught
/// by a `try` OUTSIDE that block is the caller's business (a handler is
/// checked on the bindings as they stood before the `try`), and a `try`
/// INSIDE it is decided by the `Stmt::Try` arm, which needs depth 0 here.
pub(crate) fn block_returns_all(block: &Block, holes: &HashMap<usize, Type>) -> bool {
    block.stmts.iter().any(|s| stmt_guarantees_return(s, 0, holes))
}

/// Every path through this block ends in an exit (a `return`, a `raise`, or a
/// necessarily-diverging bottom expression) — asked of the body of a `try`,
/// where a raise lands in that try's own handler (unreleased).
fn block_ends_in_exit(block: &Block, holes: &HashMap<usize, Type>) -> bool {
    block.stmts.iter().any(|s| stmt_guarantees_return(s, 0, holes))
}

pub(crate) fn stmt_pos(s: &Stmt) -> Pos {
    match s {
        Stmt::Let { pos, .. }
        | Stmt::Assign { pos, .. }
        | Stmt::MultiLet { pos, .. }
        | Stmt::If { pos, .. }
        | Stmt::While { pos, .. }
        | Stmt::For { pos, .. }
        | Stmt::Break { pos }
        | Stmt::Continue { pos }
        | Stmt::Raise { pos, .. }
        | Stmt::Try { pos, .. }
        | Stmt::With { pos, .. }
        | Stmt::Match { pos, .. }
        | Stmt::Yield { pos, .. }
        | Stmt::Return { pos, .. } => *pos,
        Stmt::Pass => Pos { line: 0, col: 0, file: u32::MAX },
        Stmt::ExprStmt { expr } => expr.pos(),
    }
}

fn field_type<'t>(t: &'t Type, name: &str, structs: &'t StructTable) -> Option<&'t Type> {
    if let Type::Struct(sname) = t {
        if let Some(info) = structs.get(sname) {
            return info.field_type(name);
        }
    }
    None
}

/// The "you cannot slice that" diagnostic. ONE sentence, shared by both the
/// expression and the assignment-target path: a message that changes depending
/// on which arm happened to fire reads as two different rules.
pub fn slice_msg(bt: &Type) -> String {
    format!(
        "cannot slice a value of type {bt}: only a string is sliceable \
         (an array is [T; N] and already copies on assignment, so `b = a` is its slice)"
    )
}

fn op_str(op: BinOp) -> &'static str {
    use BinOp::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Pow => "**",
        Div => "/",
        Mod => "%",
        Shl => "<<",
        Shr => ">>",
        BitAnd => "&",
        BitOr => "|",
        BitXor => "^",
        Eq => "==",
        Ne => "!=",
        Is => "is",
        IsNot => "is not",
        In => "in",
        NotIn => "not in",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
        And => "&&",
        Or => "||",
    }
}

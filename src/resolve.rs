//! Module resolution: imports become bindings, and bindings become names.
//!
//! Aoxn merges every file a program imports into ONE namespace. Until v0.43.0
//! that was the whole story, and a duplicate top-level name was a hard error
//! (`src/typecheck.rs`) — which is why every stdlib module hand-prefixes all
//! fifty-odd of its functions. This module is the layer that makes the prefix
//! optional: `import ui` then `ui.button(...)` reaches another module's
//! `button` without either module renaming anything.
//!
//! # How it works, and why codegen never sees it
//!
//! Resolution happens on the AST, before typecheck, and rewrites every
//! reference to a module-level name into the *flat* name the whole program
//! shares. Typecheck and `codegen_c.rs` therefore keep seeing exactly what
//! they saw before — one flat namespace — and a program that compiles today
//! emits byte-identical C.
//!
//! That "byte-identical" is a design requirement, not a coincidence:
//!
//! * A name exported by exactly one module keeps its spelling.
//! * Only a name exported by **two or more** modules gets a prefix
//!   (`ui.button` -> `ui_button`). Such a program did not compile before, so
//!   nothing that used to build changes shape.
//! * An `extern def` name is NEVER prefixed: it is the C symbol the program
//!   links against, and codegen emits it verbatim. A prefixed extern declared
//!   a symbol nothing defined (a link error before this rule); two modules
//!   exporting one extern name now collide in typecheck instead.
//! * The self-hosted stage-2 compiler merges modules flat and has no
//!   namespace layer. The fixed point is only meaningful if both stages agree
//!   on every program stage-2 can still compile — which, by the rule above, is
//!   every program that compiled before this file existed. See
//!   `selfhost/load.ax` and `docs/spec.md`.
//!
//! # Ordering
//!
//! The flatten walks the module graph in post-order — an imported file's
//! declarations land before the importer's — exactly as the pre-v0.43.0
//! loader's recursion did, so declaration order, and therefore the generated
//! C, is unchanged for every existing program.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::Diag;

/// One file of the program, with its imports already pointed at the modules
/// they resolved to (path resolution stays in `lib.rs`, which owns the
/// canonical-path include-once and the cycle stack).
pub struct Module {
    /// the import spelling this module was first reached through, with `/`
    /// normalized to `.` — `stdlib.net.json`. Only used to build a mangling
    /// prefix and to resolve `a.b.c` chains; never the file's identity, which
    /// is its canonical path.
    pub key: String,
    pub structs: Vec<StructDecl>,
    /// `enum` declarations (unreleased, language-gaps B1): tagged unions,
    /// flattened and mangled beside the structs.
    pub enums: Vec<EnumDecl>,
    /// `trait` declarations (unreleased, C4 residual): flattened and mangled
    /// beside the structs (a trait shares the type-name space).
    pub traits: Vec<TraitDecl>,
    /// `impl` blocks (unreleased, C4 residual): flattened after rewriting
    /// their trait/type names. The methods live in `funcs`.
    pub impls: Vec<ImplDecl>,
    pub funcs: Vec<FnDecl>,
    pub imports: Vec<Import>,
    /// true when this module is a `.rs` Rust bridge: its externs are backed by
    /// a real definition in the compiled staticlib, not just a C declaration.
    /// The flatten uses this to tell a definition apart from a declaration
    /// when several modules name one extern symbol (see the dedup below).
    pub is_rs: bool,
}

#[derive(Clone)]
pub struct Import {
    pub target: usize,
    pub kind: ImportKind,
    pub pos: Pos,
}

/// The flattened program, plus the map that undoes the renaming.
///
/// `typecheck` and `codegen` want the flat names; the IDE's outline wants the
/// names the SOURCE spells. Returning the map is cheaper than teaching the
/// symbol table about modules.
pub struct Flattened {
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub traits: Vec<TraitDecl>,
    pub impls: Vec<ImplDecl>,
    pub funcs: Vec<FnDecl>,
    /// flat global name -> the name its module declares it under
    pub source_names: HashMap<String, String>,
}

impl Flattened {
    /// Restore the source spelling of a name.
    pub fn source_name(&self, flat: &str) -> String {
        self.source_names.get(flat).cloned().unwrap_or_else(|| flat.to_string())
    }

    /// Restore the source spelling everywhere it appears in a type.
    fn source_type(&self, t: &Type) -> Type {
        match t {
            Type::Struct(n) => Type::Struct(self.source_name(n)),
            Type::Opt(i) => Type::Opt(Box::new(self.source_type(i))),
            Type::Dict(i) => Type::Dict(Box::new(self.source_type(i))),
            Type::Set(i) => Type::Set(Box::new(self.source_type(i))),
            Type::Generator(i) => Type::Generator(Box::new(self.source_type(i))),
            Type::Ref(i) => Type::Ref(Box::new(self.source_type(i))),
            Type::Tuple(elems) => Type::Tuple(elems.iter().map(|e| self.source_type(e)).collect()),
            Type::Array { elem, len } => Type::Array { elem: Box::new(self.source_type(elem)), len: *len },
            Type::FnPtr { ret, params } => Type::FnPtr {
                ret: Box::new(self.source_type(ret)),
                params: params.iter().map(|p| self.source_type(p)).collect(),
            },
            Type::Closure { ret, params } => Type::Closure {
                ret: Box::new(self.source_type(ret)),
                params: params.iter().map(|p| self.source_type(p)).collect(),
            },
            other => other.clone(),
        }
    }

    /// A copy whose declarations are named the way their modules spell them.
    /// Bodies are dropped: the outline reads signatures, and keeping them
    /// would mean rewriting expressions too for no gain.
    pub fn with_source_names(&self) -> (Vec<StructDecl>, Vec<EnumDecl>, Vec<FnDecl>) {
        let structs: Vec<StructDecl> = self
            .structs
            .iter()
            .map(|s| StructDecl {
                name: self.source_name(&s.name),
                fields: s
                    .fields
                    .iter()
                    .map(|f| Param { name: f.name.clone(), ty: self.source_type(&f.ty), pos: f.pos, default: None })
                    .collect(),
                pos: s.pos,
            })
            .collect();
        let enums: Vec<EnumDecl> = self
            .enums
            .iter()
            .map(|e| EnumDecl {
                name: self.source_name(&e.name),
                variants: e
                    .variants
                    .iter()
                    .map(|v| EnumVariant {
                        name: v.name.clone(),
                        fields: v
                            .fields
                            .iter()
                            .map(|f| Param { name: f.name.clone(), ty: self.source_type(&f.ty), pos: f.pos, default: None })
                            .collect(),
                        pos: v.pos,
                    })
                    .collect(),
                pos: e.pos,
            })
            .collect();
        let funcs: Vec<FnDecl> = self
            .funcs
            .iter()
            .map(|f| FnDecl {
                name: self.source_name(&f.name),
                type_params: f.type_params.clone(),
                len_params: f.len_params.clone(),
                constraints: f.constraints.clone(),
                params: f
                    .params
                    .iter()
                    .map(|p| Param { name: p.name.clone(), ty: self.source_type(&p.ty), pos: p.pos, default: None })
                    .collect(),
                ret: self.source_type(&f.ret),
                body: Block { stmts: Vec::new() },
                is_extern: f.is_extern,
                pos: f.pos,
            })
            .collect();
        (structs, enums, funcs)
    }
}

/// A module-level name of one module: the flat global it compiles to, and
/// whether it is a struct (a qualified *construction* `m.Point(...)` lowers
/// to a struct literal, not a call).
#[derive(Clone)]
pub struct Member {
    pub flat: String,
    pub is_struct: bool,
}

/// What one module may spell.
struct Bindings {
    /// visible unqualified name -> flat global
    names: HashMap<String, String>,
    /// namespace prefix -> the dotted module key it stands for
    aliases: HashMap<String, String>,
    /// every dotted key that names a module -> its index
    modules: HashMap<String, usize>,
}

impl Bindings {
    /// Resolve `a.b.c` to `(module index, member name)`.
    ///
    /// An alias stands for a whole module, so `import a.b.c` — which binds
    /// the name `a`, as in Python — accepts `a.f()` and `a.b.c.f()` alike.
    /// Without an alias, every segment but the last must spell a module that
    /// was itself imported.
    fn dotted(&self, name: &str) -> Option<(usize, String)> {
        let segs: Vec<&str> = name.split('.').collect();
        if segs.len() < 2 {
            return None;
        }
        let member = segs[segs.len() - 1].to_string();
        if let Some(key) = self.aliases.get(segs[0]) {
            let mut cand = key.clone();
            for s in &segs[1..segs.len() - 1] {
                cand.push('.');
                cand.push_str(s);
            }
            return self.modules.get(&cand).map(|m| (*m, member));
        }
        let key = segs[..segs.len() - 1].join(".");
        self.modules.get(&key).map(|m| (*m, member))
    }
}

/// `stdlib.net.json` -> `stdlib_net_json`. A leading `./` is dropped first, so
/// a relative import does not yield a prefix that starts with `_`.
fn prefix_of(key: &str) -> String {
    let k = key.strip_prefix("./").unwrap_or(key);
    let mut out = String::with_capacity(k.len());
    for c in k.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out
}

/// Every top-level name a module exports, functions before structs (the order
/// `m.f()` and `m.Foo` are looked up in; neither depends on it).
fn exports(m: &Module) -> Vec<(String, bool)> {
    let mut v = Vec::with_capacity(m.funcs.len() + m.structs.len());
    for f in &m.funcs {
        v.push((f.name.clone(), false));
    }
    for s in &m.structs {
        v.push((s.name.clone(), true));
    }
    for e in &m.enums {
        // an enum is a TYPE name: the `is_struct` flag drives the qualified
        // construction rewrite (`m.Point(x=1)` -> a StructLit), but an enum
        // construction is `m.Shape.Circle(1)` (a THREE-part dotted path), so
        // the loader only needs its name bindable — the `false` flag keeps
        // the two-value Member honest. Enum construction is resolved by the
        // typechecker: `Shape.Circle` parses as a dotted call name, and the
        // 2-part `m.Shape` path is rewritten like any member reference.
        v.push((e.name.clone(), false));
    }
    for t in &m.traits {
        // a trait is a TYPE name (it shares the type-name space with structs
        // and enums); it is never constructed, so `is_struct` is false.
        v.push((t.name.clone(), false));
    }
    v
}

/// Two `extern def` declarations name the same C symbol with the same
/// signature: same return type, parameter types and generic header. Extern
/// parameter names and source positions are irrelevant at the C ABI boundary.
fn extern_signatures_equal(a: &FnDecl, b: &FnDecl) -> bool {
    a.is_extern
        && b.is_extern
        && a.type_params == b.type_params
        && a.len_params == b.len_params
        && a.constraints == b.constraints
        && a.ret == b.ret
        && a.params.len() == b.params.len()
        && a.params.iter().zip(&b.params).all(|(x, y)| x.ty == y.ty)
}

/// Is `(module, name)` an extern declaration with the same signature as the
/// extern declaration `(module, name)` in `other`?
fn same_extern_signature(mods: &[Module], a: (usize, &str), b: (usize, &str)) -> bool {
    let fa = mods
        .get(a.0)
        .and_then(|m| m.funcs.iter().find(|f| f.is_extern && f.name == a.1));
    let fb = mods
        .get(b.0)
        .and_then(|m| m.funcs.iter().find(|f| f.is_extern && f.name == b.1));
    match (fa, fb) {
        (Some(x), Some(y)) => extern_signatures_equal(x, y),
        _ => false,
    }
}

/// Resolve every module and flatten the program.
///
/// `order` is the post-order module traversal (dependencies first) that the
/// loader recorded while it recursed; the import graph is a DAG (cycles are
/// rejected during loading), so walking it in that order means a module's
/// imports are always resolved before the module itself.
///
/// `entries` are the modules the compiler was pointed at. Their own top-level
/// names are program-visible by definition — the entry file is not something
/// anybody imports — which is what keeps every pre-v0.43.0 program's `main`
/// spelled exactly as it was.
pub fn resolve(mut mods: Vec<Module>, order: &[usize], entries: &[usize]) -> Result<Flattened, Vec<Diag>> {
    let mut errs: Vec<Diag> = Vec::new();
    let n = mods.len();

    // --- 1. what each module declares ------------------------------------
    let mut providers: HashMap<String, Vec<usize>> = HashMap::new();
    let mut structness: HashSet<(usize, String)> = HashSet::new();
    let mut externness: HashSet<(usize, String)> = HashSet::new();
    for (i, m) in mods.iter().enumerate() {
        for (name, is_struct) in exports(m) {
            if is_struct {
                structness.insert((i, name.clone()));
            }
            let e = providers.entry(name.clone()).or_default();
            if !e.contains(&i) {
                e.push(i);
            }
        }
        for f in &m.funcs {
            if f.is_extern {
                externness.insert((i, f.name.clone()));
            }
        }
    }

    // --- 2. bindings, in dependency order --------------------------------
    // `names` maps a visible spelling to (the module that declares it, the
    // name it has THERE). Keeping the pair rather than a finished flat name is
    // what lets the flat names be decided globally, in pass 3.
    let mut names: Vec<HashMap<String, (usize, String)>> = vec![HashMap::new(); n];
    let mut exports_of: Vec<HashMap<String, (usize, String)>> = vec![HashMap::new(); n];
    let mut aliases: Vec<HashMap<String, String>> = vec![HashMap::new(); n];
    // every dotted key that names a module, and every proper prefix of it
    let mut module_index: HashMap<String, usize> = HashMap::new();
    for (j, m) in mods.iter().enumerate() {
        let segs: Vec<&str> = m.key.split('.').collect();
        for k in 1..=segs.len() {
            module_index.entry(segs[..k].join(".")).or_insert(j);
        }
    }
    // a module can only qualify through a module it imported, so start from
    // the subset it did and add to it below
    let mut reachable: Vec<HashMap<String, usize>> = vec![HashMap::new(); n];

    for &i in order {
        for (name, _) in exports(&mods[i]) {
            names[i].insert(name.clone(), (i, name.clone()));
            exports_of[i].insert(name.clone(), (i, name));
        }
        let imports: Vec<(usize, ImportKind, Pos)> =
            mods[i].imports.iter().map(|im| (im.target, im.kind.clone(), im.pos)).collect();
        for (target, kind, ipos) in imports {
            let imp = Import { target, kind: kind.clone(), pos: ipos };
            let target_key = mods[imp.target].key.clone();
            match &imp.kind {
                ImportKind::Star => {
                    // A star import binds the target's EXPORT set — its own
                    // declarations plus everything it star-imported itself.
                    // That re-export is what keeps a diamond working: `d`'s
                    // names reach the program through both `a` and `b`. The
                    // ORIGIN travels with the name, so a stdlib function that
                    // arrives through two paths is recognised as one function
                    // rather than as two modules disagreeing.
                    for (name, src) in exports_of[imp.target].clone() {
                        add_binding(&mut names[i], name.clone(), src.clone(), imp.pos, &mut errs, &mods);
                        exports_of[i].insert(name, src);
                    }
                }
                ImportKind::Names(items) => {
                    for it in items {
                        if providers.get(&it.name).map(|v| v.contains(&imp.target)).unwrap_or(false) {
                            add_binding(
                                &mut names[i],
                                it.local().to_string(),
                                (imp.target, it.name.clone()),
                                imp.pos,
                                &mut errs,
                                &mods,
                            );
                        } else {
                            errs.push(Diag::at(
                                "resolve",
                                imp.pos.file,
                                imp.pos.line,
                                imp.pos.col,
                                "E_RESOLVE_001",
                                format!("module '{target_key}' has no top-level name '{}'", it.name),
                            ));
                        }
                    }
                }
                ImportKind::Module { alias } => {
                    // Python binds the FIRST segment of a dotted path; that is
                    // also what makes `a.b.c.f()` work after `import a.b.c`.
                    let first = target_key.split('.').next().unwrap_or(&target_key).to_string();
                    let bound = alias.clone().unwrap_or(first);
                    match aliases[i].get(&bound) {
                        Some(prev) if prev != &target_key => errs.push(Diag::at(
                            "resolve",
                            imp.pos.file,
                            imp.pos.line,
                            imp.pos.col,
                            "E_RESOLVE_001",
                            format!("module name '{bound}' is bound twice (to '{prev}' and to '{target_key}')"),
                        )),
                        Some(_) => {}
                        None => {
                            aliases[i].insert(bound, target_key.clone());
                        }
                    }
                }
            }
        }
        let imported: Vec<usize> = mods[i].imports.iter().map(|im| im.target).collect();
        for j in 0..n {
            if j == i || !imported.contains(&j) {
                continue;
            }
            let segs: Vec<&str> = mods[j].key.split('.').collect();
            for k in 1..=segs.len() {
                reachable[i].entry(segs[..k].join(".")).or_insert(j);
            }
        }
        // a module's own key is resolvable inside it (a self-import is
        // include-once, but the dotted chain still has to land somewhere)
        let segs: Vec<&str> = mods[i].key.split('.').collect();
        for k in 1..=segs.len() {
            reachable[i].entry(segs[..k].join(".")).or_insert(i);
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }

    // --- 3. flat names ----------------------------------------------------
    // A name keeps its bare spelling exactly when the program can spell it
    // unqualified somewhere AND only one module declares it. Everything else
    // is prefixed. Every pre-v0.43.0 program merges whole modules, so every
    // one of its names is spellable unqualified — which is why this rule
    // leaves the generated C of every existing program untouched, and why the
    // self-hosted fixed point still holds.
    //
    // The ENTRY module is the exception: it keeps every one of its own names
    // bare even when an import declares the same one. The compiler was
    // pointed AT it, and its `main` is the C entry point codegen looks for —
    // mangling both owners made `import lib` (where lib happens to declare
    // `main`) fail with "program has no 'main' function". Star imports never
    // reach this rule (a second import binding a name the entry already
    // declares is a resolve error), so the exception only changes programs
    // that used namespace-qualified access.
    let mut visible: HashSet<String> = HashSet::new();
    for &i in order {
        for imp in &mods[i].imports {
            match &imp.kind {
                // a star import makes the target's whole export set spellable
                ImportKind::Star => visible.extend(exports_of[imp.target].keys().cloned()),
                // a named import makes ONLY what it lists spellable — that is
                // the whole point of listing it
                ImportKind::Names(items) => visible.extend(items.iter().map(|it| it.local().to_string())),
                // binding a module as a namespace never makes a bare name
                // spellable; `m.f` reaches it, `f` does not
                ImportKind::Module { .. } => {}
            }
        }
    }
    for &e in entries {
        visible.extend(exports_of[e].keys().cloned());
    }

    let mut prefixes: Vec<String> = mods.iter().map(|m| prefix_of(&m.key)).collect();
    // Two modules can sanitize to the same prefix (`a/b.ax` and `a.b.ax`),
    // and a prefix can collide with a real top-level name. Both are settled
    // before any name is handed out, so the outcome cannot depend on the
    // order the fixups happen to run in.
    let taken: HashSet<String> = providers.keys().cloned().collect();
    let mut used_prefix: HashSet<String> = HashSet::new();
    for p in prefixes.iter_mut() {
        let base = p.clone();
        let mut cand = base.clone();
        let mut n = 1;
        while taken.contains(&cand) || !used_prefix.insert(cand.clone()) {
            n += 1;
            cand = format!("{base}_{n}");
        }
        *p = cand;
    }

    let mut members: Vec<HashMap<String, Member>> = vec![HashMap::new(); n];
    for (name, owners) in &providers {
        // several entries may declare one name; the first keeps the bare
        // spelling and the rest mangle, so flat names stay unique
        let first_entry = owners.iter().copied().find(|mi| entries.contains(mi));
        for &mi in owners {
            // An extern's name IS the C symbol it links against (codegen
            // emits it verbatim), so it is never mangled — a prefixed extern
            // declares a symbol nothing defines. Two modules exporting the
            // same extern name then collide in typecheck ("defined more than
            // once"), which is the honest answer: one C symbol, one binding.
            let bare = visible.contains(name)
                && (owners.len() == 1 || first_entry == Some(mi));
            let flat = if bare || externness.contains(&(mi, name.clone())) {
                name.clone()
            } else {
                format!("{}_{name}", prefixes[mi])
            };
            members[mi].insert(name.clone(), Member { flat, is_struct: structness.contains(&(mi, name.clone())) });
        }
    }
    // the flat name a (module, name) pair compiles to
    let flat_of = |mi: usize, name: &str| -> Option<String> { members[mi].get(name).map(|m| m.flat.clone()) };

    let binds: Vec<Bindings> = (0..n)
        .map(|i| Bindings {
            names: names[i]
                .iter()
                .filter_map(|(local, (src, orig))| flat_of(*src, orig).map(|f| (local.clone(), f)))
                .collect(),
            aliases: aliases[i].clone(),
            modules: reachable[i].clone(),

        })
        .collect();

    // --- 4. rewrite references --------------------------------------------
    // The member tables are immutable during rewriting. Borrow the shared
    // tables rather than deep-cloning every module's names for every module.
    for (i, m) in mods.iter_mut().enumerate() {
        for f in &mut m.funcs {
            rewrite_fn(f, &binds[i], &members);
        }
        for s in &mut m.structs {
            rewrite_struct(s, &binds[i], &members);
        }
        for e in &mut m.enums {
            rewrite_enum(e, &binds[i], &members);
        }
        for t in &mut m.traits {
            rewrite_trait(t, &binds[i], &members);
        }
        for imp in &mut m.impls {
            rewrite_impl(imp, &binds[i], &members);
        }
    }

    // --- 4. flatten ------------------------------------------------------
    // Each module is emitted exactly once, in the order the loader reached it
    // depth-first: an import's declarations land before the importer's.
    //
    // Extern dedup: an extern name IS a C symbol, so it is never mangled and
    // every module that names it emits the SAME declaration. A symbol may be
    // DECLARED by any number of modules (a `.ax` `extern def` is a promise that
    // some C library defines it) but DEFINED by at most one `.rs` bridge. So a
    // group of identical extern declarations collapses to one whenever at most
    // one of them is `.rs`-backed — that is what lets `net/http.ax` declare the
    // libcurl bridge externs while `net/http_macos.ax` links the `.rs` that
    // defines them. Two `.rs` definitions of one symbol (or mismatched
    // signatures) are a genuine collision: keep them all so typecheck reports
    // "defined more than once", exactly as before. The keeper is chosen by
    // `order`, never by hash iteration, so the emitted C stays reproducible.
    let mut skip_extern: HashSet<(usize, String)> = HashSet::new();
    {
        let mut groups: HashMap<&str, Vec<(usize, &FnDecl)>> = HashMap::new();
        for (i, m) in mods.iter().enumerate() {
            for f in &m.funcs {
                if f.is_extern {
                    groups.entry(f.name.as_str()).or_default().push((i, f));
                }
            }
        }
        for (name, decls) in &groups {
            if decls.len() < 2 {
                continue;
            }
            let rs_defs = decls.iter().filter(|(i, _)| mods[*i].is_rs).count();
            let sig = decls[0].1;
            let identical = decls.iter().all(|(_, f)| {
                f.ret == sig.ret
                    && f.params.len() == sig.params.len()
                    && f.params.iter().zip(&sig.params).all(|(a, b)| a.ty == b.ty)
            });
            if rs_defs <= 1 && identical {
                if let Some(&keeper) = order.iter().find(|&&i| decls.iter().any(|(mi, _)| *mi == i)) {
                    for (mi, _) in decls {
                        if *mi != keeper {
                            skip_extern.insert((*mi, name.to_string()));
                        }
                    }
                }
            }
        }
    }
    let mut slots: Vec<Option<Module>> = mods.into_iter().map(Some).collect();
    let mut structs = Vec::new();
    let mut enums = Vec::new();
    let mut traits = Vec::new();
    let mut impls = Vec::new();
    let mut funcs = Vec::new();
    for &i in order {
        if let Some(m) = slots[i].take() {
            structs.extend(m.structs);
            enums.extend(m.enums);
            traits.extend(m.traits);
            impls.extend(m.impls);
            for f in m.funcs {
                if f.is_extern && skip_extern.contains(&(i, f.name.clone())) {
                    continue;
                }
                funcs.push(f);
            }
        }
    }
    // Every flat name mapped back to what its module calls it. Identity
    // entries are included, so a caller can map unconditionally.
    let mut source_names: HashMap<String, String> = HashMap::new();
    for table in &members {
        for (orig, mem) in table {
            source_names.insert(mem.flat.clone(), orig.clone());
        }
    }
    Ok(Flattened { structs, enums, traits, impls, funcs, source_names })
}

fn add_binding(
    map: &mut HashMap<String, (usize, String)>,
    local: String,
    src: (usize, String),
    pos: Pos,
    errs: &mut Vec<Diag>,
    mods: &[Module],
) {
    match map.get(&local) {
        Some(prev) if *prev != src => {
            // An `extern def` is only a declaration of a C symbol: two
            // modules declaring the same symbol with an identical signature
            // are one binding (the flatten pass already deduplicates the
            // declarations). Only differing signatures are a real conflict.
            let same_extern = same_extern_signature(
                mods,
                (prev.0, prev.1.as_str()),
                (src.0, src.1.as_str()),
            );
            if !same_extern {
                errs.push(Diag::at(
                    "resolve",
                    pos.file,
                    pos.line,
                    pos.col,
                    "E_RESOLVE_001",
                    format!(
                        "name '{local}' comes from two modules; import the modules (`import ...`) and qualify the use, \
                         or rename one side with `as`"
                    ),
                ));
            }
        }
        Some(_) => {}
        None => {
            map.insert(local, src);
        }
    }
}

// ---- the AST walk -------------------------------------------------------

struct Ctx<'a> {
    b: &'a Bindings,
    /// per-module export tables, shared by every module's context: a
    /// qualified reference resolves its member in the TARGET module.
    members: &'a [HashMap<String, Member>],
    locals: HashSet<String>,
}

/// Names bound inside a function: parameters plus every `let` / `for` /
/// `except` binding in the body.
///
/// Collecting them up front rather than as the walk goes matches Python and
/// this language's own "first use declares the variable" rule: a name that is
/// local anywhere in a function is local throughout it, so a parameter that
/// shadows an import can never leak a reference through.
fn collect_locals(blk: &Block, out: &mut HashSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, expr, .. } => {
                out.insert(name.clone());
                collect_comp_vars(expr, out);
            }
            Stmt::MultiLet { names, expr, .. } => {
                for n in names {
                    out.insert(n.clone());
                }
                collect_comp_vars(expr, out);
            }
            Stmt::Assign { target, expr, .. } => {
                collect_comp_vars(target, out);
                collect_comp_vars(expr, out);
            }
            Stmt::ExprStmt { expr } => collect_comp_vars(expr, out),
            Stmt::If { cond, then_block, else_block, .. } => {
                collect_comp_vars(cond, out);
                collect_locals(then_block, out);
                if let Some(b) = else_block {
                    collect_locals(b, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_comp_vars(cond, out);
                collect_locals(body, out);
            }
            Stmt::For { var, iter, body, .. } => {
                out.insert(var.clone());
                match iter {
                    ForIter::Range(args) => {
                        for a in args {
                            collect_comp_vars(a, out);
                        }
                    }
                    ForIter::Array(e) | ForIter::Dict(e) => collect_comp_vars(e, out),
                }
                collect_locals(body, out);
            }
            Stmt::Try { body, err_name, handler, .. } => {
                collect_locals(body, out);
                if let Some(n) = err_name {
                    out.insert(n.clone());
                }
                collect_locals(handler, out);
            }
            // `with <expr> as <name>:` (unreleased, C6): the name is a fresh
            // local, the resource expression is ordinary source
            Stmt::With { expr, name, body, .. } => {
                out.insert(name.clone());
                collect_comp_vars(expr, out);
                collect_locals(body, out);
            }
            // `match <expr>:` with `case Variant(a, b):` arms (unreleased, B1):
            // the bindings are fresh locals, each arm's body is ordinary
            // source, the scrutinee is an expression
            Stmt::Match { scrutinee, arms, .. } => {
                collect_comp_vars(scrutinee, out);
                for arm in arms {
                    for b in &arm.bindings {
                        out.insert(b.clone());
                    }
                    collect_locals(&arm.body, out);
                }
            }
            Stmt::Return { expr: Some(e), .. } => collect_comp_vars(e, out),
            Stmt::Raise { expr, .. } => collect_comp_vars(expr, out),
            Stmt::Yield { expr, .. } => collect_comp_vars(expr, out),
            _ => {}
        }
    }
}

/// Comprehension loop variables (unreleased) are function-scoped for this
/// walk: the binding layer only needs to know that a name is LOCAL, so that a
/// `[x for x in a]` body does not rewrite `x` to a module member.
fn collect_comp_vars(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Comp { key, expr, iter, cond, var, .. } => {
            out.insert(var.clone());
            collect_comp_vars(iter, out);
            if let Some(k) = key {
                collect_comp_vars(k, out);
            }
            collect_comp_vars(expr, out);
            if let Some(c) = cond {
                collect_comp_vars(c, out);
            }
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Field { obj: expr, .. } | Expr::RefOf { expr, .. } => collect_comp_vars(expr, out),
        // A lambda's parameters are local to the lambda, not to the enclosing
        // function, so they are NOT added to `out`; comprehension variables
        // inside its body still need to be known to the rewrite walk.
        Expr::Lambda { body, .. } => collect_comp_vars(body, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_comp_vars(lhs, out);
            collect_comp_vars(rhs, out);
        }
        Expr::Index { arr, idx, .. } => {
            collect_comp_vars(arr, out);
            collect_comp_vars(idx, out);
        }
        Expr::Slice { base, from, to, .. } => {
            collect_comp_vars(base, out);
            if let Some(f) = from {
                collect_comp_vars(f, out);
            }
            if let Some(t) = to {
                collect_comp_vars(t, out);
            }
        }
        Expr::IfExp { then_expr, cond, else_expr, .. } => {
            collect_comp_vars(cond, out);
            collect_comp_vars(then_expr, out);
            collect_comp_vars(else_expr, out);
        }
        Expr::ArrayLit { elems, .. } | Expr::TupleLit { elems, .. } => {
            for x in elems {
                collect_comp_vars(x, out);
            }
        }
        Expr::ArrayRep { elem, .. } => collect_comp_vars(elem, out),
        Expr::DictLit { entries, .. } => {
            for (k, v) in entries {
                collect_comp_vars(k, out);
                collect_comp_vars(v, out);
            }
        }
        Expr::SetLit { elems, .. } => {
            for e in elems {
                collect_comp_vars(e, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                collect_comp_vars(v, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_comp_vars(&a.value, out);
            }
        }
        // `p.norm(...)`: the receiver is an ordinary expression (a local name
        // in it must stay local, not be rewritten to a module member); the
        // method name is a member of the receiver's TYPE, not a binding.
        Expr::MethodCall { recv, args, .. } => {
            collect_comp_vars(recv, out);
            for a in args {
                collect_comp_vars(&a.value, out);
            }
        }
        _ => {}
    }
}

fn rewrite_fn(f: &mut FnDecl, b: &Bindings, members: &[HashMap<String, Member>]) {
    let mut locals = HashSet::new();
    for p in &f.params {
        locals.insert(p.name.clone());
    }
    collect_locals(&f.body, &mut locals);
    let ctx = Ctx { b, members, locals };
    // the DECLARATION takes the flat name too — that is the whole point: two
    // modules may both define `helper`, and only the mangled pair survives
    f.name = if let Some((ty, meth)) = f.name.rsplit_once('.') {
        // a METHOD declaration `def Point.norm(...)` (unreleased, C4): the
        // struct half resolves like a type name (so `def m.Point.norm` and
        // the flat `m_Point` line up), the method half stays as written.
        format!("{}.{}", ctx.name_in(ty), meth)
    } else {
        ctx.plain(&f.name)
    };
    for p in &mut f.params {
        p.ty = ctx.ty(&p.ty);
        // a default value is ordinary source: `def f(n: int = util.limit())`
        // names a function exactly like any other expression would
        if let Some(d) = &mut p.default {
            ctx.expr(d);
        }
    }
    f.ret = ctx.ty(&f.ret);
    ctx.block(&mut f.body);
}

fn rewrite_struct(s: &mut StructDecl, b: &Bindings, members: &[HashMap<String, Member>]) {
    let ctx = Ctx { b, members, locals: HashSet::new() };
    s.name = ctx.plain(&s.name);
    for f in &mut s.fields {
        f.ty = ctx.ty(&f.ty);
    }
}

fn rewrite_enum(e: &mut EnumDecl, b: &Bindings, members: &[HashMap<String, Member>]) {
    let ctx = Ctx { b, members, locals: HashSet::new() };
    e.name = ctx.plain(&e.name);
    for v in &mut e.variants {
        for f in &mut v.fields {
            f.ty = ctx.ty(&f.ty);
        }
    }
}

/// `trait m.Shape:` — the trait's name and every signature's parameter/return
/// types resolve through the module bindings like any other type name.
fn rewrite_trait(t: &mut TraitDecl, b: &Bindings, members: &[HashMap<String, Member>]) {
    let ctx = Ctx { b, members, locals: HashSet::new() };
    t.name = ctx.plain(&t.name);
    for m in &mut t.methods {
        for p in &mut m.params {
            p.ty = ctx.ty(&p.ty);
        }
        m.ret = ctx.ty(&m.ret);
    }
}

/// `impl m.Shape for m.Circle:` — both names resolve like type names; the
/// methods themselves live in `funcs` (their dotted names were rewritten by
/// `rewrite_fn`). The method names here are bare, so they need no rewrite.
fn rewrite_impl(imp: &mut ImplDecl, b: &Bindings, members: &[HashMap<String, Member>]) {
    let ctx = Ctx { b, members, locals: HashSet::new() };
    imp.trait_name = ctx.name_in(&imp.trait_name);
    imp.type_name = ctx.name_in(&imp.type_name);
}

impl<'a> Ctx<'a> {
    /// Flatten a `Var`/`Field` chain into `a.b.c` — the spelling a module
    /// path uses. `None` for anything else (an index, a call result, a
    /// literal): only a pure name chain can be a module qualifier.
    fn dotted_of(e: &Expr) -> Option<String> {
        match e {
            Expr::Var { name, .. } => Some(name.clone()),
            Expr::Field { obj, name, .. } => Some(format!("{}.{}", Self::dotted_of(obj)?, name)),
            _ => None,
        }
    }

    /// An unqualified name: a binding if there is one, otherwise left alone so
    /// typecheck reports it exactly as it always has.
    fn plain(&self, name: &str) -> String {
        self.b.names.get(name).cloned().unwrap_or_else(|| name.to_string())
    }

    /// `m.f` in value position. `None` when the leading name is not a module,
    /// which is how a struct field chain and a module path stay apart without
    /// the parser needing to know what a module is.
    fn qualified(&self, name: &str) -> Option<&Member> {
        let (mi, member) = self.b.dotted(name)?;
        self.members.get(mi)?.get(&member)
    }

    /// The flat global an unqualified value position names, or `None` when the
    /// name is local or unknown.
    fn value(&self, name: &str) -> Option<String> {
        if name.contains('.') || self.locals.contains(name) {
            return None;
        }
        self.b.names.get(name).cloned()
    }

    fn ty(&self, t: &Type) -> Type {
        match t {
            Type::Struct(name) => Type::Struct(self.name_in(name)),
            Type::Opt(i) => Type::Opt(Box::new(self.ty(i))),
            Type::Dict(i) => Type::Dict(Box::new(self.ty(i))),
            Type::Set(i) => Type::Set(Box::new(self.ty(i))),
            Type::Generator(i) => Type::Generator(Box::new(self.ty(i))),
            Type::Ref(i) => Type::Ref(Box::new(self.ty(i))),
            Type::Tuple(elems) => Type::Tuple(elems.iter().map(|e| self.ty(e)).collect()),
            Type::Array { elem, len } => Type::Array { elem: Box::new(self.ty(elem)), len: *len },
            Type::FnPtr { ret, params } => Type::FnPtr {
                ret: Box::new(self.ty(ret)),
                params: params.iter().map(|p| self.ty(p)).collect(),
            },
            Type::Closure { ret, params } => Type::Closure {
                ret: Box::new(self.ty(ret)),
                params: params.iter().map(|p| self.ty(p)).collect(),
            },
            other => other.clone(),
        }
    }

    /// A name in a type or construction position, where a local can never
    /// appear.
    fn name_in(&self, name: &str) -> String {
        if name.contains('.') {
            if let Some(mem) = self.qualified(name) {
                return mem.flat.clone();
            }
        }
        self.plain(name)
    }

    fn block(&self, blk: &mut Block) {
        for s in &mut blk.stmts {
            self.stmt(s);
        }
    }

    fn stmt(&self, s: &mut Stmt) {
        match s {
            Stmt::Let { ty, expr, .. } => {
                if let Some(t) = ty {
                    *t = self.ty(t);
                }
                self.expr(expr);
            }
            Stmt::Assign { target, expr, .. } => {
                self.expr(target);
                self.expr(expr);
            }
            Stmt::If { cond, then_block, else_block, .. } => {
                self.expr(cond);
                self.block(then_block);
                if let Some(b) = else_block {
                    self.block(b);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { iter, body, .. } => {
                match iter {
                    ForIter::Range(args) => {
                        for a in args {
                            self.expr(a);
                        }
                    }
                    ForIter::Array(e) | ForIter::Dict(e) => self.expr(e),
                }
                self.block(body);
            }
            Stmt::Return { expr, .. } => {
                if let Some(e) = expr {
                    self.expr(e);
                }
            }
            Stmt::Raise { expr, .. } => self.expr(expr),
            Stmt::Yield { expr, .. } => self.expr(expr),
            Stmt::Try { body, handler, .. } => {
                self.block(body);
                self.block(handler);
            }
            Stmt::With { expr, body, .. } => {
                self.expr(expr);
                self.block(body);
            }
            Stmt::Match { scrutinee, arms, .. } => {
                self.expr(scrutinee);
                for arm in arms.iter_mut() {
                    self.block(&mut arm.body);
                }
            }
            Stmt::ExprStmt { expr } => self.expr(expr),
            Stmt::MultiLet { expr, .. } => self.expr(expr),
            Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Pass => {}
        }
    }

    fn expr(&self, e: &mut Expr) {
        match e {
            Expr::Var { name, .. } => {
                if let Some(f) = self.value(name) {
                    *name = f;
                }
            }
            Expr::Call { name, args, pos, lit_id } => {
                if let Some(flat) = self.value(name) {
                    *name = flat;
                } else if let Some(mem) = self.qualified(name) {
                    if mem.is_struct {
                        // `m.Point(x=1, y=2)` is a construction that only looks
                        // like a call. Every field is named in this language,
                        // so the mapping back is total.
                        let fields = args.iter().filter_map(|a| a.name.clone().map(|n| (n, a.value.clone()))).collect();
                        *e = Expr::StructLit { name: mem.flat.clone(), fields, lit_id: *lit_id, pos: *pos };
                        return;
                    }
                    *name = mem.flat.clone();
                }
                for a in args.iter_mut() {
                    self.expr(&mut a.value);
                }
            }
            Expr::Unary { expr, .. } => self.expr(expr),
            // `p.norm(args)` (unreleased, C4). A module-qualified call
            // `m.f(...)` or `a.b.c.f(...)` ALSO parses as a method call (the
            // parser cannot tell a module from a struct); when the receiver
            // flattens to a dotted module path, rewrite it back to an ordinary
            // Call / StructLit, exactly as the pre-C4 parser produced.
            Expr::MethodCall { recv, name, args, pos, lit_id } => {
                let recv_dotted = Self::dotted_of(recv);
                if let Some(base) = &recv_dotted {
                    let root = base.split('.').next().unwrap_or(base.as_str());
                    if !self.locals.contains(root) {
                        if let Some(mem) = self.qualified(&format!("{base}.{name}")) {
                            let flat = mem.flat.clone();
                            let is_struct = mem.is_struct;
                            let (pos2, lit2) = (*pos, *lit_id);
                            if is_struct {
                                let fields: Vec<(String, Expr)> = args
                                    .iter()
                                    .filter_map(|a| a.name.clone().map(|n| (n, a.value.clone())))
                                    .collect();
                                let mut e2 = Expr::StructLit { name: flat, fields, lit_id: lit2, pos: pos2 };
                                if let Expr::StructLit { fields, .. } = &mut e2 {
                                    for (_, v) in fields.iter_mut() {
                                        self.expr(v);
                                    }
                                }
                                *e = e2;
                            } else {
                                let mut e2 = Expr::Call {
                                    name: flat,
                                    args: std::mem::take(args),
                                    pos: pos2,
                                    lit_id: lit2,
                                };
                                if let Expr::Call { args, .. } = &mut e2 {
                                    for a in args.iter_mut() {
                                        self.expr(&mut a.value);
                                    }
                                }
                                *e = e2;
                            }
                            return;
                        }
                    }
                }
                self.expr(recv);
                for a in args.iter_mut() {
                    self.expr(&mut a.value);
                }
            }
            // `ref a.b[i]` (unreleased, A1): the path to the object is an
            // ordinary expression — `a` may name a module, the index may
            // call a module function — so it resolves like any other read
            Expr::RefOf { expr, .. } => self.expr(expr),
            Expr::Lambda { params, ret, body, .. } => {
                // The lambda's own parameters shadow outer names for the
                // duration of its body, so rewrite it under a child context
                // that adds them to the locals set. An outer local or module
                // member of the same name stays untouched outside.
                for p in params.iter_mut() {
                    if let Some(t) = &mut p.ty {
                        *t = self.ty(t);
                    }
                }
                if let Some(r) = ret {
                    *r = self.ty(r);
                }
                let mut child_locals = self.locals.clone();
                for p in params.iter() {
                    child_locals.insert(p.name.clone());
                }
                let child = Ctx { b: self.b, members: self.members, locals: child_locals };
                child.expr(body);
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Index { arr, idx, .. } => {
                self.expr(arr);
                self.expr(idx);
            }
            Expr::Slice { base, from, to, .. } => {
                self.expr(base);
                if let Some(f) = from {
                    self.expr(f);
                }
                if let Some(t) = to {
                    self.expr(t);
                }
            }
            Expr::IfExp { then_expr, cond, else_expr, .. } => {
                self.expr(cond);
                self.expr(then_expr);
                self.expr(else_expr);
            }
            Expr::Field { obj, name, pos } => {
                // `m.f` read as a value is a module member; a struct field
                // chain is rooted at a local, so it never reaches this arm.
                let member = match obj.as_ref() {
                    Expr::Var { name: base, .. } if !self.locals.contains(base.as_str()) => {
                        self.qualified(&format!("{base}.{name}")).map(|m| m.flat.clone())
                    }
                    _ => None,
                };
                match member {
                    Some(flat) => *e = Expr::Var { name: flat, pos: *pos },
                    None => self.expr(obj),
                }
            }
            Expr::ArrayLit { elems, .. } => {
                for el in elems.iter_mut() {
                    self.expr(el);
                }
            }
            Expr::ArrayRep { elem, .. } => self.expr(elem),
            Expr::TupleLit { elems, .. } => {
                for el in elems.iter_mut() {
                    self.expr(el);
                }
            }
            Expr::Comp { key, expr, iter, cond, .. } => {
                // the source is evaluated in the ENCLOSING scope; `var` is a
                // binding, not a reference, and it is in `locals` (see
                // collect_comp_vars), so the body's reads of it stay bare
                self.expr(iter);
                if let Some(k) = key {
                    self.expr(k);
                }
                self.expr(expr);
                if let Some(c) = cond {
                    self.expr(c);
                }
            }
            Expr::DictLit { entries, .. } => {
                for (k, v) in entries.iter_mut() {
                    self.expr(k);
                    self.expr(v);
                }
            }
            Expr::SetLit { elems, .. } => {
                for e in elems.iter_mut() {
                    self.expr(e);
                }
            }
            Expr::StructLit { name, fields, .. } => {
                *name = self.name_in(name);
                for (_, v) in fields.iter_mut() {
                    self.expr(v);
                }
            }
            Expr::Cast { expr, to, .. } => {
                *to = self.ty(to);
                self.expr(expr);
            }
            Expr::SizeOf { ty, .. } => {
                *ty = self.ty(ty);
            }
            Expr::Int(..) | Expr::Float(..) | Expr::Str(..) | Expr::Bool(..) | Expr::NoneLit(..) => {}
        }
    }
}

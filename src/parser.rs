//! Axon parser: tokens -> AST (recursive descent, Python-style layout).

use crate::ast::*;
use crate::lexer::{FStrPart, Tok, Token};
use crate::Diag;

pub fn parse(tokens: Vec<Token>) -> Result<Program, Diag> {
    Parser { toks: tokens, idx: 0, next_lit_id: 0, cur_type_params: Vec::new(), cur_len_params: Vec::new(), no_as_cast: false }.parse_program()
}

struct Parser {
    toks: Vec<Token>,
    idx: usize,
    next_lit_id: usize,
    /// type/length parameters of the fn currently being parsed
    cur_type_params: Vec<String>,
    /// length parameter names actually used in the current fn, in order of
    /// first appearance; index 0 gets `GENERIC_LEN`, index i gets
    /// `generic_len(i)` — so two different length parameters are distinct
    /// sentinels (unreleased, language-gaps B5: more than one is allowed)
    cur_len_params: Vec<String>,
    /// `with <expr> as <name>:` (unreleased, C6): while parsing the resource
    /// expression, `as` ends the expression rather than starting a cast.
    no_as_cast: bool,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.idx].tok
    }

    fn peek2(&self) -> &Tok {
        let n = (self.idx + 1).min(self.toks.len() - 1);
        &self.toks[n].tok
    }

    fn pos(&self) -> Pos {
        self.toks[self.idx].pos
    }

    fn bump(&mut self) -> Tok {
        // take the token by move instead of cloning it (payloads are Strings
        // or f-string token vecs); the vacated slot is only ever re-read as
        // the last slot, which already holds Eof
        let t = std::mem::replace(&mut self.toks[self.idx].tok, Tok::Eof);
        if self.idx < self.toks.len() - 1 {
            self.idx += 1;
        }
        t
    }

    fn eat(&mut self, expected: &Tok) -> Result<(), Diag> {
        if self.peek() == expected {
            self.bump();
            Ok(())
        } else {
            Err(self.unexpected(expected))
        }
    }

    fn unexpected(&self, expected: &Tok) -> Diag {
        self.perr(
            self.pos().line,
            self.pos().col,
            format!("expected {expected:?}, found {:?}", self.peek()),
        )
    }

    /// parse-stage diagnostic at the current token's file (B1 helper)
    fn perr(&self, line: usize, col: usize, message: impl Into<String>) -> Diag {
        Diag::at("parse", self.toks[self.idx].pos.file, line, col, "E_PARSE_001", message)
    }

    fn lit_id(&mut self) -> usize {
        let id = self.next_lit_id;
        self.next_lit_id += 1;
        id
    }

    // ---- top level ----

    fn parse_program(&mut self) -> Result<Program, Diag> {
        let mut imports = Vec::new();
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut traits = Vec::new();
        let mut impls = Vec::new();
        let mut funcs = Vec::new();
        while *self.peek() == Tok::Newline {
            self.bump();
        }
        while *self.peek() != Tok::Eof {
            match self.peek() {
                // `from p import ...` is identifier-led, so the top-level loop
                // recognizes the keyword itself rather than a token kind.
                Tok::Import => {
                    imports.push(self.import_decl()?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                Tok::Ident(n) if n == "from" => {
                    imports.push(self.import_decl()?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                Tok::Def => {
                    funcs.push(self.fn_decl(false)?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                Tok::Extern => {
                    funcs.push(self.fn_decl(true)?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                Tok::Struct => {
                    structs.push(self.struct_decl()?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                Tok::Enum => {
                    enums.push(self.enum_decl()?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                // `trait Name:` (unreleased, C4 residual): interface method
                // signatures, no bodies.
                Tok::Trait => {
                    traits.push(self.trait_decl()?);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                // `impl Trait for Type:` (unreleased, C4 residual): the block's
                // methods lower to ordinary `def Type.method(...)` declarations
                // in `funcs`; the block itself records the contract.
                Tok::Impl => {
                    let (imp, mut fs) = self.impl_decl()?;
                    impls.push(imp);
                    funcs.append(&mut fs);
                    while *self.peek() == Tok::Newline {
                        self.bump();
                    }
                }
                // the `from` spelling keeps the original wording so the pinned
                // substring stays put
                _ => return Err(self.perr(self.pos().line, self.pos().col, "expected 'import', 'def' or 'struct' at top level (a module import may also start with `from`)")),
            }
        }
        Ok(Program { imports, structs, enums, traits, impls, funcs, assets: crate::assets::AssetSet::default(), rust_sources: Vec::new() })
    }

    /// A module path: either a quoted specifier (`"stdlib/net/json"`,
    /// `"./util.ax"`) or a Python-style dotted name (`stdlib.net.json`).
    /// Dots become the `/` subpath separator, so the bare spelling reaches
    /// exactly the same resolution as the quoted one.
    fn module_path(&mut self) -> Result<(String, bool), Diag> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                Ok((s, true))
            }
            Tok::Ident(_) => {
                let mut out = String::new();
                loop {
                    match self.bump() {
                        Tok::Ident(n) => out.push_str(&n),
                        Tok::Dot => out.push('/'),
                        other => {
                            return Err(self.perr(
                                self.pos().line,
                                self.pos().col,
                                format!("expected a module path, found {other:?}"),
                            ))
                        }
                    }
                    if matches!(self.peek(), Tok::Dot) {
                        self.bump();
                        continue;
                    }
                    break;
                }
                Ok((out, false))
            }
            other => Err(self.perr(
                self.pos().line,
                self.pos().col,
                format!("expected a module path, found {other:?}"),
            )),
        }
    }

    /// `a`, `a as b`, `a, b as c` — the member list of `from p import ...`
    /// and of `import { ... } from "p"`.
    fn import_name_list(&mut self, pos: Pos) -> Result<Vec<ImportedName>, Diag> {
        let mut out = Vec::new();
        loop {
            let name = match self.bump() {
                Tok::Ident(n) => n,
                other => {
                    return Err(self.perr(
                        pos.line,
                        pos.col,
                        format!("expected an identifier in the import list, found {other:?}"),
                    ))
                }
            };
            let alias = if matches!(self.peek(), Tok::Ident(n) if n == "as") {
                self.bump();
                match self.bump() {
                    Tok::Ident(n) => Some(n),
                    other => {
                        return Err(self.perr(
                            pos.line,
                            pos.col,
                            format!("expected a name after `as`, found {other:?}"),
                        ))
                    }
                }
            } else {
                None
            };
            out.push(ImportedName { name, alias });
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.bump();
            if matches!(self.peek(), Tok::RBrace) {
                break; // trailing comma
            }
        }
        Ok(out)
    }

    /// Every module form, Python's and Aoxn's, lower to the three shapes in
    /// `ImportKind`. See `ast.rs` for the spelling table.
    fn import_decl(&mut self) -> Result<ImportDecl, Diag> {
        let pos = self.pos();
        let kind = if matches!(self.peek(), Tok::Import) {
            self.import_decl_after_kw(pos)?
        } else {
            self.import_decl_from(pos)?
        };
        // A leftover token on the line means the declaration did not consume
        // what it should; `tok()` would report it, but naming the import is
        // more useful than naming whatever followed.
        if !matches!(self.peek(), Tok::Newline | Tok::Eof) {
            let t = self.peek().clone();
            return Err(self.perr(
                self.pos().line,
                self.pos().col,
                format!("unexpected {t:?} after the import declaration"),
            ));
        }
        Ok(ImportDecl { path: kind.0, path_quoted: kind.1, kind: kind.2, pos })
    }

    /// `import ...` — the Aoxn-native spellings plus the bare path revived in
    /// v0.43.0.
    fn import_decl_after_kw(&mut self, pos: Pos) -> Result<(String, bool, ImportKind), Diag> {
        self.eat(&Tok::Import)?;
        if matches!(self.peek(), Tok::Star) {
            // import * from "p"
            self.bump();
            self.expect_from(pos)?;
            let (path, quoted) = self.module_path()?;
            return Ok((path, quoted, ImportKind::Star));
        }
        if matches!(self.peek(), Tok::LBrace) {
            // import { a, b as c } from "p"
            self.bump();
            let names = self.import_name_list(pos)?;
            match self.bump() {
                Tok::RBrace => {}
                other => {
                    return Err(self.perr(
                        pos.line,
                        pos.col,
                        format!("expected `}}` after the import list, found {other:?}"),
                    ))
                }
            }
            self.expect_from(pos)?;
            let (path, quoted) = self.module_path()?;
            return Ok((path, quoted, ImportKind::Names(names)));
        }
        if matches!(self.peek(), Tok::Str(_)) {
            // import "p" — revived in v0.43.0, equivalent to `import * from "p"`
            let (path, quoted) = self.module_path()?;
            if matches!(self.peek(), Tok::Ident(n) if n == "as") {
                return Err(self.perr(
                    pos.line,
                    pos.col,
                    "`import \"p\" as q` names nothing; write `import q` to bind the module itself",
                ));
            }
            return Ok((path, quoted, ImportKind::Star));
        }
        // `import d from "p"` (named) vs `import d` / `import d as m` (module).
        // The `from` after an optional alias is what tells them apart.
        let first = match self.bump() {
            Tok::Ident(n) => n,
            other => {
                return Err(self.perr(
                    pos.line,
                    pos.col,
                    format!("expected `*`, `{{`, a name, or a module path after `import`, found {other:?}"),
                ))
            }
        };
        let mut path = first;
        while matches!(self.peek(), Tok::Dot) {
            self.bump();
            match self.bump() {
                Tok::Ident(n) => {
                    path.push('/');
                    path.push_str(&n);
                }
                other => {
                    return Err(self.perr(
                        pos.line,
                        pos.col,
                        format!("expected a name after `.`, found {other:?}"),
                    ))
                }
            }
        }
        let alias = if matches!(self.peek(), Tok::Ident(n) if n == "as") {
            self.bump();
            match self.bump() {
                Tok::Ident(n) => Some(n),
                other => {
                    return Err(self.perr(
                        pos.line,
                        pos.col,
                        format!("expected a name after `as`, found {other:?}"),
                    ))
                }
            }
        } else {
            None
        };
        if matches!(self.peek(), Tok::Ident(n) if n == "from") {
            self.bump();
            let (full, quoted) = self.module_path()?;
            let names = match alias {
                Some(alias) => vec![ImportedName { name: path, alias: Some(alias) }],
                None => vec![ImportedName { name: path, alias: None }],
            };
            return Ok((full, quoted, ImportKind::Names(names)));
        }
        Ok((path, false, ImportKind::Module { alias }))
    }

    /// `from p import ...` — the Python spelling.
    fn import_decl_from(&mut self, pos: Pos) -> Result<(String, bool, ImportKind), Diag> {
        self.eat(&Tok::Ident("from".into()))?;
        let (path, quoted) = self.module_path()?;
        match self.bump() {
            // `import` is a keyword token; the identifier spelling is accepted
            // too because the two spellings meet here (`from p import q`).
            Tok::Import => {}
            Tok::Ident(ref n) if n == "import" => {}
            other => {
                return Err(self.perr(
                    pos.line,
                    pos.col,
                    format!("expected `import` after the module path, found {other:?}"),
                ))
            }
        }
        let kind = if matches!(self.peek(), Tok::Star) {
            self.bump();
            ImportKind::Star
        } else {
            ImportKind::Names(self.import_name_list(pos)?)
        };
        Ok((path, quoted, kind))
    }

    fn expect_from(&mut self, pos: Pos) -> Result<(), Diag> {
        match self.bump() {
            Tok::Ident(n) if n == "from" => Ok(()),
            other => Err(self.perr(pos.line, pos.col, format!("expected `from` after the import clause, found {other:?}"))),
        }
    }

    fn struct_decl(&mut self) -> Result<StructDecl, Diag> {
        let pos = self.pos();
        self.eat(&Tok::Struct)?;
        let name = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident("name".into()))),
        };
        self.eat(&Tok::Colon)?;
        // fields are an indented block only
        self.eat(&Tok::Newline)?;
        self.eat(&Tok::Indent)?;
        let mut fields = Vec::new();
        while *self.peek() != Tok::Dedent {
            if *self.peek() == Tok::Eof {
                return Err(self.perr(self.pos().line, self.pos().col, "unexpected end of file inside struct body"));
            }
            let fpos = self.pos();
            let fname = match self.bump() {
                Tok::Ident(n) => n,
                _ => return Err(self.unexpected(&Tok::Ident("field".into()))),
            };
            self.eat(&Tok::Colon)?;
            let ty = self.ty()?;
            fields.push(Param { name: fname, ty, pos: fpos, default: None });
            if *self.peek() == Tok::Newline {
                self.bump();
            }
        }
        self.bump(); // Dedent
        Ok(StructDecl { name, fields, pos })
    }

    /// `enum Shape:` — a tagged union (unreleased, language-gaps B1). Each
    /// indented line declares one variant:
    ///
    /// ```Aoxn
    /// enum Shape:
    ///     Circle(r: float)
    ///     Rect(w: float, h: float)
    ///     Empty
    /// ```
    ///
    /// Variant fields are positional at construction (`Shape.Circle(1.5)`) and
    /// at a `match` arm's destructuring; the field NAMES are documentation and
    /// appear in diagnostics. A variant with no fields is spelled bare.
    fn enum_decl(&mut self) -> Result<EnumDecl, Diag> {
        let pos = self.pos();
        self.eat(&Tok::Enum)?;
        let name = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident("name".into()))),
        };
        self.eat(&Tok::Colon)?;
        self.eat(&Tok::Newline)?;
        self.eat(&Tok::Indent)?;
        let mut variants: Vec<EnumVariant> = Vec::new();
        while *self.peek() != Tok::Dedent {
            if *self.peek() == Tok::Eof {
                return Err(self.perr(self.pos().line, self.pos().col, "unexpected end of file inside enum body"));
            }
            let vpos = self.pos();
            let vname = match self.bump() {
                Tok::Ident(n) => n,
                _ => return Err(self.unexpected(&Tok::Ident("variant name".into()))),
            };
            let mut fields = Vec::new();
            if *self.peek() == Tok::LParen {
                self.bump();
                if *self.peek() != Tok::RParen {
                    loop {
                        let fpos = self.pos();
                        let fname = match self.bump() {
                            Tok::Ident(n) => n,
                            _ => return Err(self.unexpected(&Tok::Ident("field name".into()))),
                        };
                        self.eat(&Tok::Colon)?;
                        let ty = self.ty()?;
                        if ty == Type::Void {
                            return Err(self.perr(fpos.line, fpos.col, "a variant field cannot have type void"));
                        }
                        fields.push(Param { name: fname, ty, pos: fpos, default: None });
                        match self.peek() {
                            Tok::Comma => {
                                self.bump();
                                if *self.peek() == Tok::RParen {
                                    break;
                                }
                            }
                            Tok::RParen => break,
                            _ => return Err(self.unexpected(&Tok::RParen)),
                        }
                    }
                }
                self.eat(&Tok::RParen)?;
            }
            variants.push(EnumVariant { name: vname, fields, pos: vpos });
            if *self.peek() == Tok::Newline {
                self.bump();
            }
        }
        self.bump(); // Dedent
        if variants.is_empty() {
            return Err(self.perr(pos.line, pos.col, "an enum needs at least one variant"));
        }
        Ok(EnumDecl { name, variants, pos })
    }

    /// `trait Shape:` — an interface declaration (unreleased, C4 residual).
    /// Every indented line is a method signature with NO body:
    ///
    /// ```Aoxn
    /// trait Shape:
    ///     def area(self: Shape) -> float
    ///     def name(self: Shape) -> string
    /// ```
    ///
    /// A trait needs at least one method: an empty trait would have no
    /// vtable to dispatch through. The first parameter is the receiver (the
    /// checker requires it to be the trait itself).
    fn trait_decl(&mut self) -> Result<TraitDecl, Diag> {
        let pos = self.pos();
        self.eat(&Tok::Trait)?;
        let name = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident("trait name".into()))),
        };
        self.eat(&Tok::Colon)?;
        self.eat(&Tok::Newline)?;
        self.eat(&Tok::Indent)?;
        let mut methods: Vec<FnDecl> = Vec::new();
        while *self.peek() != Tok::Dedent {
            if *self.peek() == Tok::Eof {
                return Err(self.perr(self.pos().line, self.pos().col, "unexpected end of file inside trait body"));
            }
            if *self.peek() == Tok::Pass {
                return Err(self.perr(
                    self.pos().line,
                    self.pos().col,
                    "a trait needs at least one method signature (a `pass` body declares no contract to implement)",
                ));
            }
            if *self.peek() != Tok::Def {
                return Err(self.perr(
                    self.pos().line,
                    self.pos().col,
                    "expected a method signature `def <name>(self: <Trait>, ...) -> <type>` inside a trait body (a trait method has no body)",
                ));
            }
            methods.push(self.trait_method()?);
            if *self.peek() == Tok::Newline {
                self.bump();
            }
        }
        self.bump(); // Dedent
        if methods.is_empty() {
            return Err(self.perr(pos.line, pos.col, "a trait needs at least one method"));
        }
        Ok(TraitDecl { name, methods, pos })
    }

    /// One `def area(self: Shape) -> float` line inside a trait body: a
    /// signature only (the body is the contract the impl blocks supply). No
    /// generics, no `where`, no default values — the checker refuses a default
    /// with a named error, so it can say why.
    fn trait_method(&mut self) -> Result<FnDecl, Diag> {
        let pos = self.pos();
        self.eat(&Tok::Def)?;
        let name = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident("method name".into()))),
        };
        if *self.peek() == Tok::Dot {
            return Err(self.perr(
                self.pos().line,
                self.pos().col,
                "a trait method names only itself: write `def area(self: Shape) -> float`, not `def Shape.area`",
            ));
        }
        if *self.peek() == Tok::LBracket {
            return Err(self.perr(
                self.pos().line,
                self.pos().col,
                "a trait method cannot be generic: declare a free generic function constrained with `where T: <Trait>` instead",
            ));
        }
        self.cur_type_params = Vec::new();
        self.cur_len_params = Vec::new();
        let params = self.param_list()?;
        let ret = if *self.peek() == Tok::Arrow {
            self.bump();
            self.ty()?
        } else {
            Type::Void
        };
        if matches!(self.peek(), Tok::Ident(n) if n == "where") {
            return Err(self.perr(
                self.pos().line,
                self.pos().col,
                "a trait method cannot have a `where` clause: it takes no type parameters",
            ));
        }
        Ok(FnDecl {
            name,
            type_params: Vec::new(),
            len_params: Vec::new(),
            constraints: Vec::new(),
            params,
            ret,
            body: Block { stmts: Vec::new() },
            is_extern: false,
            pos,
        })
    }

    /// `impl Shape for Circle:` — the block's `def`s become ordinary methods
    /// `Circle.name` (pushed into `Program.funcs` so the whole existing
    /// method pipeline — signature table, body check, codegen — applies
    /// unchanged). The returned `ImplDecl` records the trait/type/method
    /// contract the checker validates and codegen reads for the vtable.
    fn impl_decl(&mut self) -> Result<(ImplDecl, Vec<FnDecl>), Diag> {
        let pos = self.pos();
        self.eat(&Tok::Impl)?;
        let trait_name = self.dotted_name("trait name")?;
        // `for` is a keyword token, so the header is `impl <Trait> for <Type>:`
        self.eat(&Tok::For)?;
        let type_name = self.dotted_name("type name")?;
        self.eat(&Tok::Colon)?;
        self.eat(&Tok::Newline)?;
        self.eat(&Tok::Indent)?;
        let mut methods: Vec<(String, Pos)> = Vec::new();
        let mut funcs: Vec<FnDecl> = Vec::new();
        while *self.peek() != Tok::Dedent {
            if *self.peek() == Tok::Eof {
                return Err(self.perr(self.pos().line, self.pos().col, "unexpected end of file inside impl body"));
            }
            if *self.peek() != Tok::Def {
                return Err(self.perr(
                    self.pos().line,
                    self.pos().col,
                    "expected a method `def <name>(self: <Type>, ...) -> <type>` inside an impl block",
                ));
            }
            let mpos = self.pos();
            let mut f = self.fn_decl(false)?;
            if f.name.contains('.') {
                return Err(self.perr(
                    mpos.line,
                    mpos.col,
                    format!(
                        "a method inside `impl {trait_name} for {type_name}:` is written with its bare name (e.g. `def area(self: {type_name}) -> float`), not `{}`",
                        f.name
                    ),
                ));
            }
            let bare = f.name.clone();
            f.name = format!("{type_name}.{bare}");
            methods.push((bare, mpos));
            funcs.push(f);
        }
        self.bump(); // Dedent
        Ok((ImplDecl { trait_name, type_name, methods, pos }, funcs))
    }

    /// A possibly dotted name (`Shape`, `m.Shape`): resolved by `resolve`
    /// exactly like a type name.
    fn dotted_name(&mut self, what: &str) -> Result<String, Diag> {
        let mut name = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident(what.into()))),
        };
        while *self.peek() == Tok::Dot {
            self.bump();
            match self.bump() {
                Tok::Ident(part) => {
                    name.push('.');
                    name.push_str(&part);
                }
                _ => return Err(self.unexpected(&Tok::Ident(what.into()))),
            }
        }
        Ok(name)
    }

    /// `(param: T, other: U = default)` — the parameter list shared by `def`
    /// declarations and trait method signatures. Parses both parentheses.
    fn param_list(&mut self) -> Result<Vec<Param>, Diag> {
        self.eat(&Tok::LParen)?;
        let mut params = Vec::new();
        if *self.peek() != Tok::RParen {
            loop {
                let ppos = self.pos();
                let pname = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => return Err(self.unexpected(&Tok::Ident("param".into()))),
                };
                self.eat(&Tok::Colon)?;
                let ty = self.ty()?;
                // `def f(x: int = 3)` (v0.51.0). The default is an ordinary
                // expression, parsed in the enclosing (module) scope — a
                // parameter's own name is not in scope inside it, which is
                // Python's rule and keeps "a default can only mention
                // parameters declared before it" true by construction.
                let default = if *self.peek() == Tok::Assign {
                    self.bump();
                    Some(Box::new(self.expr()?))
                } else {
                    None
                };
                params.push(Param { name: pname, ty, pos: ppos, default });
                match self.peek() {
                    Tok::Comma => {
                        self.bump();
                        if *self.peek() == Tok::RParen {
                            break; // trailing comma
                        }
                    }
                    Tok::RParen => break,
                    _ => return Err(self.unexpected(&Tok::RParen)),
                }
            }
        }
        self.eat(&Tok::RParen)?;
        Ok(params)
    }

    fn fn_decl(&mut self, is_extern: bool) -> Result<FnDecl, Diag> {
        let pos = self.pos();
        if is_extern {
            self.eat(&Tok::Extern)?;
        }
        self.eat(&Tok::Def)?;
        let mut name = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident("name".into()))),
        };
        // `def Point.norm(self: Point) -> int:` — a METHOD declaration
        // (unreleased, language-gaps C4, the struct-method half). The dotted
        // name is the only new spelling: the method is an ordinary top-level
        // function named `Point.norm` whose first parameter must be the
        // receiver, and `p.norm()` resolves `p`'s type to that name. The
        // parser leaves the dotted spelling in `name`; `resolve` maps each
        // segment through the module bindings exactly like a `m.Point` type
        // (`def m.Point.norm` — a method added to another module's struct).
        while *self.peek() == Tok::Dot {
            self.bump();
            match self.bump() {
                Tok::Ident(m) => {
                    name.push('.');
                    name.push_str(&m);
                }
                _ => return Err(self.unexpected(&Tok::Ident("method name".into()))),
            }
        }
        // optional generic header: `def name[T, N](...)`
        let mut type_params: Vec<String> = Vec::new();
        if *self.peek() == Tok::LBracket {
            self.bump();
            loop {
                match self.bump() {
                    Tok::Ident(n) => type_params.push(n),
                    _ => return Err(self.unexpected(&Tok::Ident("type parameter".into()))),
                }
                match self.peek() {
                    Tok::Comma => {
                        self.bump();
                    }
                    Tok::RBracket => break,
                    _ => return Err(self.unexpected(&Tok::RBracket)),
                }
            }
            self.eat(&Tok::RBracket)?;
        }
        self.cur_type_params = type_params.clone();
        let params = self.param_list()?;
        let ret = if *self.peek() == Tok::Arrow {
            self.bump();
            self.ty()?
        } else {
            Type::Void
        };
        // optional `where` clause (unreleased, language-gaps B5):
        // `def f[T](x: T) -> T where T: Eq, T: Ord` — operator capabilities a
        // type parameter must have. `where` stays identifier-led: it is only
        // a clause when `Ident("where")` follows the return type with a type
        // parameter name + `:` after it; a variable called `where` keeps
        // working (`where = 1`), and `where` at the start of a line is a
        // variable, because the clause is parsed inline after the signature.
        let mut constraints: Vec<(String, String)> = Vec::new();
        if matches!(self.peek(), Tok::Ident(n) if n == "where") {
            self.bump();
            loop {
                let pname = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => return Err(self.unexpected(&Tok::Ident("type parameter name".into()))),
                };
                if !type_params.contains(&pname) {
                    return Err(self.perr(pos.line, pos.col, format!(
                        "the `where` constraint names '{pname}', which is not a type parameter of this function"
                    )));
                }
                self.eat(&Tok::Colon)?;
                // The constraint NAME is any identifier: a builtin capability
                // (Eq, Ord, Add, Sub, Mul, Div, Mod, Neg, Print) or a declared
                // `trait` (unreleased, C4 residual). Which one it is can only
                // be decided once every declaration is known — a trait may be
                // declared later in the file or imported — so the checker
                // validates the name (and reports "unknown constraint '...'"
                // for a name that is neither) at the declaration, whether or
                // not the generic is ever instantiated.
                let cap = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => return Err(self.unexpected(&Tok::Ident("constraint name (a capability or a trait)".into()))),
                };
                constraints.push((pname, cap));
                if *self.peek() == Tok::Comma {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        let body = if is_extern {
            // extern declarations have no body; the statement ends at the newline
            Block { stmts: vec![] }
        } else {
            self.block()?
        };
        self.cur_type_params = Vec::new();
        let len_params = std::mem::take(&mut self.cur_len_params);
        if len_params.len() > MAX_LEN_PARAMS {
            return Err(self.perr(pos.line, pos.col, format!(
                "at most {MAX_LEN_PARAMS} array length parameters per function (found {})", len_params.len()
            )));
        }
        Ok(FnDecl { name, type_params, len_params, constraints, params, ret, body, is_extern, pos })
    }

    fn ty(&mut self) -> Result<Type, Diag> {
        // `ref T` — a non-escaping reference (unreleased, language-gaps A1).
        // `ref` stays identifier-led like `dict`/`fn`: a struct may still be
        // called `ref`. It is the reference spelling only when a TYPE
        // follows it; anything else (`ref,` / `ref:` / `ref)`) keeps naming
        // the struct, so no program that compiled before changes meaning.
        if matches!(self.peek(), Tok::Ident(n) if n == "ref") && matches!(self.peek2(), Tok::TyInt | Tok::TyFloat | Tok::TyBool | Tok::TyString | Tok::TyVoid | Tok::None | Tok::Ident(_) | Tok::LBracket | Tok::LParen) {
            self.bump();
            let inner = self.ty()?;
            return Ok(Type::Ref(Box::new(inner)));
        }
        // `fn(int, string) -> int` — a function-pointer type (v0.40.0). `fn`
        // is identifier-led so that `fn = node` in the self-hosted compiler
        // keeps parsing as an assignment.
        // `dict[V]` — a string-keyed map (v0.40.0), identifier-led like `fn`
        if matches!(self.peek(), Tok::Ident(n) if n == "dict") && matches!(self.peek2(), Tok::LBracket) {
            self.bump();
            self.bump(); // '['
            let inner = self.ty()?;
            self.eat(&Tok::RBracket)?;
            if inner == Type::Void {
                return Err(self.perr(self.pos().line, self.pos().col, "void cannot be a dict value type"));
            }
            return Ok(Type::Dict(Box::new(inner)));
        }
        // `set[T]` — an insertion-ordered set (unreleased, language-gaps E7),
        // identifier-led like `dict`/`fn` so `set = 1` stays an assignment.
        if matches!(self.peek(), Tok::Ident(n) if n == "set") && matches!(self.peek2(), Tok::LBracket) {
            self.bump();
            self.bump(); // '['
            let inner = self.ty()?;
            self.eat(&Tok::RBracket)?;
            if inner == Type::Void {
                return Err(self.perr(self.pos().line, self.pos().col, "void cannot be a set element type"));
            }
            return Ok(Type::Set(Box::new(inner)));
        }
        // `(int, string)` — a tuple type (unreleased). At least two elements;
        // a lone parenthesized type is not a tuple, so its comma is required.
        if *self.peek() == Tok::LParen {
            self.bump(); // '('
            let mut elems = Vec::new();
            loop {
                if *self.peek() == Tok::RParen {
                    if elems.len() < 2 {
                        return Err(self.perr(
                            self.pos().line,
                            self.pos().col,
                            "a tuple type needs at least two element types",
                        ));
                    }
                    break;
                }
                let e = self.ty()?;
                if e == Type::Void {
                    return Err(self.perr(self.pos().line, self.pos().col, "void cannot be a tuple element type"));
                }
                elems.push(e);
                match self.peek() {
                    Tok::Comma => {
                        self.bump();
                    }
                    Tok::RParen => break,
                    _ => return Err(self.unexpected(&Tok::RParen)),
                }
            }
            self.eat(&Tok::RParen)?;
            let mut t = Type::Tuple(elems);
            while *self.peek() == Tok::Pipe {
                if !matches!(self.peek2(), Tok::None) {
                    return Err(self.perr(self.pos().line, self.pos().col, "only '| None' is supported in a type (a multi-type union is not)"));
                }
                self.bump();
                self.bump();
                t = Type::Opt(Box::new(t));
            }
            return Ok(t);
        }
        if matches!(self.peek(), Tok::Ident(n) if n == "fn") && matches!(self.peek2(), Tok::LParen) {
            self.bump();
            self.bump(); // '('
            let mut params = Vec::new();
            if *self.peek() != Tok::RParen {
                loop {
                    params.push(self.ty()?);
                    match self.peek() {
                        Tok::Comma => {
                            self.bump();
                            if *self.peek() == Tok::RParen {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            }
            self.eat(&Tok::RParen)?;
            self.eat(&Tok::Arrow)?;
            let ret = self.ty()?;
            return Ok(Type::FnPtr { ret: Box::new(ret), params });
        }
        // `closure(int, string) -> bool` — a callable VALUE carrying an
        // environment (unreleased, language-gaps C2). Identifier-led like
        // `fn`/`dict` so a struct named `closure` stays usable.
        if matches!(self.peek(), Tok::Ident(n) if n == "closure") && matches!(self.peek2(), Tok::LParen) {
            self.bump();
            self.bump(); // '('
            let mut params = Vec::new();
            if *self.peek() != Tok::RParen {
                loop {
                    let p = self.ty()?;
                    if p == Type::Void {
                        return Err(self.perr(self.pos().line, self.pos().col, "void cannot be a closure parameter type"));
                    }
                    params.push(p);
                    match self.peek() {
                        Tok::Comma => {
                            self.bump();
                            if *self.peek() == Tok::RParen {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            }
            self.eat(&Tok::RParen)?;
            self.eat(&Tok::Arrow)?;
            let ret = self.ty()?;
            return Ok(Type::Closure { ret: Box::new(ret), params });
        }
        let t = match self.bump() {
            Tok::TyInt => Type::Int,
            Tok::TyFloat => Type::Float,
            Tok::TyBool => Type::Bool,
            Tok::TyString => Type::Str,
            Tok::TyVoid => Type::Void,
            Tok::None => Type::None,
            Tok::Ident(n) => {
                    // `generator[T]` — a lazy generator handle (unreleased,
                    // language-gaps C3). Identifier-led: the word followed by
                    // a type is the generator type (inside a type annotation),
                    // anything else (`generator = 1`, a struct named
                    // `generator`) keeps its old reading. Handled here, not in
                    // a pre-match shortcut, so `generator[T] | None` gets the
                    // ordinary nullable suffix below.
                    if n == "generator" && *self.peek() == Tok::LBracket {
                        self.bump(); // '['
                        let inner = self.ty()?;
                        self.eat(&Tok::RBracket)?;
                        if inner == Type::Void {
                            return Err(self.perr(self.pos().line, self.pos().col, "void cannot be a generator element type"));
                        }
                        let mut t = Type::Generator(Box::new(inner));
                        while *self.peek() == Tok::Pipe {
                            if !matches!(self.peek2(), Tok::None) {
                                return Err(self.perr(self.pos().line, self.pos().col, "only '| None' is supported in a type (a multi-type union is not)"));
                            }
                            self.bump();
                            self.bump();
                            t = Type::Opt(Box::new(t));
                        }
                        return Ok(t);
                    }
                    // `Any` — the runtime-tagged box (unreleased, B1). A
                    // capitalised builtin name: `Any` alone (not followed by a
                    // dot) is the type; `Any.x` stays a dotted struct path.
                    if n == "Any" && !matches!(self.peek(), Tok::Dot) {
                        return Ok(Type::Any);
                    }
                    // `TypeInfo` / `ReflectValue` — the runtime reflection
                    // handles (unreleased, language-gaps A4). Same
                    // identifier-led spelling as `Any`: the builtin type only
                    // when NOT followed by a dot (`TypeInfo.x` stays a dotted
                    // struct/module path). They are handles, not containers:
                    // `type_of(value)` answers a `TypeInfo`; `reflect(value)`
                    // answers a `ReflectValue`.
                    if (n == "TypeInfo" || n == "ReflectValue") && !matches!(self.peek(), Tok::Dot) {
                        return Ok(if n == "TypeInfo" { Type::TypeInfo } else { Type::ReflectValue });
                    }
                    // `m.Point` — a struct reached through a module (v0.43.0).
                    // The dotted spelling is kept whole here; the loader maps
                    // it to whatever flat name it resolves to.
                    let mut name = n;
                    while matches!(self.peek(), Tok::Dot) {
                        self.bump();
                        match self.bump() {
                            Tok::Ident(part) => {
                                name.push('.');
                                name.push_str(&part);
                            }
                            other => {
                                return Err(self.perr(
                                    self.pos().line,
                                    self.pos().col,
                                    format!("expected a type name after `.`, found {other:?}"),
                                ))
                            }
                        }
                    }
                    Type::Struct(name)
                }
            Tok::LBracket => {
                let elem = Box::new(self.ty()?);
                self.eat(&Tok::Semi)?;
                let len = match self.bump() {
                    Tok::Int(n) if n > 0 => n as usize,
                    Tok::Int(_) => {
                        return Err(self.perr(self.pos().line, self.pos().col, "array length must be a positive integer"))
                    }
                    // `[T; N]` inside a generic declaration: length parameter.
                    // Its sentinel encodes its INDEX among the function's
                    // length parameters, so `[T; N]` and `[U; M]` are
                    // different lengths (unreleased, language-gaps B5) while
                    // the first one keeps the historical `GENERIC_LEN`.
                    Tok::Ident(n) if self.cur_type_params.contains(&n) => {
                        let idx = match self.cur_len_params.iter().position(|x| *x == n) {
                            Some(i) => i,
                            None => {
                                self.cur_len_params.push(n);
                                self.cur_len_params.len() - 1
                            }
                        };
                        crate::ast::generic_len(idx)
                    }
                    Tok::Ident(n) => {
                        return Err(self.perr(self.pos().line, self.pos().col, format!(
                                "unknown array length '{n}' (length parameters must be declared in the fn header, e.g. def f[T, N](arr: [T; N]))"
                            )))
                    }
                    _ => return Err(self.unexpected(&Tok::Int(0))),
                };
                self.eat(&Tok::RBracket)?;
                Type::Array { elem, len }
            }
            _ => {
                return Err(self.perr(self.pos().line, self.pos().col, "expected a type: int | float | bool | string | void | none | name | [T; N] | fn(...) -> T | T | None"))
            }
        };
        // `T | None` — nullable (v0.40.0). Only None may be unioned in: a
        // genuine multi-type union is a different feature with different
        // rules, and half of one is worse than none.
        let mut t = t;
        while *self.peek() == Tok::Pipe {
            if !matches!(self.peek2(), Tok::None) {
                return Err(self.perr(self.pos().line, self.pos().col, "only '| None' is supported in a type (a multi-type union is not)"));
            }
            self.bump();
            self.bump();
            t = match t {
                Type::None => continue, // `None | None` is just None
                Type::Opt(_) => {
                    return Err(self.perr(self.pos().line, self.pos().col, "type is already nullable"))
                }
                inner => Type::Opt(Box::new(inner)),
            };
        }
        Ok(t)
    }

    // ---- blocks and statements ----

    /// `:` NEWLINE INDENT stmt* DEDENT   |   `:` simple_stmt NEWLINE
    fn block(&mut self) -> Result<Block, Diag> {
        self.eat(&Tok::Colon)?;
        if *self.peek() == Tok::Newline {
            self.bump();
            self.eat(&Tok::Indent)?;
            let mut stmts = Vec::new();
            while *self.peek() != Tok::Dedent {
                if *self.peek() == Tok::Eof {
                    return Err(self.perr(self.pos().line, self.pos().col, "unexpected end of file inside an indented block"));
                }
                stmts.push(self.stmt()?);
                if *self.peek() == Tok::Newline {
                    self.bump();
                }
            }
            self.bump(); // Dedent
            Ok(Block { stmts })
        } else {
            // single-line body: only simple statements allowed
            let stmts = vec![self.simple_stmt()?];
            self.eat(&Tok::Newline)?;
            Ok(Block { stmts })
        }
    }

    fn stmt(&mut self) -> Result<Stmt, Diag> {
        let pos = self.pos();
        match self.peek() {
            Tok::If => self.if_stmt(),
            Tok::While => {
                self.bump();
                let cond = self.expr()?;
                let body = self.block()?;
                Ok(Stmt::While { cond, body, pos })
            }
            Tok::For => {
                self.bump();
                let var = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => return Err(self.unexpected(&Tok::Ident("loop variable".into()))),
                };
                self.eat(&Tok::In)?;
                // `range(...)` is contextual: an identifier followed by '('
                let iter = if matches!(self.peek(), Tok::Ident(n) if n == "range")
                    && *self.peek2() == Tok::LParen
                {
                    self.bump(); // 'range'
                    self.bump(); // '('
                    let args = self.call_args()?;
                    self.eat(&Tok::RParen)?;
                    let vals: Vec<Expr> = args.into_iter().map(|a| a.value).collect();
                    ForIter::Range(vals)
                } else {
                    let e = self.expr()?;
                    ForIter::Array(e)
                };
                let body = self.block()?;
                Ok(Stmt::For { var, iter, body, pos })
            }
            Tok::Break => {
                self.bump();
                Ok(Stmt::Break { pos })
            }
            Tok::Continue => {
                self.bump();
                Ok(Stmt::Continue { pos })
            }
            Tok::Return => {
                self.bump();
                if *self.peek() == Tok::Newline {
                    Ok(Stmt::Return { expr: None, pos })
                } else {
                    let expr = self.expr()?;
                    Ok(Stmt::Return { expr: Some(expr), pos })
                }
            }
            Tok::Yield => {
                // `yield <expr>` (unreleased, language-gaps C3). The parser
                // accepts the statement anywhere; the CHECKER decides whether
                // the enclosing function is a generator and reports a named
                // `type` error when it is not ("'yield' outside a generator").
                self.bump();
                let expr = self.expr()?;
                Ok(Stmt::Yield { expr, pos })
            }
            Tok::Pass => {
                self.bump();
                Ok(Stmt::Pass)
            }
            Tok::Match => {
                // `match <expr>:` with `case Variant(a, b):` arms (unreleased,
                // language-gaps B1). Every arm's pattern is the variant name as
                // written (`Circle` or a qualified `Shape.Circle`); the checker
                // resolves it against the scrutinee's enum type. An arm's
                // bindings are positional (`Shape.Circle(r)` binds `r` to the
                // variant's single field) and must be fresh local names.
                self.bump();
                let scrutinee = self.expr()?;
                self.eat(&Tok::Colon)?;
                self.eat(&Tok::Newline)?;
                self.eat(&Tok::Indent)?;
                let mut arms: Vec<MatchArm> = Vec::new();
                while *self.peek() != Tok::Dedent {
                    if *self.peek() == Tok::Eof {
                        return Err(self.perr(self.pos().line, self.pos().col, "unexpected end of file inside match"));
                    }
                    let apos = self.pos();
                    self.eat(&Tok::Case)?;
                    let mut variant = match self.bump() {
                        Tok::Ident(n) => n,
                        _ => return Err(self.unexpected(&Tok::Ident("variant name".into()))),
                    };
                    while *self.peek() == Tok::Dot {
                        self.bump();
                        match self.bump() {
                            Tok::Ident(part) => {
                                variant.push('.');
                                variant.push_str(&part);
                            }
                            _ => return Err(self.unexpected(&Tok::Ident("variant name".into()))),
                        }
                    }
                    let mut bindings = Vec::new();
                    if *self.peek() == Tok::LParen {
                        self.bump();
                        if *self.peek() != Tok::RParen {
                            loop {
                                match self.bump() {
                                    Tok::Ident(b) => bindings.push(b),
                                    _ => return Err(self.unexpected(&Tok::Ident("binding name".into()))),
                                }
                                match self.peek() {
                                    Tok::Comma => {
                                        self.bump();
                                        if *self.peek() == Tok::RParen {
                                            break;
                                        }
                                    }
                                    Tok::RParen => break,
                                    _ => return Err(self.unexpected(&Tok::RParen)),
                                }
                            }
                        }
                        self.eat(&Tok::RParen)?;
                    }
                    let body = self.block()?;
                    arms.push(MatchArm { variant, bindings, body, pos: apos });
                }
                self.bump(); // Dedent
                if arms.is_empty() {
                    return Err(self.perr(pos.line, pos.col, "a match needs at least one `case` arm"));
                }
                Ok(Stmt::Match { scrutinee, arms, pos })
            }
            Tok::With => {
                // `with <expr> as <name>: <block>` (unreleased, language-gaps
                // C6). The expression is the resource; `as name` REQUIRES a
                // fresh local name (the body must be able to name the
                // resource) — the checker enforces that. `as` is
                // identifier-led like every other `as` in the language, and
                // the resource expression is parsed with the cast form off
                // so `as` ends it.
                self.bump();
                let saved_no_as = self.no_as_cast;
                self.no_as_cast = true;
                let expr = self.expr();
                self.no_as_cast = saved_no_as;
                let expr = expr?;
                let name = match self.bump() {
                    Tok::Ident(n) if n == "as" => match self.bump() {
                        Tok::Ident(n) => n,
                        _ => return Err(self.unexpected(&Tok::Ident("name".into()))),
                    },
                    _ => return Err(self.perr(self.pos().line, self.pos().col, "expected 'as <name>' after the `with` expression")),
                };
                let body = self.block()?;
                Ok(Stmt::With { expr, name, body, pos })
            }
            Tok::Raise => {
                self.bump();
                let expr = self.expr()?;
                Ok(Stmt::Raise { expr, pos })
            }
            Tok::Try => {
                self.bump();
                let body = self.block()?;
                self.eat(&Tok::Except)?;
                // `except:` (no binding) or `except as e:` — `as` stays
                // identifier-led, matching the cast syntax
                let err_name = if *self.peek() == Tok::Colon {
                    None
                } else {
                    match self.bump() {
                        Tok::Ident(n) if n == "as" => match self.bump() {
                            Tok::Ident(e) => Some(e),
                            _ => return Err(self.unexpected(&Tok::Ident("name".into()))),
                        },
                        _ => {
                            return Err(self.perr(
                                self.pos().line,
                                self.pos().col,
                                "expected ':' or 'as <name>' after 'except'",
                            ))
                        }
                    }
                };
                let handler = self.block()?;
                Ok(Stmt::Try { body, err_name, handler, pos })
            }
            Tok::Ident(_) if *self.peek2() == Tok::Comma => {
                // multiple assignment: `a, b = f()` (unreleased). Targets are
                // plain names by construction — a tuple element is read-only,
                // so there is no compound form to accept here.
                let mut names = Vec::new();
                loop {
                    match self.bump() {
                        Tok::Ident(n) => names.push(n),
                        _ => return Err(self.unexpected(&Tok::Ident("name".into()))),
                    }
                    match self.peek() {
                        Tok::Comma => {
                            self.bump();
                            if *self.peek() == Tok::Assign {
                                break;
                            }
                        }
                        Tok::Assign => break,
                        _ => {
                            return Err(self.perr(
                                self.pos().line,
                                self.pos().col,
                                "expected ',' or '=' after a multiple-assignment target",
                            ))
                        }
                    }
                }
                self.eat(&Tok::Assign)?;
                let expr = self.expr()?;
                if names.len() < 2 {
                    return Err(self.perr(pos.line, pos.col, "multiple assignment needs at least two names"));
                }
                Ok(Stmt::MultiLet { names, expr, pos })
            }
            Tok::Ident(_) if *self.peek2() == Tok::Colon => {
                // annotated binding: x: t = e
                let name = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => unreachable!(),
                };
                self.bump(); // ':'
                let ty = self.ty()?;
                self.eat(&Tok::Assign)?;
                let expr = self.expr()?;
                Ok(Stmt::Let { name, ty: Some(ty), expr, pos })
            }
            _ => {
                // assignment or expression statement
                let expr = self.expr()?;
                // Python-style augmented assignment: `x += e` is exactly
                // `x = x + e`, desugared here so typecheck and codegen keep
                // seeing the two statements they already know
                let aug = match self.peek() {
                    Tok::PlusAssign => Some(BinOp::Add),
                    Tok::MinusAssign => Some(BinOp::Sub),
                    Tok::StarAssign => Some(BinOp::Mul),
                    Tok::SlashAssign => Some(BinOp::Div),
                    Tok::PercentAssign => Some(BinOp::Mod),
                    _ => None,
                };
                if let Some(op) = aug {
                    if !expr.is_lvalue() {
                        return Err(self.perr(pos.line, pos.col, "invalid assignment target"));
                    }
                    self.bump(); // the `+=` family
                    let value = self.expr()?;
                    let apos = expr.pos();
                    let combined = Expr::Binary {
                        op,
                        lhs: Box::new(expr.clone()),
                        rhs: Box::new(value),
                        pos: apos,
                    };
                    return match expr {
                        Expr::Var { name, pos } => Ok(Stmt::Let { name, ty: None, expr: combined, pos }),
                        target => Ok(Stmt::Assign { target, expr: combined, pos }),
                    };
                }
                if *self.peek() == Tok::Assign {
                    if !expr.is_lvalue() {
                        return Err(self.perr(pos.line, pos.col, "invalid assignment target"));
                    }
                    self.bump(); // '='
                    let value = self.expr()?;
                    match expr {
                        // `x = e` is a binding/re-assignment; compound targets are Assign
                        Expr::Var { name, pos } => Ok(Stmt::Let { name, ty: None, expr: value, pos }),
                        target => Ok(Stmt::Assign { target, expr: value, pos }),
                    }
                } else {
                    Ok(Stmt::ExprStmt { expr })
                }
            }
        }
    }

    /// simple statements allowed after `:` on the same line
    fn simple_stmt(&mut self) -> Result<Stmt, Diag> {
        match self.peek() {
            Tok::If | Tok::While | Tok::For | Tok::Def | Tok::Struct => Err(self.perr(self.pos().line, self.pos().col, "compound statements cannot appear on the same line after ':'")),
            _ => self.stmt(),
        }
    }

    fn if_stmt(&mut self) -> Result<Stmt, Diag> {
        let pos = self.pos();
        self.eat(&Tok::If)?;
        let cond = self.expr()?;
        let then_block = self.block()?;

        // collect elif branches and the final else
        let mut branches: Vec<(Expr, Block)> = vec![(cond, then_block)];
        while *self.peek() == Tok::Elif {
            self.bump();
            let c = self.expr()?;
            let b = self.block()?;
            branches.push((c, b));
        }
        let mut else_cur: Option<Block> = if *self.peek() == Tok::Else {
            self.bump();
            Some(self.block()?)
        } else {
            None
        };

        // fold elifs into nested ifs (right-assoc), keeps the AST tiny:
        // innermost branch first, outermost (`branches[0]`) last.
        // Moved by value — no clones of conditions or bodies.
        let mut branch_iter = branches.into_iter();
        let (cond, then_block) = branch_iter.next().unwrap();
        for (c, b) in branch_iter.rev() {
            else_cur = Some(Block {
                stmts: vec![Stmt::If {
                    cond: c,
                    then_block: b,
                    else_block: else_cur.take(),
                    pos,
                }],
            });
        }
        Ok(Stmt::If { cond, then_block, else_block: else_cur, pos })
    }

    /// f"pre{expr}post" → "pre" + str(expr) + "post"
    fn desugar_fstring(&mut self, parts: Vec<FStrPart>, pos: Pos) -> Result<Expr, Diag> {
        let mut exprs: Vec<Expr> = Vec::new();
        for p in parts {
            match p {
                FStrPart::Lit(s) => {
                    if !s.is_empty() {
                        exprs.push(Expr::Str(s, pos));
                    }
                }
                FStrPart::ExprTokens(toks) => {
                    let mut sub = Parser { toks, idx: 0, next_lit_id: self.next_lit_id, cur_type_params: Vec::new(), cur_len_params: Vec::new(), no_as_cast: false };
                    let value = sub.expr()?;
                    self.next_lit_id = sub.next_lit_id;
                    let lit_id = self.lit_id();
                    exprs.push(Expr::Call { name: "str".into(), args: vec![Arg { name: None, value }], pos, lit_id });
                }
                FStrPart::Formatted { toks, spec } => {
                    let mut sub = Parser { toks, idx: 0, next_lit_id: self.next_lit_id, cur_type_params: Vec::new(), cur_len_params: Vec::new(), no_as_cast: false };
                    let value = sub.expr()?;
                    self.next_lit_id = sub.next_lit_id;
                    let lit_id = self.lit_id();
                    // `{x:}` is Python's default spelling, i.e. plain `str`.
                    if spec.is_empty() {
                        exprs.push(Expr::Call { name: "str".into(), args: vec![Arg { name: None, value }], pos, lit_id });
                    } else {
                        exprs.push(Expr::Call {
                            name: "str_fmt".into(),
                            args: vec![
                                Arg { name: None, value },
                                Arg { name: None, value: Expr::Str(spec, pos) },
                            ],
                            pos,
                            lit_id,
                        });
                    }
                }
            }
        }
        if exprs.is_empty() {
            return Ok(Expr::Str(String::new(), pos));
        }
        let mut acc = exprs.remove(0);
        for e in exprs {
            acc = Expr::Binary { op: BinOp::Add, lhs: Box::new(acc), rhs: Box::new(e), pos };
        }
        Ok(acc)
    }

    // ---- expressions, precedence climbing ----

    /// Python's expression grammar, lowest precedence first:
    /// `or_test ["if" or_test "else" expression]` — so `if`/`else` binds
    /// looser than every operator, and the `else` branch is a full
    /// expression, which makes the form nest to the RIGHT
    /// (`a if c else b if d else e` reads as Python reads it).
    /// Both words are real keyword tokens here (`Tok::If` / `Tok::Else`),
    /// so no identifier has to be reserved for this form.
    fn expr(&mut self) -> Result<Expr, Diag> {
        let then_expr = self.or_expr()?;
        if *self.peek() != Tok::If {
            return Ok(then_expr);
        }
        let pos = self.pos();
        self.bump(); // 'if'
        let cond = self.or_expr()?;
        if *self.peek() != Tok::Else {
            return Err(self.perr(self.pos().line, self.pos().col, "expected 'else' after the condition of a conditional expression"));
        }
        self.bump();
        let else_expr = self.expr()?;
        Ok(Expr::IfExp { then_expr: Box::new(then_expr), cond: Box::new(cond), else_expr: Box::new(else_expr), pos })
    }

    fn or_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.and_expr()?;
        while *self.peek() == Tok::OrOr {
            let pos = self.pos();
            self.bump();
            let rhs = self.and_expr()?;
            lhs = Expr::Binary { op: BinOp::Or, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    fn and_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.not_expr()?;
        while *self.peek() == Tok::AndAnd {
            let pos = self.pos();
            self.bump();
            let rhs = self.not_expr()?;
            lhs = Expr::Binary { op: BinOp::And, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    /// Python's `not`, at PYTHON's precedence (v0.52.0): looser than every
    /// comparison, tighter than `and`. `not a == b` is `not (a == b)`, not
    /// `(!a) == b`.
    ///
    /// This used to live in `unary_expr`, which is C's placement and bound a
    /// thousand times tighter. The blast radius of moving it was measured
    /// before the move, not assumed: `!` is never spelled as the prefix
    /// operator anywhere in this repo, and of 158 operator-`not` uses none has
    /// a comparison directly behind it. What DOES change is that
    /// `a * not b` becomes a syntax error -- and it already was one in Python,
    /// where `not` is not a `factor`, so this is the grammar catching up
    /// rather than a capability being removed.
    fn not_expr(&mut self) -> Result<Expr, Diag> {
        if *self.peek() != Tok::Bang {
            // `|`, `^` and `&` sit UNDER `not` in Python too: `not a | b` is
            // `not (a | b)`. Pointing this at `eq_expr` instead would skip
            // those three levels entirely and silently stop parsing them.
            return self.bitor_expr();
        }
        let pos = self.pos();
        self.bump();
        let e = self.not_expr()?;
        Ok(Expr::Unary { op: UnOp::Not, expr: Box::new(e), pos })
    }

    // Bitwise operators bind looser than the comparisons and tighter than
    // `&&`/`||`, matching C: the chain below is `||` -> `&&` -> `not` -> `|`
    // -> `^` -> `&` -> `==`/`!=` -> relational -> `<<`/`>>` -> `+`/`-` ->
    // `*`//`/`.
    fn bitor_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.bitxor_expr()?;
        while *self.peek() == Tok::Pipe {
            let pos = self.pos();
            self.bump();
            let rhs = self.bitxor_expr()?;
            lhs = Expr::Binary { op: BinOp::BitOr, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    fn bitxor_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.bitand_expr()?;
        while *self.peek() == Tok::Caret {
            let pos = self.pos();
            self.bump();
            let rhs = self.bitand_expr()?;
            lhs = Expr::Binary { op: BinOp::BitXor, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    fn bitand_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.eq_expr()?;
        while *self.peek() == Tok::Amp {
            let pos = self.pos();
            self.bump();
            let rhs = self.eq_expr()?;
            lhs = Expr::Binary { op: BinOp::BitAnd, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    fn eq_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.rel_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Eq => BinOp::Eq,
                Tok::Ne => BinOp::Ne,
                // `is` / `is not` stay identifier-led so a program that uses
                // `is` as an ordinary variable name keeps compiling; the pair
                // compares like ==/!= and additionally drives None narrowing
                Tok::Ident(n) if n == "is" => {
                    // `not` lexes as Tok::Bang (the keyword maps there), so
                    // `is not` is spelled Ident("is") + Bang in the stream
                    if matches!(self.peek2(), Tok::Bang) {
                        BinOp::IsNot
                    } else {
                        BinOp::Is
                    }
                }
                Tok::In => BinOp::In,
                // `not` lexes as Tok::Bang, so `x not in y` reaches here as
                // Bang followed by In — the same two-token shape as `is not`
                Tok::Bang if matches!(self.peek2(), Tok::In) => BinOp::NotIn,
                _ => break,
            };
            let pos = self.pos();
            self.bump(); // 'is' / 'in' / 'not'
            if matches!(op, BinOp::IsNot | BinOp::NotIn) {
                self.bump();
            }
            let rhs = self.rel_expr()?;
            lhs = Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    /// chained comparison, Python-style: `a < b <= c` means
    /// `(a < b) and (b <= c)`, short-circuiting like a plain `and`. The
    /// middle operands appear twice in the desugaring (see docs/spec.md for
    /// the noted evaluation-count caveat).
    fn rel_expr(&mut self) -> Result<Expr, Diag> {
        let first = self.shift_expr()?;
        let mut ops: Vec<BinOp> = Vec::new();
        let mut operands: Vec<Expr> = vec![first];
        loop {
            let op = match self.peek() {
                Tok::Lt => BinOp::Lt,
                Tok::Le => BinOp::Le,
                Tok::Gt => BinOp::Gt,
                Tok::Ge => BinOp::Ge,
                _ => break,
            };
            self.bump();
            let rhs = self.shift_expr()?;
            ops.push(op);
            operands.push(rhs);
        }
        if ops.is_empty() {
            return Ok(operands.pop().unwrap());
        }
        let mut acc = operands[0].clone();
        for (i, op) in ops.iter().enumerate() {
            let pair_pos = operands[i].pos();
            let pair = Expr::Binary {
                op: *op,
                lhs: Box::new(operands[i].clone()),
                rhs: Box::new(operands[i + 1].clone()),
                pos: pair_pos,
            };
            acc = if i == 0 {
                pair
            } else {
                Expr::Binary {
                    op: BinOp::And,
                    lhs: Box::new(acc),
                    rhs: Box::new(pair),
                    pos: pair_pos,
                }
            };
        }
        Ok(acc)
    }

    fn shift_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.add_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Shl => BinOp::Shl,
                Tok::Shr => BinOp::Shr,
                _ => break,
            };
            let pos = self.pos();
            self.bump();
            let rhs = self.add_expr()?;
            lhs = Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    fn add_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.mul_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => break,
            };
            let pos = self.pos();
            self.bump();
            let rhs = self.mul_expr()?;
            lhs = Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    fn mul_expr(&mut self) -> Result<Expr, Diag> {
        let mut lhs = self.unary_expr()?;
        loop {
            // `//` is Python's integer division; Aoxn's `/` already truncates
            // on two ints, so the two spellings share one operator
            let (op, allow_rep) = match self.peek() {
                Tok::Star => (BinOp::Mul, true),
                Tok::Slash | Tok::FloorDiv => (BinOp::Div, false),
                Tok::Percent => (BinOp::Mod, false),
                _ => break,
            };
            let pos = self.pos();
            self.bump();
            let rhs = self.unary_expr()?;
            // Python-style array replication: [e] * N  (or N * [e])
            let rep: Option<(Expr, usize)> = if allow_rep {
                match (&lhs, &rhs) {
                    (Expr::ArrayLit { elems, .. }, Expr::Int(n, _)) if elems.len() == 1 && *n > 0 => {
                        Some((elems[0].clone(), *n as usize))
                    }
                    (Expr::Int(n, _), Expr::ArrayLit { elems, .. }) if elems.len() == 1 && *n > 0 => {
                        Some((elems[0].clone(), *n as usize))
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some((elem, count)) = rep {
                let lit_id = self.lit_id();
                lhs = Expr::ArrayRep { elem: Box::new(elem), count, lit_id, pos };
                continue;
            }
            lhs = Expr::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs), pos };
        }
        Ok(lhs)
    }

    /// `**` sits between postfix and unary, exactly as in Python's grammar:
    /// the LEFT operand of `**` carries no unary prefix (`power: primary
    /// ["**" factor]`), so `-2 ** 2` is `-(2 ** 2)` and NOT `(-2) ** 2`,
    /// while the RIGHT operand may (`2 ** -1`). `unary_expr` wraps THIS
    /// function (`factor: ("+"|"-"|"~") factor | power`), which is what
    /// puts the prefix operators above `**` in precedence. Right-assoc:
    /// `2 ** 3 ** 2` is 2 ** 9. v0.55.0 fixed the LHS: the first spelling
    /// had `unary_expr` inside the left side, which computed `(-2) ** 2`.
    fn pow_expr(&mut self) -> Result<Expr, Diag> {
        let lhs = self.postfix()?;
        if *self.peek() != Tok::PowStar {
            return Ok(lhs);
        }
        let pos = self.pos();
        self.bump();
        let rhs = self.unary_expr()?;
        Ok(Expr::Binary { op: BinOp::Pow, lhs: Box::new(lhs), rhs: Box::new(rhs), pos })
    }

    /// Python's `factor`: a prefix `~`/`-`/`+` over another factor, or a
    /// `power`. Wrapping `pow_expr` here is what makes a prefix operator
    /// bind LOOSER than `**` on its right (`-2 ** 2` is `-(2 ** 2)`).
    fn unary_expr(&mut self) -> Result<Expr, Diag> {
        let pos = self.pos();
        match self.peek() {
            // `ref x` — take the address of a live lvalue (unreleased,
            // language-gaps A1). Identifier-led like `as`/`is`, and it is the
            // operator only when something that CANNOT follow a variable
            // comes next (a name or a literal): `ref = 3`, `ref(i)`, `ref[0]`
            // and `ref.f` all keep reading a variable called `ref`. The
            // operand binds at the postfix level, so `ref a.b[i]` is the
            // address of that element and `ref a + b` is `(ref a) + b`.
            Tok::Ident(n) if n == "ref" && ref_operand(self.peek2()) => {
                self.bump();
                let expr = Box::new(self.postfix()?);
                Ok(Expr::RefOf { expr, pos })
            }
            Tok::Minus => {
                self.bump();
                let e = self.unary_expr()?;
                Ok(Expr::Unary { op: UnOp::Neg, expr: Box::new(e), pos })
            }
            // `not` is NOT here (v0.52.0): it is at Python's precedence, in
            // `not_expr` between `and` and the comparisons. Python does not
            // treat `not` as a `factor` either, so `-not x` and `a * not b`
            // are syntax errors in both.
            Tok::Tilde => {
                self.bump();
                let e = self.unary_expr()?;
                Ok(Expr::Unary { op: UnOp::BitNot, expr: Box::new(e), pos })
            }
            // Python's unary `+` is the identity on a numeric operand; the
            // parser cannot know the operand type, so it folds away here
            Tok::Plus => {
                self.bump();
                self.unary_expr()
            }
            _ => self.pow_expr(),
        }
    }

    /// primary followed by call / index / field-access suffixes
    fn postfix(&mut self) -> Result<Expr, Diag> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                Tok::LParen => {
                    // `p.norm()` is a METHOD CALL (unreleased, language-gaps
                    // C4): the receiver is an arbitrary expression and the
                    // checker resolves `name` on the receiver's struct type.
                    // A module-qualified `m.f(...)` also parses this way; the
                    // resolver turns it back into a plain call when `m` is a
                    // module binding and not a local.
                    // Bare names are callable: `f(...)`.
                    let method_recv = match &e {
                        Expr::Field { obj, name, .. } => Some((obj.as_ref().clone(), name.clone())),
                        _ => None,
                    };
                    if let Some((recv, mname)) = method_recv {
                        self.bump(); // '('
                        let args = self.call_args()?;
                        self.eat(&Tok::RParen)?;
                        let pos = e.pos();
                        let lit_id = self.lit_id();
                        e = Expr::MethodCall { recv: Box::new(recv), name: mname, args, pos, lit_id };
                        continue;
                    }
                    let name = match &e {
                        Expr::Var { name, .. } => name.clone(),
                        other => {
                            let p = other.pos();
                            return Err(self.perr(p.line, p.col, "only named functions can be called"));
                        }
                    };
                    self.bump(); // '('
                    // `sizeof(T)` takes a TYPE, not an expression (unreleased).
                    // Only the bare builtin is special; `m.sizeof(x)` stays
                    // an ordinary call.
                    if name == "sizeof" {
                        let ty = self.ty()?;
                        self.eat(&Tok::RParen)?;
                        e = Expr::SizeOf { ty, pos: e.pos() };
                        continue;
                    }
                    let args = self.call_args()?;
                    self.eat(&Tok::RParen)?;
                    let pos = e.pos();
                    let lit_id = self.lit_id();
                    e = Expr::Call { name, args, pos, lit_id };
                }
                Tok::LBracket => {
                    self.bump();
                    let pos = e.pos();
                    // `s[a:b]` — a slice (v0.51.2). The colon is what tells
                    // it from an index, so it is looked for BEFORE the first
                    // operand is parsed; `s[:3]` starts with the colon.
                    if *self.peek() == Tok::Colon {
                        self.bump();
                        let to = if *self.peek() == Tok::RBracket { None } else { Some(Box::new(self.expr()?)) };
                        self.eat(&Tok::RBracket)?;
                        e = Expr::Slice { base: Box::new(e), from: None, to, pos };
                    } else {
                        let idx = self.expr()?;
                        if *self.peek() == Tok::Colon {
                            self.bump();
                            let to = if *self.peek() == Tok::RBracket { None } else { Some(Box::new(self.expr()?)) };
                            self.eat(&Tok::RBracket)?;
                            e = Expr::Slice { base: Box::new(e), from: Some(Box::new(idx)), to, pos };
                        } else {
                            self.eat(&Tok::RBracket)?;
                            e = Expr::Index { arr: Box::new(e), idx: Box::new(idx), pos };
                        }
                    }
                }
                Tok::Dot => {
                    self.bump();
                    let name = match self.bump() {
                        Tok::Ident(n) => n,
                        _ => return Err(self.unexpected(&Tok::Ident("field".into()))),
                    };
                    let pos = e.pos();
                    e = Expr::Field { obj: Box::new(e), name, pos };
                }
                // `expr as T` — an explicit conversion (v0.40.0). Identifier-
                // led for the same reason as `is`: `as` is ordinary in prose
                // and must stay usable as a name. Inside a `with` header the
                // word belongs to the statement (`with e as name:`), so the
                // cast form is off there.
                Tok::Ident(n) if n == "as" && !self.no_as_cast => {
                    self.bump();
                    let to = self.ty()?;
                    let pos = e.pos();
                    e = Expr::Cast { expr: Box::new(e), to, pos };
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn call_args(&mut self) -> Result<Vec<Arg>, Diag> {
        let mut args = Vec::new();
        if *self.peek() == Tok::RParen {
            return Ok(args);
        }
        loop {
            let arg = if matches!(*self.peek(), Tok::Ident(_)) && *self.peek2() == Tok::Assign {
                let name = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => unreachable!(),
                };
                self.bump(); // '='
                Arg { name: Some(name), value: self.expr()? }
            } else {
                Arg { name: None, value: self.expr()? }
            };
            args.push(arg);
            match self.peek() {
                Tok::Comma => {
                    self.bump();
                    if *self.peek() == Tok::RParen {
                        break; // trailing comma
                    }
                }
                Tok::RParen => break,
                _ => return Err(self.unexpected(&Tok::RParen)),
            }
        }
        Ok(args)
    }

    fn primary(&mut self) -> Result<Expr, Diag> {
        let pos = self.pos();
        // validate the token kind before bump takes it: the error message
        // needs the offending token, and bump no longer leaves a copy behind
        if !matches!(
            self.peek(),
            Tok::Int(_)
                | Tok::Float(_)
                | Tok::Str(_)
                | Tok::True
                | Tok::False
                | Tok::None
                | Tok::Ident(_)
                | Tok::FStr(_)
                | Tok::LParen
                | Tok::LBracket
                | Tok::LBrace
                | Tok::Lambda
        ) {
            if *self.peek() == Tok::Yield {
                return Err(self.perr(
                    pos.line,
                    pos.col,
                    "'yield' is a statement, not an expression: write `yield <expr>` as its own statement (a generator yields values, it never produces one)",
                ));
            }
            return Err(self.perr(pos.line, pos.col, format!("expected an expression, found {:?}", self.peek())));
        }
        match self.bump() {
            Tok::Int(v) => Ok(Expr::Int(v, pos)),
            Tok::Float(v) => Ok(Expr::Float(v, pos)),
            Tok::Str(s) => Ok(Expr::Str(s, pos)),
            Tok::True => Ok(Expr::Bool(true, pos)),
            Tok::False => Ok(Expr::Bool(false, pos)),
            Tok::None => Ok(Expr::NoneLit(pos)),
            Tok::Ident(name) => Ok(Expr::Var { name, pos }),
            Tok::Lambda => self.lambda_expr(pos),
            Tok::FStr(parts) => self.desugar_fstring(parts, pos),
            Tok::LParen => {
                // `(a, b)` — a tuple literal (unreleased); a plain group
                // otherwise. A trailing comma is allowed, but one element
                // plus a comma is not a tuple: the language has no 1-tuple.
                let first = self.expr()?;
                if *self.peek() != Tok::Comma {
                    self.eat(&Tok::RParen)?;
                    return Ok(first);
                }
                self.bump(); // ','
                let mut elems = vec![first];
                loop {
                    if *self.peek() == Tok::RParen {
                        break;
                    }
                    elems.push(self.expr()?);
                    match self.peek() {
                        Tok::Comma => {
                            self.bump();
                        }
                        Tok::RParen => break,
                        _ => return Err(self.unexpected(&Tok::RParen)),
                    }
                }
                self.eat(&Tok::RParen)?;
                if elems.len() < 2 {
                    return Err(self.perr(pos.line, pos.col, "a tuple needs at least two elements"));
                }
                Ok(Expr::TupleLit { elems, pos })
            }
            Tok::LBrace => {
                // dict literal (v0.40.0): {"k": v, ...}. `{}` is the empty one.
                // `{"k": v for ...}` is a dict comprehension (unreleased).
                // `{a, b}` with NO colon is a SET literal (unreleased, E7):
                // at least one element; `{}` stays the empty dict literal.
                let mut entries: Vec<(Expr, Expr)> = Vec::new();
                if *self.peek() != Tok::RBrace {
                    let first = self.expr()?;
                    if *self.peek() == Tok::Comma {
                        // set literal: scan the rest of the elements
                        let mut elems = vec![first];
                        loop {
                            match self.peek() {
                                Tok::Comma => {
                                    self.bump();
                                    if *self.peek() == Tok::RBrace {
                                        break;
                                    }
                                }
                                Tok::RBrace => break,
                                _ => return Err(self.unexpected(&Tok::RBrace)),
                            }
                            let e = self.expr()?;
                            if matches!(self.peek(), Tok::Colon) {
                                return Err(self.perr(
                                    self.pos().line,
                                    self.pos().col,
                                    "a set literal cannot mix elements with `key: value` entries (a dict literal has NO bare elements)",
                                ));
                            }
                            elems.push(e);
                        }
                        self.eat(&Tok::RBrace)?;
                        let lit_id = self.lit_id();
                        return Ok(Expr::SetLit { elems, lit_id, pos });
                    }
                    if *self.peek() == Tok::RBrace {
                        // `{one}` with no colon: a ONE-ELEMENT SET literal —
                        // a special spelling would be Python's `{one,}`; here
                        // braces with a single expression and no colon are
                        // unambiguously a set because a dict entry needs `:`.
                        self.bump();
                        let lit_id = self.lit_id();
                        return Ok(Expr::SetLit { elems: vec![first], lit_id, pos });
                    }
                    let key = first;
                    self.eat(&Tok::Colon)?;
                    let value = self.expr()?;
                    if *self.peek() == Tok::For {
                        let (var, iter, cond) = self.comp_clause()?;
                        self.eat(&Tok::RBrace)?;
                        return Ok(Expr::Comp {
                            dict: true,
                            key: Some(Box::new(key)),
                            expr: Box::new(value),
                            var,
                            iter: Box::new(iter),
                            cond: cond.map(Box::new),
                            pos,
                        });
                    }
                    entries.push((key, value));
                    loop {
                        match self.peek() {
                            Tok::Comma => {
                                self.bump();
                                if *self.peek() == Tok::RBrace {
                                    break;
                                }
                            }
                            Tok::RBrace => break,
                            _ => return Err(self.unexpected(&Tok::RBrace)),
                        }
                        let key = self.expr()?;
                        self.eat(&Tok::Colon)?;
                        let value = self.expr()?;
                        entries.push((key, value));
                    }
                }
                self.eat(&Tok::RBrace)?;
                let lit_id = self.lit_id();
                Ok(Expr::DictLit { entries, lit_id, pos })
            }
            Tok::LBracket => {
                // array literal `[e0, e1, ...]`, or a list comprehension
                // `[expr for v in arr]` (unreleased)
                if *self.peek() == Tok::RBracket {
                    return Err(self.perr(pos.line, pos.col, "empty array literals are not allowed (element type could not be inferred)"));
                }
                let first = self.expr()?;
                if *self.peek() == Tok::For {
                    let (var, iter, cond) = self.comp_clause()?;
                    self.eat(&Tok::RBracket)?;
                    return Ok(Expr::Comp {
                        dict: false,
                        key: None,
                        expr: Box::new(first),
                        var,
                        iter: Box::new(iter),
                        cond: cond.map(Box::new),
                        pos,
                    });
                }
                let mut elems = vec![first];
                loop {
                    match self.peek() {
                        Tok::Comma => {
                            self.bump();
                            if *self.peek() == Tok::RBracket {
                                break; // trailing comma
                            }
                        }
                        Tok::RBracket => break,
                        _ => return Err(self.unexpected(&Tok::RBracket)),
                    }
                    elems.push(self.expr()?);
                }
                self.eat(&Tok::RBracket)?;
                let lit_id = self.lit_id();
                Ok(Expr::ArrayLit { elems, lit_id, pos })
            }
            _ => unreachable!("primary token kind validated above"),
        }
    }

    /// `for NAME in <source> [if <filter>]` — the clause after a
    /// comprehension's head expression (unreleased).
    ///
    /// The source is parsed at `or_expr`, NOT at `expr`: a trailing `if` here
    /// is the comprehension's FILTER, and the conditional-expression level
    /// would swallow it and then demand an `else`.
    fn comp_clause(&mut self) -> Result<(String, Expr, Option<Expr>), Diag> {
        self.eat(&Tok::For)?;
        let var = match self.bump() {
            Tok::Ident(n) => n,
            _ => return Err(self.unexpected(&Tok::Ident("loop variable".into()))),
        };
        self.eat(&Tok::In)?;
        if matches!(self.peek(), Tok::Ident(n) if n == "range") && *self.peek2() == Tok::LParen {
            return Err(self.perr(
                self.pos().line,
                self.pos().col,
                "a comprehension cannot iterate over range(...): its length is not part of any type, so the result would have no type; iterate an array, a dict or a string",
            ));
        }
        let iter = self.or_expr()?;
        let cond = if *self.peek() == Tok::If {
            self.bump(); // 'if'
            Some(self.expr()?)
        } else {
            None
        };
        if *self.peek() == Tok::For {
            return Err(self.perr(
                self.pos().line,
                self.pos().col,
                "a comprehension takes one 'for' clause (nest one comprehension inside another instead)",
            ));
        }
        Ok((var, iter, cond))
    }

    /// `lambda x, y: expr` / `lambda (x: int, y: int) -> int: expr`
    /// (unreleased, language-gaps C2). The bare Python spelling takes its
    /// parameter types from the expected `closure(...) -> ...` type; the
    /// parenthesised form may spell them itself and can stand alone.
    fn lambda_expr(&mut self, pos: Pos) -> Result<Expr, Diag> {
        let mut params: Vec<LambdaParam> = Vec::new();
        let mut ret: Option<Type> = None;
        if *self.peek() == Tok::LParen {
            self.bump(); // '('
            if *self.peek() != Tok::RParen {
                loop {
                    let ppos = self.pos();
                    let name = match self.bump() {
                        Tok::Ident(n) => n,
                        _ => return Err(self.unexpected(&Tok::Ident("lambda parameter".into()))),
                    };
                    let ty = if *self.peek() == Tok::Colon {
                        self.bump();
                        Some(self.ty()?)
                    } else {
                        None
                    };
                    params.push(LambdaParam { name, ty, pos: ppos });
                    match self.peek() {
                        Tok::Comma => {
                            self.bump();
                            if *self.peek() == Tok::RParen {
                                break;
                            }
                        }
                        Tok::RParen => break,
                        _ => return Err(self.unexpected(&Tok::RParen)),
                    }
                }
            }
            self.eat(&Tok::RParen)?;
            if *self.peek() == Tok::Arrow {
                self.bump();
                ret = Some(self.ty()?);
            }
        } else if *self.peek() != Tok::Colon {
            loop {
                let ppos = self.pos();
                let name = match self.bump() {
                    Tok::Ident(n) => n,
                    _ => return Err(self.unexpected(&Tok::Ident("lambda parameter".into()))),
                };
                params.push(LambdaParam { name, ty: None, pos: ppos });
                if *self.peek() == Tok::Comma {
                    self.bump();
                    continue;
                }
                break;
            }
        }
        self.eat(&Tok::Colon)?;
        let body = self.expr()?;
        Ok(Expr::Lambda { params, ret, body: Box::new(body), pos })
    }
}




/// may this token start the operand of the prefix `ref`? (unreleased,
/// language-gaps A1)
///
/// The test is "can this follow a variable named `ref`?". A name or a
/// literal cannot, so there the word is the operator. `as` and `is` are the
/// two exceptions among names: they are identifier-led operators, so
/// `ref as int` and `ref is None` keep reading a variable called `ref`
/// (everything else that can follow an operand — `=`, `(`, `[`, `.`, an
/// operator, `in`, `not in` — is not a name and is not listed here).
fn ref_operand(t: &Tok) -> bool {
    match t {
        Tok::Ident(n) => n != "as" && n != "is",
        Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::True | Tok::False | Tok::None | Tok::FStr(_) | Tok::LBrace => true,
        _ => false,
    }
}

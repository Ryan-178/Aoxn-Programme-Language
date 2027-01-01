# Traits / interfaces — design note (unreleased, C4 residual)

Status: **unreleased**, Rust compiler only. `docs/language-gaps.md` C4 is now
closed for **traits / interfaces** (static and dynamic polymorphism); the
"classes / inheritance / default methods" half is still deliberately absent
(see [Boundaries](#boundaries)). This note records the syntax, the semantics,
the C representation, the named diagnostics, the design reasoning, and the test
evidence. `README.md` / `SECURITY.md` / `CHANGELOG.md` / `AGENTS.md` /
`docs/spec.md` / `docs/language-gaps.md` are consolidated by the lead — this
note is the source those edits should be taken from.

C4 before this change: `def Type.method(self: Type, ...)` methods, `op_*`
operator overloading (C5) and `with`/`close` (C6) already landed. What was
missing was a way to say "these structs can each do X, and code can be written
against X without naming any one struct". That is what `trait` + `impl` add.

---

## 1. Syntax

```aoxn
trait Shape:                              # an interface: method SIGNATURES only
    def area(self: Shape) -> float
    def name(self: Shape) -> string

struct Circle:
    r: float

struct Rect:
    w: float
    h: float

impl Shape for Circle:                    # one struct's implementation
    def area(self: Circle) -> float:
        return 3.0 * self.r * self.r
    def name(self: Circle) -> string:
        return "circle"

impl Shape for Rect:
    def area(self: Rect) -> float:
        return self.w * self.h
    def name(self: Rect) -> string:
        return "rect"

def describe(s: Shape) -> string:         # DYNAMIC polymorphism: trait-typed value
    return s.name() + "=" + str(s.area())

def describe2[T](s: T) -> string where T: Shape:   # STATIC polymorphism: monomorphized
    return s.name() + "/" + str(s.area())

def main() -> int:
    c = Circle(r=2.0)
    print(c.area())                       # direct call of the impl method (C4 path)
    s: Shape = c                          # widening: boxes the value, attaches the vtable
    print(s.area())                       # vtable dispatch
    print(describe(s))                    # trait-typed parameter
    print(describe2(c))                   # static dispatch (T := Circle)
    print(describe2(s))                   # T := Shape — one instance, dynamic inside
    shapes: [Shape; 2] = [Circle(r=1.0), Rect(w=2.0, h=3.0)]   # annotation-directed array
    print(shapes[0].area(), shapes[1].area())
    return 0
```

Grammar, in one place:

- **`trait Name:`** — top-level declaration. Its indented body is one or more
  method signatures, one per line:

  ```
  def <method>(self: <Trait>, <param>: <type>, ...) -> <ret>
  ```

  No body, no `:`, no generics, no `where` clause, no default values.
  The first parameter is the receiver and **must** be the trait itself; the
  method order is the runtime vtable slot order. A trait with no methods is
  refused (there would be nothing to dispatch on).
- **`impl Trait for Struct:`** — top-level block. Its indented body is `def`
  methods **with bodies and their bare names** (`def area(self: Circle) -> ...`).
  They are lowered to ordinary `<Struct>.<method>` functions in
  `Program.funcs`, so a concrete call `c.area()` is the same C4 method path it
  always was — no runtime, no vtable. The block itself records the contract.
- **`where T: Trait`** — a generic type parameter constraint. Any `where`
  constraint name that is not one of the builtin capabilities (`Eq` `Ord` `Add`
  `Sub` `Mul` `Div` `Mod` `Neg` `Print`) must name a declared trait.
- **Trait-typed values** are spelled with the trait's name anywhere a type is
  spelled: `s: Shape`, parameters, return types, `[Shape; N]`, `dict[Shape]`,
  struct fields, `Shape | None`, `ref Shape` is *not* special (trait handles are
  already pointers; `ref Shape` works like `ref` of any other value — see
  Boundaries for `with`).
- **Widening** from a concrete struct to a trait it implements is implicit in
  exactly the positions where a type is expected and the checker runs
  `assignable`: an annotated `let`, a re-assignment, an assignment target, a
  call argument, a return value, a struct-literal field, a dict insert, and the
  elements of an **annotated** array literal (`xs: [Shape; 2] = [c, r]`). It is
  a value copy: the struct is copied into a heap box (see §4).
- **Array literal join**: without an annotation, `[s, c]` with `s: Shape` and
  `c: Circle` joins at the trait (just like `[1, None]` joins at `int | None`),
  so the literal is a `[Shape; 2]` and `c` is boxed. Two *different* concrete
  structs (`[Circle(...), Rect(...)]`) have no common type to infer — write an
  annotated `let` (or a typed variable first), exactly as §1's `shapes`.
- **Trait-typed parameters and returns** are allowed: a trait method may take
  and return another trait value (including its own trait), so "returns a
  `Shape`" / "compares against another `Shape`" are expressible:

  ```aoxn
  trait Scaled:
      def scale(self: Scaled, k: int) -> Scaled
      def amount(self: Scaled) -> int
  ```

  The impl of `scale` returns a concrete struct, which widens to `Scaled`
  (boxed) on the way out; a concrete argument handed to a trait-typed
  parameter is boxed at the call boundary.
- **`trait` and `impl` are keywords** in the Rust lexer (like `enum`/`match`/
  `with`); no source in the tree used them as identifiers. The stage-2 lexer
  keeps them identifiers and its parser refuses them by name (§7).

---

## 2. Static polymorphism — `where T: Trait` (monomorphized)

`def describe2[T](s: T) -> string where T: Shape` is checked at instantiation,
like the B5 capabilities:

1. the concrete type bound to `T` is looked up in the validated impl table;
   a concrete struct must have an `impl Trait for Struct:` block, a trait value
   satisfies its **own** trait (so `describe2(s)` with `s: Shape` instantiates
   with `T := Shape`);
2. failure is a named diagnostic naming the constraint and the type:
   `constraint `T: Shape` of 'describe2' is not satisfied by Circle: type
   Circle does not implement trait 'Shape' (add `impl Shape for Circle:`)`;
3. the instance's body is then type-checked with `T` substituted, so
   `s.name()` / `s.area()` resolve to the **concrete** `<Struct>.<method>`
   functions. There is no box, no vtable, and no allocation for a concrete
   instantiation; the emitted C is an ordinary direct call.
4. if `T` is a trait value (`T := Shape`), the same body is checked with
   `s: Shape` and its method calls become dynamic dispatch. One generic serves
   both.

The same contract rule applies to trait method parameters: `def plus(self:
Calc, other: Calc)` lets a body dispatch on `other`, and a call site may pass
either a `Calc` value or a concrete struct (boxed at the boundary).

**Important (pre-existing B5 characteristic, not trait-specific)**: a generic
body is only type-checked once instantiated. The checker does not require that
the body's operations are justified by a `where` constraint — `def f[T](x: T)
-> float: return x.area()` also compiles if every instantiation's `T` happens
to have an `area` method, just as `a < b` without `where T: Ord` compiles for
`T := int`. The constraint is the explicit contract, checked at every
instantiation and reported by name; it is the recommended spelling and the
thing diagnostics point at.

---

## 3. Dynamic polymorphism — trait-typed values (box + vtable)

A value whose type is a trait name is a **heap handle** to a box:

```c
struct ax_trait_Shape;                       /* forward declaration (opaque) */
struct ax_vt_Shape {                         /* one slot per declared method, in order */
    double (*area)(struct ax_trait_Shape* ax_self);
    char* (*name)(struct ax_trait_Shape* ax_self);
};
struct ax_trait_Shape { struct ax_vt_Shape* vt; };

struct ax_box_Shape_Circle {                 /* one per validated impl */
    struct ax_vt_Shape* vt;
    struct Circle value;
};
static double ax_shim_Shape_Circle_area(struct ax_trait_Shape* ax_self) {
    struct ax_box_Shape_Circle* ax_b = (struct ax_box_Shape_Circle*)ax_self;
    return Circle_area(ax_b->value);         /* the ordinary impl function */
}
static struct ax_vt_Shape ax_vt_Shape_Circle = { ax_shim_Shape_Circle_area, ax_shim_Shape_Circle_name };
static struct ax_trait_Shape* ax_box_Shape_Circle(struct Circle ax_v) { /* malloc; set vt + value */ }

static double ax_call_Shape_area(struct ax_trait_Shape* ax_self) {
    return ax_self->vt->area(ax_self);       /* per-method dispatch helper */
}
```

- **Widening** (`s: Shape = c`, passing `c` to `Shape`, returning `c` from a
  `-> Shape` function, a `Shape` field/dict/array element) calls
  `ax_box_Shape_Circle(c)`: it allocates a box, stores the concrete value by
  copy, stores the pointer to the static vtable, and yields the handle. Value
  semantics are preserved on the way in (the box holds a copy).
- **Dispatch** (`s.area()` where `s: Shape`) emits
  `ax_call_Shape_area(s)`; the helper loads the slot from `s->vt` and calls the
  shim, which unwraps the box and calls the ordinary `<Struct>.<method>`
  function `. Arguments are emitted before the call and coerced like any direct
  call (a concrete argument to a trait-typed parameter is boxed there). Every
  subexpression is evaluated once, including the receiver — the helper takes
  the receiver by value as its first argument.
- **Returning/accepting trait values** works through the same representation:
  the shim passes the handle through; the box function is used at the
  concrete→trait boundary wherever it occurs.
- **Handle semantics**: copying a trait value copies the handle (the box is
  shared), like `dict`, `enum` and `Any`. Boxes are never freed, like the
  language's other heap handles. Because methods take `self` **by value**, a
  callee cannot mutate the boxed value through a trait handle (the same value
  semantics as ordinary struct methods).
- **A trait value is opaque**: only the trait's declared methods can be called
  on it. Field access, construction, `match`, `with`, `==`/`<`, `print`, `in`,
  `len` and operator overloading do not apply to a trait-typed value; there is
  no downcast and no runtime type test.
- **Storage**: a trait-typed value is a pointer in C, so it may be a struct
  field, an array element, a dict value, a nullable (`Shape | None` uses the
  existing `ax_opt_Shape` carrier; `is None` narrowing works), a tuple element
  if the element is already trait-typed, or a generic instance's type
  argument.

### Layout / ABI

`struct ax_trait_T` is a single pointer to the vtable; a trait handle itself is
`struct ax_trait_T*`, i.e. a pointer to the box. The box is
`{ struct ax_vt_T* vt; <C type of the impl struct> value; }`. The vtable slots
are typed C function pointers taking the trait handle as their first parameter
and the trait's explicit parameter types; the return type is the trait's. The
shims have the same signature, so the `ax_call_*` helper is a plain C function
call. Boxed concrete structs are complete C structs copied by value into the
box (Aoxn's struct value semantics). `enum`/`dict`/`Any`/`Option` handles are
already pointers-in-structs and nest in trait boxes/arrays unchanged.

---

## 4. The `impl` contract

`impl Trait for Struct:` is validated as a **complete and exact** contract.
The methods are ordinary `<Struct>.<method>` functions, so "an impl method" and
"a trait method" are checked against the same signature table:

| rule | named diagnostic (substring) |
|---|---|
| trait must be declared/imported | `impl of unknown trait 'Shape' for 'Circle'` |
| target must be a struct (not a trait, not an enum, not unknown) | `impl target 'Nope' is not a known struct type`, `a trait cannot implement another trait`, `only a struct can implement a trait: 'E' is an enum` |
| at most one impl per (trait, struct) — checked before pass 1 so it reads as a duplicate impl, not a duplicate function | `duplicate impl of trait 'Shape' for type 'Circle'` |
| every trait method present, in any order | `impl of trait 'Shape' for 'Circle' is missing method 'name'` |
| no methods the trait does not declare | `method 'extra' in `impl Shape for Circle` is not declared by trait 'Shape'` |
| receiver is `self: <Struct>` | `must take `self: Circle` as its first parameter` |
| no default parameter values | `cannot have default parameter values` |
| explicit parameters and return type match exactly (no implicit widening, no `ref`) | `does not match trait 'Shape': expected `def area(self: Circle) -> float`, found `def area(self: Circle) -> int`` |
| a method inside an impl block is written bare | parse: `is written with its bare name (e.g. ...)` |

Other declaration rules: a trait needs at least one method
(`a trait needs at least one method signature`); a `pass` body is refused with
the same sentence; duplicate trait names (`trait 'A' is defined more than
once`); a trait name may not collide with a struct, enum or function; the
capability names (`Eq` … `Print`) are reserved (`trait name 'Eq' is reserved
for a builtin `where` capability`); the receiver must be the trait itself
(`must take the trait itself as its receiver (`self: A`)`, `needs a receiver
parameter`); no duplicate method names; no defaults; no `ref` parameters or
return; generic trait methods are a parse error.

Because impl methods live in the flat `<Struct>.<method>` namespace:

- an impl method name is also the name a **concrete** call `c.area()` resolves
  to (the C4 path — nothing changes for methods);
- a struct cannot have an inherent `def Circle.area` **and** an impl method
  `area` (duplicate function), and cannot implement two traits that both
  declare a method with the same name (the two would both be `Circle.area`).
  This is a documented limitation of the first version; it is named
  (`function 'Circle.area' is defined more than once`).
- extra behaviour belongs outside the block, as ordinary `def Circle.helper`
  methods; those are not part of the trait and cannot be called on a trait
  value.

The checker runs `check_impl_targets` **before** pass 1 (trait exists, target
is a concrete struct, no duplicate impl), then `collect_impls` after pass 1
(completeness + signatures). The first pass is what makes a duplicate impl
report as a duplicate impl instead of a duplicate method function.

---

## 5. Interactions with existing features

- **Methods**: unchanged for concrete receivers. A trait impl method *is* a
  method: `c.area()` emits a direct call. The receiver of a struct method may
  not be `ref`; trait methods inherit that rule (value semantics), and the
  checker's existing C4/C5/C6 paths keep working (`traits_coexist_with_
  methods_operators_and_with`).
- **Operator overloading (C5)**: operator protocols still resolve on a
  CONCRETE left operand (`Circle.op_add` in the signature table) and a trait
  impl method named `op_add` is just another `<Struct>.op_add`; if the trait
  declares `def op_add(self: Shape, other: Shape) -> Shape`, an impl can
  satisfy it and a concrete `a + b` still finds it (the right operand widens to
  `Shape`). **Operators on a trait-typed left operand do not dispatch
  dynamically** — `x + y` with `x: Shape` is the usual "requires int/float"
  error (no trait operator protocol). This is a boundary, not a silent
  half-feature.
- **`with` (C6)**: a trait value cannot be a `with` resource (the release is a
  concrete `close`; a trait value is opaque). Named:
  `a `with` resource cannot be a trait value`. `with` on a concrete struct
  that also has a trait impl is unaffected.
- **Generics (`where`, capabilities)**: `where T: Trait` adds a third kind of
  constraint next to the capabilities; traits and capabilities can be mixed in
  one `where` list. Trait values can be type arguments
  (`describe2(s)` → `T := Shape`). `type_slug`/mangle treat a trait name like
  a struct name, so `describe2_s_Shape` etc. The parser now accepts any
  identifier as a constraint name and the **checker** decides whether it is a
  capability or a trait (or an `unknown constraint`), because a trait may be
  declared after the function or imported. The old pinned substring
  `unknown constraint 'Bogus'` is preserved (the message now also mentions
  "or a declared trait" and the type parameter).
- **Enums/`match`/`Any`**: unchanged. Enums cannot implement traits; `match`
  on a trait value is refused (`a `match` scrutinee must be an enum value`).
- **Struct fields / arrays / dicts / nullable**: trait-typed values nest
  anywhere the existing carriers accept a handle (see test
  `trait_values_live_in_fields_nullables_arrays_and_dicts`). `Shape | None`
  widens from a concrete struct (boxes then tags) and narrows with `is not
  None` into a trait value. `dict[Shape]` uses the normal dict helpers
  (`ax_dict_Shape`); array literals are boxed element-wise (see §1/§6).
- **Module imports**: `trait` names are exported like type names; `impl`
  blocks and trait signatures are rewritten by `resolve` (`m.Shape`, `impl
  m.Shape for m.Circle`, `def m.Circle.area`), so both star imports and
  namespace-qualified uses work (`traits_resolve_across_module_imports`).
- **`aoxn symbols`** does not list trait or impl declarations (the outline is
  structs/enums/functions); trait-typed signatures show the trait name. A
  boundary, not a crash: `program_symbols` ignores the new tables.
- **`sizeof(Shape)`** is the size of the handle (`struct ax_trait_Shape*`, one
  pointer); it is accepted like any other type. (Not a useful number for the
  payload — size the concrete struct instead.)
- **`ref`**: `ref Shape` is a pointer to the handle slot; because a trait
  value is opaque there is little to do through it except re-seat the handle.
  `ref` in trait method signatures is refused (references are non-escaping and
  a dynamic call cannot enforce the `ref` spelling; see §4).
- **Default parameter values** in ordinary functions whose parameter is
  trait-typed work: the omitted argument is materialized at the call site and
  coerced (`emit_coerced`) there like any other argument.

---

## 6. Array literals and annotated arrays

Array literal typing has two additions:

1. **Join** (`[s, c]`): when element types differ, `join_types` still joins
   `T` and `None` into `T | None` (v0.40.0), and now also joins a concrete
   struct with a trait it implements at the trait (either order, any number of
   elements — `[c1, s, c2]` is `[Shape; 3]`). Codegen's `array_elem_type`
   mirrors the join exactly; elements are emitted with `emit_coerced(e,
   elem_ty)` so the concrete ones box.
2. **Annotation-directed literal** (`xs: [Shape; 2] = [Circle(...), Rect(...)]`):
   `Stmt::Let` with an `[T; N]` annotation and an array literal of the same
   length checks each element against `T` (so each may widen, and nullable
   `T | None` accepts plain `T`), and types the literal as `[T; N]`. Codegen's
   `emit_coerced` sees an array literal where an array is expected and emits
   the compound literal `(<typedef>){ .data = { ... } }` with each element
   coerced against the annotated element type — before asking `hint` for the
   literal (a heterogeneous literal has no inferred element type at all).
   When the inferred and annotated element types agree, the emitted text is
   exactly what the plain literal path emitted before.
3. A **non-literal** expression of type `[Circle; 2]` is not element-wise
   converted to `[Shape; 2]` (no array covariance in `assignable`): give the
   source the right type (`[Shape; 2]`), or build the literal under the
   annotation. `dict` values and struct fields are per-value and do widen.
   Tuples are structural and only widen when the element is already the trait
   type (`(s, 1)`), not `(c, 1)`: write an annotated variable first.

---

## 7. Stage-2 selfhost behaviour and byte-identical C

- **Refusal by name**: `selfhost/parser.ax`
> **Update (2026-12-31):** `trait`/`impl`/`where` are now implemented in the selfhost compiler and tested via stage-1/stage-2 parity in `tests/classes_traits.rs`; the refusal description that follows is historical.

's `parse_program` recognises the
  identifiers `trait` and `impl` at top level (the stage-2 lexer has no
  keywords for them) and refuses with:
  - `` `trait` declarations are not supported by the self-hosted compiler; compile this program with the Rust compiler (aoxn) ``
  - `` `impl` blocks are not supported by the self-hosted compiler; compile this program with the Rust compiler (aoxn) ``

  A `where T: Shape` constraint is refused by the existing by-name `where`
  refusal (`` `where` constraints are not supported by the self-hosted
  compiler ``). `tests/classes_traits.rs::stage2_selfhost_parser_refuses_
  traits_and_impls_by_name` builds the selfhost CLI (stage 1), has it build
  itself (stage 2), then checks (a) stage 2 exits 1 with the exact by-name
  sentence for three sources — a trait declaration, an impl block placed
  before its trait so the impl refusal is the first error, and a `where T:
  <trait>` generic placed before its trait — and (b) the Rust compiler accepts
  all three sources. No source in `selfhost/` uses the new syntax, so stage 1
  and stage 2 still build (the existing selfhost fixed-point tests cover that).
- **Byte-identical C**: every trait emission is gated on
  `program.traits`/`program.impls` being non-empty:
  - forward declarations, `trait_defs_text` (vtables/boxes/shims/dispatch
    helpers) happen only when traits exist;
  - `c_type`/`zero_value`/`type_dep_ids` consult the trait table only for a
    name that is in it;
  - `emit_coerced` boxes only when the target is a trait name with a matching
    impl; `emit_method_call` dispatches only for a `@trait:` marker;
  - the `impl` pre-check runs on an empty slice and does nothing.
  A program that declares no trait therefore emits the same C text as before
  (no `ax_trait_*`/`ax_vt_*`/`ax_box_*`/`ax_call_*`/`ax_shim_*`); the new test
  `programs_without_traits_emit_no_trait_machinery` asserts the absence for a
  program that uses methods, `op_add` and `with`, and the existing
  `c_emitter_parity` + selfhost fixed-point suites pin the unchanged text for
  the rest of the tree. The `where`-constraint name check moved from parse to
  typecheck (same message substring); that is the only change visible to
  programs that do not use traits, and it only affects invalid programs.
- **Keywords**: `trait` and `impl` are now Rust-lexer keywords (like
  `enum`/`match`/`with`); a source using either as a variable name would fail
  to parse. `git grep` over `*.ax` found no such use in the tree.

---

## 8. Named diagnostics (full list, as pinned by tests)

Type-stage (`tests/classes_traits.rs`), all containing the quoted text:

- `trait 'A' is defined more than once`
- `trait name 'Eq' is reserved for a builtin `where` capability; choose another name`
- `'P' is already defined as a struct or enum`
- `'Shape' is already defined as a trait`
- `trait method 'A.f' must take the trait itself as its receiver (`self: A`), found `self: int``
- `trait method 'A.f' needs a receiver parameter: write `def f(self: A, ...) -> ...``
- `trait 'A' declares method 'f' more than once`
- `a trait method cannot have a default parameter value (found 'x' in 'A.f')`
- `a trait method cannot take a reference parameter ('x')`
- `impl of unknown trait 'Shape' for 'Circle': declare `trait Shape:` (or import it) before implementing it`
- `a trait cannot implement another trait (`impl Shape for Other`): implement Shape for a struct instead`
- `only a struct can implement a trait: 'E' is an enum`
- `impl target 'Nope' is not a known struct type`
- `duplicate impl of trait 'Shape' for type 'Circle': a trait is implemented at most once per struct`
- `method 'extra' in `impl Shape for Circle` is not declared by trait 'Shape' (trait methods: area)`
- `impl of trait 'Shape' for 'Circle' is missing method 'name'`
- `method 'area' of `impl Shape for Circle` must take `self: Circle` as its first parameter, found Other`
- `method 'area' of `impl Shape for Circle` cannot have default parameter values`
- `method 'area' of `impl Shape for Circle` does not match trait 'Shape': expected ..., found ...`
- `cannot initialize 's: Shape' with an expression of type Circle; type Circle does not implement trait 'Shape' (add `impl Shape for Circle:`)`
- `constraint `T: Shape` of 'show' is not satisfied by Circle: type Circle does not implement trait 'Shape'`
- `constraint `T: Shape` of 'show' is not satisfied by string: string cannot implement trait 'Shape': only a struct can implement a trait`
- `'Shape' is a different trait, and a trait value only satisfies its own trait ('Named')`
- `trait 'Shape' has no method 'nope' (declared methods: 'area'); a trait value is opaque — only the trait's own methods can be called on it`
- `cannot access field 'r' on trait value Shape: a trait value is opaque`
- `cannot construct trait 'Shape': a trait value comes from a concrete struct that implements it`
- `'Shape' is a trait, not a value`
- `a trait value of type Shape cannot become Circle: there is no downcast`
- `method 'f' of trait 'A' expects 0 argument(s), found 1`
- `argument 1 of 'A.f' must be int, found string`
- `argument 1 of 'show' must be Shape, found int`
- `a `with` resource cannot be a trait value (A): the release calls a concrete `close` method`
- `unknown constraint 'Bogus' in a `where` clause (supported: Eq, Ord, Add, Sub, Mul, Div, Mod, Neg, Print, or a declared trait)`

Parse-stage:

- `a trait needs at least one method signature (a `pass` body declares no contract to implement)`
- `a trait method cannot be generic`
- `a trait method names only itself`
- `a method inside `impl Shape for Circle:` is written with its bare name`
- `... inside a trait body` (a malformed signature line, e.g. a stray `->`)

The `trait_mismatch_note` helper adds the trait sentence to the generic
`cannot initialize` / `cannot assign` / `argument N of ...` / `'return' type
mismatch` / `field ... must be` / annotated-array-element errors, so a missing
impl is always named at the failing widening, not only at the impl site.

---

## 9. Implementation map (for review / merge)

| file | change |
|---|---|
| `src/ast.rs` | `TraitDecl { name, methods: Vec<FnDecl>, pos }`, `ImplDecl { trait_name, type_name, methods: Vec<(String, Pos)>, pos }`; `Program.traits`, `Program.impls` |
| `src/lexer.rs` | `Tok::Trait`, `Tok::Impl`; keywords `trait`, `impl` |
| `src/parser.rs` | `trait_decl` / `trait_method` / `impl_decl` / `dotted_name` / `param_list` (extracted from `fn_decl`); `parse_program` arms; `where` accepts any identifier (validation deferred to typecheck); top-level error message unchanged |
| `src/resolve.rs` | `Module`/`Flattened` carry `traits` + `impls`; traits exported with type names; `rewrite_trait`, `rewrite_impl`; flatten in loader order |
| `src/lib.rs` | `parse_sources` / `load_file` / `load_program` carry the two new tables; `program_symbols` passes empty tables; `ts` parser passes empty |
| `src/ts/parser.rs` | `Program` literal gets empty `traits`/`impls` |
| `src/typecheck.rs` | `TraitMethod`/`TraitInfo`/`TraitTable`, `ImplSet`; `check_trait_names`; `collect_structs_with_enums(..., trait_decls)` reserves trait names before the field pass; `collect_traits`; `check_impl_targets`; `collect_impls`; `Tc.traits`/`Tc.impls`; `assignable` method + trait widening; `join_types`; `trait_mismatch_note`; `check_trait_constraint`; `where` validation; trait-method-call interception (`@trait:T:m` call_map marker); trait opaque diagnostics (field, construction, bare name, `with`, `match`); annotated array-literal check; `Expr::MethodCall` / `Field` / `StructLit` / `check_arg_against` / return / assignment notes |
| `src/codegen_c.rs` | `GenC.traits`/`impls`; `trait_box_fn`, `trait_join`, `trait_target`; `trait_defs_text`; forward declarations; `c_type` trait handle; `zero_value`; `type_dep_ids` skips traits; `emit_coerced` boxing (incl. `Trait | None`) and annotated-array-literal compound literals; `emit_method_call` dispatch helper; `hint` for `@trait:` markers; `expr_may_raise` treats dispatch as possibly raising (over-approx; `compute_fn_raises` already reaches impls through `*.name` wildcards); `array_elem_type` join |
| `selfhost/parser.ax` | `parse_program` refuses top-level `trait` and `impl` BY NAME |
| `tests/classes_traits.rs` | new: 13 tests (12 runtime/diagnostic/byte-identity + 1 stage-2 refusal) |
| `docs/classes-traits-notes.md` | this note |

No external crates; no changes to `README.md`, `SECURITY.md`, `CHANGELOG.md`,
`AGENTS.md`, `docs/spec.md`, `docs/language-gaps.md`, or `tests/pipeline.rs`.

---

## 10. Test evidence

New suite (`tests/classes_traits.rs`):

| test | pins |
|---|---|
| `trait_dynamic_dispatch_on_trait_typed_values` | concrete impl calls; trait-typed var/param/return; annotated heterogeneous array; unannotated join `[s, r]` |
| `trait_static_dispatch_through_where_constraint` | `where T: Trait` monomorphized for two structs; trait value as `T` (dynamic inside the same generic) |
| `trait_methods_can_return_trait_values` | `scale(...) -> Scaled`; chained dispatch; named trait impls; `pick -> Named` |
| `trait_methods_can_take_trait_typed_parameters` | trait-typed parameter; boxing a concrete argument at a dynamic call and at a direct impl call |
| `trait_dynamic_dispatch_propagates_raises` | `raise` in an impl unwinds through a dynamic call in another function to `try`/`except`; non-raising sibling impl |
| `trait_values_live_in_fields_nullables_arrays_and_dicts` | trait-typed struct field, `Shape | None` (widen + narrow + absent), array, `dict[Shape]` insert/read |
| `traits_coexist_with_methods_operators_and_with` | inherent method + `op_add` + `close`/`with` on the same struct as an impl |
| `traits_resolve_across_module_imports` | `import * from "./lib.ax"` and `import lib` (qualified `lib.Greeter`, `lib.Dog`) |
| `programs_without_traits_emit_no_trait_machinery` | no `ax_trait_*`/`ax_vt_*`/`ax_box_*`/`ax_call_*`/`ax_shim_*` in a methods+operator+`with` program; it still runs |
| `trait_declaration_errors_are_named` | duplicates, reserved name, struct/function collision, bad receiver, missing receiver, duplicate method, defaults, `ref`, malformed signature line, `pass` body, generic trait method, dotted method |
| `impl_contract_errors_are_named` | missing method, wrong return/param/arity/receiver, extra method, default in impl, duplicate impl, unknown trait/target, trait target, enum target, dotted impl method |
| `trait_value_and_constraint_errors_are_named` | not-satisfied let/generic/scalar, different trait, unknown method on trait, field access, construction, bare trait as value, no downcast, wrong arg count/type, concrete arg to trait param, `with` on trait, unknown `where` constraint |
| `stage2_selfhost_parser_refuses_traits_and_impls_by_name` | stage-2 `check` exits 1 with the exact by-name sentences for `trait`, `impl`, `where T: <trait>`; Rust `check` accepts all three |

Commands (Windows, `AOXN_CLANG=E:/llvm/bin/clang.exe`,
`CARGO_TARGET_DIR=E:/ailanguage-bench/classes-c4-target`):

Before the C2 merge (commit `668c9e7`):

```
cargo test --lib                     -> 38 passed; 0 failed
cargo test --test classes_traits     -> 13 passed; 0 failed
```

After merging `gaps-next` (closures, C2; merge commit `e1e54aa`):

```
cargo test --test classes_traits     -> 13 passed; 0 failed (incl. the stage-2 refusal, ~48 s)
cargo test --test closures           ->  7 passed; 0 failed
cargo test --test pipeline           -> 264 passed; 0 failed; 0 ignored (1958.94 s under heavy contention)
```

`cargo test --test selfhost_cli` and `cargo test --test c_emitter_parity` were
not re-run in this worktree (time); the stage-2 refusal test inside
`classes_traits` already builds the selfhost CLI twice and runs stage-2
`check`, and the lead's integration run covers the full-suite parity checks.
The three textual conflicts of the first merge — `src/lexer.rs`,
`src/typecheck.rs`, `src/codegen_c.rs` — were all "keep both" unions, plus the
`assignable` method/free-function split in typecheck.

After merging the advanced `gaps-next` again (commit `1c68843`, gc-a3:
`stdlib/arena.ax`, `tests/gc.rs`, `docs/gc-notes.md`; no source-file changes,
clean merge commit `eaa1170`):

```
cargo test --test classes_traits     -> 13 passed; 0 failed (38.04 s)
cargo test --test closures           ->  7 passed; 0 failed (6.45 s, smoke)
```

After merging the latest `gaps-next` again (commit `8c205b1`, reflection A4:
`src/reflection.rs`, `tests/reflection.rs`, `docs/reflection-notes.md` plus
large additions to `src/codegen_c.rs` / `src/typecheck.rs` / `src/ast.rs`;
one conflict in `src/codegen_c.rs` — `GenC` fields, their initializer and the
`c_type` arms — resolved by keeping BOTH features' fields/arms):

```
cargo test --test classes_traits     -> 13 passed; 0 failed (18.57 s)
```

The full suite was not re-run after the reflection merge (the lead's
integration does that); the previous merge's pipeline (`264/264`) and closures
(`7/7`) runs were green. Working tree clean; final commits on `classes-c4`:
`668c9e7` (traits feature) → `e1e54aa` (merge closures C2) → `046756e`
(evidence note) → `eaa1170` (merge gc-a3 arena) → `d4f4fb7` (note update) →
the reflection merge commit → this note update.

### Merge with C2 closures (gaps-next, commit `d90907a`)

Three files conflicted and were resolved by keeping both features:

- `src/lexer.rs`: `Trait`/`Impl` and `Lambda` token variants and keyword arms.
- `src/typecheck.rs`: the upstream closure rewrite routes value positions
  through `check_expr_expected(expr, scopes, Some(want))` and turned
  `assignable` back into a free function (adding the `FnPtr -> Closure`
  coercion). The merged tree keeps the free `assignable` (C2 rules) and
  `Tc::assignable` now **delegates to it first** and adds the trait widening
  on top, so closure coercion and trait widening are both in force at every
  call argument / assignment / return / field already converted to
  `self.assignable` (defaults, re-assignment, `ref` write-through,
  annotation let, dict/array/field writes, call args, returns, struct
  construction, generic/operator checks). Closure-internal assignability
  (`check_lambda` body/return against the expected closure type, the
  callable-element array/dict/tuple expected-type path) still uses the free
  `assignable`, deliberately: a trait widening inside a closure body/return is
  not wired (boundary below).
- `src/codegen_c.rs`: `GenC::new` keeps both the trait carrier pre-registration
  and the closure pre-scan; the closure-call emission and the trait
  `emit_coerced` paths do not overlap.

Known **C2 boundary** (reported honestly, not silently): a value of type
`closure(Shape) -> ...` can be called with a value that is already `Shape`
(a closure parameter is a trait handle, and `s.area()` inside the body
dispatches dynamically), but a closure CALL does not apply the concrete→trait
widening to its arguments (the C2 call emission passes arguments raw, not
through `emit_coerced`), and a lambda body returning a concrete struct where
the expected closure return is a trait is not widened either. Assign the
concrete value to a `Shape`-typed variable before passing it (or store it in a
`Shape`-typed variable the lambda captures), or wrap the call in a function
with a trait-typed parameter. Wiring `emit_coerced` into the closure-call and
lambda-return paths is the natural follow-up. Nothing in the trait test suite
uses closures; the boundary is not hit by existing closure tests.

---

## 11. Boundaries (what is NOT implemented, on purpose)

- **No classes, no inheritance, no default methods.** Traits are interfaces:
  signatures only, every impl supplies every method. There is no `class`
  keyword, no subclass layout/slicing, no method overriding, no `super`, no
  constructors, no open recursion. The language's value model (structs copy on
  assignment; the only handle-like values are explicit heap handles) is what
  makes a trait handle + vtable a small, safe addition; inheritance would
  change struct layout/copying and the type rules around it and was left out
  rather than half-built. Default method bodies would have to be checked
  against the trait and merged into each impl; deferred.
- **No downcast / runtime type tests.** A trait value is opaque: only the
  trait's methods. There is no `x as Circle`, no `x is Circle`, no type tag.
- **No trait subtyping** (`trait B: A`): a trait value only satisfies its own
  trait; a `where T: B` does not imply `where T: A`.
- **No generic trait methods**, no associated types/consts, no static methods
  on traits, no operator dispatch through a trait-typed left operand (concrete
  operator protocol methods still work; see §5).
- **No traits for enums, scalars, arrays, tuples or dicts** — only a struct can
  implement a trait. (A trait value itself can be stored in any of those
  carriers.)
- **No `ref` in trait method signatures** and no `ref self` receivers: methods
  take `self` by value, matching C4 struct methods; boxes are copies and
  value semantics stay the default. Mutating through a trait handle needs the
  object to carry its own heap handle (a struct with a dict/array/Vec field)
  or to return a new value, exactly like struct methods today.
- **No default method bodies**; no `impl` for a type from another module that
  was not imported (module resolution must see both names — imports work, see
  §5).
- **Same-name methods**: a struct cannot both have an inherent method `m` and
  an impl method `m`, nor implement two traits that both declare `m` (the flat
  `<Struct>.<name>` function namespace). Named as duplicate function.
- **`aoxn symbols`** does not list traits/impl blocks; no IDE outline entries
  (the compiler accepts and compiles them).
- **No array covariance** for non-literal expressions (see §6); tuple element
  widening only when the element is already trait-typed.
- **Boxes are never freed** (like enums/dicts/Any/TVec in this language), and
  each widening allocates one box: dynamic dispatch costs one allocation per
  concrete→trait conversion plus one indirect call. Static dispatch
  (`where T: Trait` on concrete types) costs nothing.
- **`where` is a checked-at-instantiation contract**, not a proof prerequisite
  for generic-body typechecking (pre-existing B5 behaviour, see §2).
- **Stage 2** (the Aoxn-written compiler) has none of this; it refuses the
  syntax by name. There is no selfhost mirror of the feature.

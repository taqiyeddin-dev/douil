# douil — Human DSL Design

Status: approved by the owner on 2027-01-01 after adversarial
security review; implemented locally the same day (Rust core and
Python binding, with the Section 12 tests). Not yet released.
The rule AST in `src/ast.rs` (`ast_version: 1`) and its canonical
JSON form remain the single official contract, exactly as settled in
`DESIGN.md` Section 5. The DSL is a second, human-facing syntax that
compiles to that AST and to nothing else.

## 1. Goals and non-goals

Goals:

- A rule author who is not writing Rust or Python can read, write,
  review, and diff a rule set as plain text.
- **1:1 compilation.** Every DSL construct maps to exactly one
  existing `Expr` variant, `Filter`, `Term`, or `ParamDef`. Every
  AST node reachable through the builders is reachable from the DSL,
  and the DSL can express nothing the AST cannot. There is no
  desugaring that invents nodes, and no constant folding: the AST
  produced is the AST written, so explanation, cost estimation, and
  rule diffing see identical structure from every surface.
- Parse errors a human can act on: line, column, and what was
  expected, in the style of the existing stable error codes.
- The same determinism contract as the rest of douil: parsing is a
  pure function of the input text.

Non-goals, inherited from the AST and not negotiable in the DSL:

- No loops, no I/O, no user-defined functions, no variables or
  assignment, no string operations, no general division. The DSL
  must not become a programming language; worst-case cost per
  candidate stays known at compile time.
- No schema definition. The DSL describes rules only; schemas keep
  their existing builder/JSON surfaces. (A schema DSL is a separate
  future decision, not implied by this one.)
- No new semantics. Missing-value policies, clamping inside
  normalization functions, term-order summation, and rejection
  reasons are defined by `DESIGN.md` and unchanged here.
- The existing bounds are preserved exactly and enforced by the
  existing validation, not re-implemented in the parser: at most 64
  terms, 512 expression nodes in total, expression depth 16,
  category sets of at most 1024 entries, finite constants, positive
  `saturate` scale and half-lives, ordered `clamp` bounds.

## 2. Worked example first

The `examples/products.rs` rule set in DSL form:

```text
dsl_version 1;

ruleset "product-ranking" version "2026-12-30.1" {
    param interests: category_set;
    param budget: number;

    filter "in-stock": stock > 0;

    term "relevance"      weight 0.5:  relevance;
    term "category-match" weight 0.25: category in $interests;
    term "rating"         weight 0.15: saturate(rating, 5);
    term "within-budget"  weight 0.1:  if price <= $budget then 1 else 0;
}
```

This compiles to exactly the `RuleSet` the builder calls in
`examples/products.rs` produce, node for node. Section 10 ports all
three examples.

Syntax choices visible here, each decided once for the whole design:

- **Names that are vocabulary** (rule set, version, filter, term)
  are double-quoted strings, because real names contain hyphens
  (`"in-stock"`, `"category-match"`) and version strings contain
  dots and dates. Quoting them avoids inventing an identifier
  alphabet that excludes the names users already have.
- **Fields are bare identifiers** (`stock`, `price`); **parameters
  are `$`-prefixed** (`$budget`). This makes field-vs-parameter
  resolution syntactic and total: the parser never guesses, a field
  and a parameter may share a name without shadowing, and a reader
  can see at a glance what varies per request. It mirrors the AST,
  where `Field` and `Param` are distinct nodes.
- **Category match is `field in $param`** and category equality is
  `field == "label"` (Section 5.4). Both read as what they mean and
  map to `CategoryMatch` / `CategoryEq` without new nodes.
- Statements end with `;`. Newlines are insignificant whitespace,
  so formatting is free and diffs stay minimal.

## 3. Lexical structure

### 3.1 Whitespace and comments

- Whitespace: space, tab, carriage return, newline. Insignificant
  everywhere except inside string literals.
- Comments: `//` to end of line. No block comments in v1: one
  comment form is enough, and line comments diff cleanly. `//`
  inside a string literal is not a comment.
- A UTF-8 byte order mark at the very start is accepted and
  ignored. Any other non-ASCII outside string literals and comments
  is a lexical error (identifiers are ASCII, see 3.3); inside
  strings and comments, arbitrary Unicode is allowed.

### 3.2 String literals

```text
"..."   with escapes  \"  \\  \n  \r  \t  \u{XXXXXX}
```

- Used for: rule set name, version, filter names, term names, and
  category labels in `==` / `!=`.
- No raw newlines inside a string; use `\n`. An unterminated string
  is an error pointing at the opening quote.
- `\u{...}` takes 1–6 hex digits and must denote a valid Unicode
  scalar value; surrogates and values above U+10FFFF are errors.
- Any other escape is an error. There is no single-quoted form.
- **Name/label safety.** Rule set names, versions, filter/term
  names, and category labels must not contain control characters
  (U+0000–U+001F, U+007F–U+009F), bidi controls/overrides
  (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069), or
  zero-width/format characters (U+200B–U+200D, U+FEFF except the
  leading BOM). These are `invalid_dsl`, whether written raw or via
  `\u{...}`. Rationale: names and labels are what humans review in
  diffs and what explanations print; invisible or direction-flipping
  characters are a spoofing vector (a term that *looks* like
  another), and NUL/control bytes poison logs and terminals.
  Comments may contain arbitrary Unicode except control characters
  other than tab; the same bidi/format rejection applies, since
  comments are review surface too.
- **No Unicode normalization.** Strings are compared as exact
  scalar sequences, matching schema dictionaries and canonical
  JSON. A category label written decomposed (e + combining acute)
  does not match a composed dictionary entry; that surfaces as the
  existing plan-compilation error, never a silent match. Authors
  should write NFC; the parser does not rewrite their text.

### 3.3 Identifiers

```text
ident = (ALPHA | "_") (ALPHA | DIGIT | "_")*
```

ASCII letters, digits, underscore; must not start with a digit.
Hyphens are **not** identifier characters: `in-stock` in expression
position is `in - stock`, which is why vocabulary names are quoted
strings and field names in examples use underscores. A schema field
whose name is not a valid identifier (contains a hyphen, a space,
non-ASCII, …) cannot be referenced from the DSL in v1; such rule
sets keep using the builder or JSON. This is a stated limitation,
not a silent one — see open question 1 for the proposed escape
hatch.

Keywords (reserved, cannot be field or parameter names):
`dsl_version`, `ruleset`, `version`, `param`, `filter`, `term`,
`weight`, `number`, `timestamp`, `category_set`, `in`, `if`,
`then`, `else`, `and`, `or`, `not`, `true`, `false`.

`true` and `false` are reserved but **not literals** (Section 5.5);
reserving them now keeps the door open and lets the parser produce a
targeted error instead of treating them as field names.

Built-in function names (`is_missing`, `abs`, `min`, `max`,
`clamp`, `saturate`, `log1p`, `decay`, `recency`) are **not**
reserved words: they are recognized only when immediately followed
by `(`. A field named `min` can still be referenced bare; `min(x)`
is always the function. This matches the builder helpers, where the
same names are ordinary functions.

### 3.4 Number literals

```text
number = DIGIT+ ("." DIGIT+)? ([eE] [+-]? DIGIT+)?
       | "." DIGIT+ ([eE] [+-]? DIGIT+)?
```

- Decimal only. No hex, no underscores, no `inf`/`nan` literals, no
  leading `+` (write the number; unary minus exists for negation).
  `1.` is not a number — write `1` or `1.0`. `.5` is accepted.
- A literal is at most 64 characters; longer is `invalid_dsl`.
  No valid `f64` needs more (17 significant digits round-trip;
  64 leaves generous room for exponent spelling), and the cap
  keeps conversion cost trivially bounded on hostile input.
- A literal is parsed to the nearest `f64`, correctly rounded
  (Section 8). A literal whose magnitude overflows `f64` (e.g.
  `1e999`) is a parse error, never infinity: constants must be
  finite, and the DSL fails at the literal instead of letting
  structural validation fail later with less context. Underflow to
  zero or a subnormal is accepted; it is the correctly rounded
  result. `0e999` is exactly zero and accepted (the value, not the
  exponent spelling, decides); `-0` in a bare-`f64` position is
  negative zero, preserved bitwise into the AST and canonical
  JSON, as the builder preserves it.
- Negative numbers are unary minus applied to a literal, producing
  a `Neg` node — **except** in the three positions where the AST
  stores a bare `f64` rather than an expression (term weight,
  `clamp` bounds, `saturate` scale, half-lives), where an optional
  leading `-` is part of the literal syntax and no node is created.
  This distinction is what keeps compilation 1:1: `weight -0.05`
  is the `f64` `-0.05` in `Term.weight`, exactly as in the builder,
  while `-price` in an expression is `Neg(Field(price))`.

## 4. Grammar

EBNF; terminals in quotes, `*` zero or more, `?` optional.

```ebnf
document     = dsl_version? ruleset EOF ;
dsl_version  = "dsl_version" INTEGER ";" ;        (* INTEGER = DIGIT+ *)

ruleset      = "ruleset" STRING "version" STRING "{" member* "}" ;
member       = param_decl | filter_decl | term_decl ;

param_decl   = "param" IDENT ":" param_type ";" ;
param_type   = "number" | "timestamp" | "category_set" ;

filter_decl  = "filter" STRING ":" expr ";" ;
term_decl    = "term" STRING "weight" signed_number ":" expr ";" ;
signed_number= "-"? number ;

expr         = if_expr | or_expr ;
if_expr      = "if" expr "then" expr "else" expr ;

or_expr      = and_expr ("or" and_expr)* ;
and_expr     = not_expr ("and" not_expr)* ;
not_expr     = "not" not_expr | comparison ;
comparison   = additive (comp_op additive)? ;     (* non-associative *)
comp_op      = "==" | "!=" | "<" | "<=" | ">" | ">="
             | "in" "$" IDENT ;                   (* category match *)
additive     = multiplicative (("+" | "-") multiplicative)* ;
multiplicative = unary ("*" unary)* ;
unary        = "-" unary | primary ;

primary      = number
             | IDENT                              (* field *)
             | "$" IDENT                          (* parameter *)
             | "(" expr ")"
             | func_call
             | category_eq ;
category_eq  = IDENT ("==" | "!=") STRING ;       (* see 5.4 *)
func_call    = "is_missing" "(" IDENT ")"
             | "abs" "(" expr ")"
             | "min" "(" expr "," expr ")"
             | "max" "(" expr "," expr ")"
             | "clamp" "(" expr "," signed_number "," signed_number ")"
             | "saturate" "(" expr "," signed_number ")"
             | "log1p" "(" expr ")"
             | "decay" "(" expr "," signed_number ")"
             | "recency" "(" IDENT "," "$" IDENT "," signed_number ")" ;
```

Notes on the grammar as written:

- Members may appear in any order and interleaved; the AST stores
  params, filters, and terms in three lists, each preserving
  declaration order within its kind. Term order — which is scoring
  semantics — is declaration order among terms. Filter order, which
  decides the reported rejection reason, is declaration order among
  filters. Interleaving does not affect either.
- A rule set with zero terms parses; whether it is *valid* is
  structural validation's business, as today. The parser adds no
  validity rules of its own beyond syntax and the literal checks in
  Section 3.4 (see Section 7 for the exact split).
- `category_eq` appears in `primary` but is really a comparison;
  how it interacts with `comparison` is specified in 5.4 so the
  grammar stays unambiguous.
- There is no trailing comma, no optional semicolon, no brace-less
  form. One way to write each thing.

## 5. Expression semantics: node-by-node mapping

The parser performs **no type checking**. Like the builders, it
produces an AST whose types are checked at `Plan::compile` against
a schema. A DSL rule set can therefore be parsed, stored, diffed,
and serialized to canonical JSON without a schema present — the
same property `RuleSet::from_json` has today.

### 5.1 Leaves

| DSL | AST node |
|---|---|
| `price` | `Field { name: "price" }` |
| `$budget` | `Param { name: "budget" }` |
| `0.5`, `1e3`, `.5` | `Const { value }` |
| `is_missing(price)` | `IsMissing { field: "price" }` |

`is_missing` takes a bare field identifier, not an expression,
because `IsMissing` names a field. `is_missing($x)` and
`is_missing(a + b)` are parse errors with a targeted message.

### 5.2 Arithmetic

| DSL | AST node |
|---|---|
| `a + b`, `a - b`, `a * b` | `Add`, `Sub`, `Mul` |
| `-a` | `Neg` |
| `abs(a)` | `Abs` |
| `min(a, b)`, `max(a, b)` | `Min`, `Max` |
| `clamp(a, lo, hi)` | `Clamp { expr, lo, hi }` |
| `saturate(a, scale)` | `Saturate { expr, scale }` |
| `log1p(a)` | `Log1p` |
| `decay(a, half_life)` | `Decay { expr, half_life_hours }` |
| `recency(field, $now, half_life)` | `Recency { field, now_param, half_life_hours }` |

- There is no `/` operator, matching the AST: no general division.
  Writing `a / b` is a parse error whose message names the
  alternatives (`saturate`, `log1p`, `clamp`) instead of a bare
  "unexpected character", because this will be the single most
  common mistake authors make.
- `clamp` bounds, `saturate` scale, and half-lives are number
  literals (optionally negated), never expressions, because the AST
  stores them as bare `f64` declared references. `saturate(x, $s)`
  is a parse error explaining that the scale is a declared
  reference fixed in the rule, not a per-request value. Their
  validity (`scale > 0`, half-life `> 0`, `lo <= hi`, finite) is
  checked by existing structural validation with existing messages;
  the parser only guarantees they are finite literals.
- `recency`'s first argument is a bare field identifier and the
  second a `$`-parameter, matching `Recency { field, now_param }`.
  Whether the field is a `Timestamp` and the parameter was declared
  `timestamp` is plan-compilation checking, as today.
- Half-lives are in hours, as in the AST field name
  `half_life_hours`. No duration suffixes (`168h`) in v1 — one
  unit, stated in documentation and in the `decay`/`recency`
  reference; see open question 4.

### 5.3 Logic and comparison

| DSL | AST node |
|---|---|
| `a and b`, `a or b`, `not a` | `And`, `Or`, `Not` |
| `a == b`, `!=`, `<`, `<=`, `>`, `>=` | `Eq`, `Ne`, `Lt`, `Le`, `Gt`, `Ge` |
| `if c then a else b` | `If { cond, then, else_ }` |

Comparisons are **non-associative**: `a < b < c` is a parse error
("comparisons do not chain; write `a < b and b < c`"), never a
silently regrouped tree. This is a deliberate difference from
languages where chaining type-checks into nonsense.

### 5.4 Category forms

- `category in $interests` → `CategoryMatch { field: "category",
  param: "interests" }`. The left side must be a bare field
  identifier and the right side a `$`-parameter; anything else is a
  parse error. `in` exists only in this form — there is no general
  membership operator, because the AST has no general set value.
- `category == "phones"` → `CategoryEq { field: "category",
  label: "phones" }`.
- `category != "phones"` → `Not(CategoryEq { ... })`. This is the
  one place the DSL emits a node the author did not literally
  write; it is still 1:1 in the sense that matters (the builder
  spelling is `not(category_eq(...))`, and the resulting AST is
  exactly that), and `!=` on a label would otherwise be a trap:
  parsed as `Ne(Field, Const)` it could never type-check, since a
  category field is not a number. The desugaring is documented
  here and pinned by a golden test.
- The category form is a comparison, not a primary, despite its
  placement in the grammar sketch: it cannot be an operand
  (`(kind == "x") + 1` parses only via the parentheses and then
  fails type checking like any Bool in arithmetic;
  `kind == "x" + 1` is a parse error), cannot chain
  (`kind == "x" == other`, `a in $p == b` are parse errors under
  the non-chaining rule), and `not kind == "x"` is
  `Not(CategoryEq)` per the precedence table. Implementations
  must special-case it at comparison level with lookahead, not
  parse it as a primary and let operators bind around it.
- Disambiguation: when the parser sees `IDENT ("==" | "!=") STRING`
  it produces the category form; `IDENT == expr` where the right
  side is not a string literal is the numeric `Eq`. A string literal
  is legal nowhere else in an expression, so this is unambiguous:
  `"phones" == category` (label on the left) is a parse error
  telling the author to put the field first, and `a == "x" == b`
  hits the non-chaining rule. Whether the named field actually is
  a `Category` field, and whether the label exists in its
  dictionary, is plan-compilation checking (`unknown_field` /
  `type_mismatch` as today), not parsing.

### 5.5 Booleans: there is no bool literal

`Const` holds an `f64`; the AST has no boolean constant. Therefore:

- `true` / `false` are parse errors with a targeted message:
  "douil has no boolean literal; use a Bool field, a comparison,
  or `if cond then 1 else 0` in a term".
- A `Bool` field is used bare: `filter "active": active;`,
  `active and verified`, `not active`, `if active then 1 else 0`.
  This is `Field` whose type is `Bool`, checked at plan
  compilation. Using a Bool field in arithmetic (`active + 1`) or a
  numeric field as a filter parses fine and fails at
  `Plan::compile` with `type_mismatch` — identical to the builder
  surface, where the same mistakes are possible and caught at the
  same stage.
- The constant-true filter, if ever wanted, is `1 == 1`; the
  constant boost is a term with expression `1`. Both are already
  expressible and need no new node.

### 5.6 Precedence and associativity

Tightest first:

| Level | Forms | Associativity |
|---|---|---|
| 1 | literals, field, `$param`, `( expr )`, function calls, category `==`/`!=` label | — |
| 2 | unary `-` | right |
| 3 | `*` | left |
| 4 | `+`, `-` (binary) | left |
| 5 | `== != < <= > >=`, `in $param` | non-associative |
| 6 | `not` | right (prefix) |
| 7 | `and` | left |
| 8 | `or` | left |
| 9 | `if … then … else …` | else binds to nearest `if` |

Consequences, all pinned by tests:

- `-a * b` is `Mul(Neg(a), b)`; `-(a * b)` needs the parentheses.
  Numerically these agree in IEEE arithmetic, but the ASTs differ
  and the DSL must not silently choose: it follows the table.
- `not a == b` is `Not(Eq(a, b))` — `not` binds looser than
  comparison, as in Python. `not a and b` is `And(Not(a), b)`.
- `a + b * c` is `Add(a, Mul(b, c))`; `a - b - c` is
  `Sub(Sub(a, b), c)`. Left associativity matches the order a
  builder author writes `sub(sub(a, b), c)` and, more importantly,
  matches floating-point evaluation order expectations from every
  mainstream language. The parser never reassociates.
- `if` is the loosest form and appears wherever an expression is
  expected: as a term body, parenthesized inside arithmetic
  (`(if c then 1 else 0) * x`), and nested in branches. An
  unparenthesized `if` as an operand of an operator
  (`1 + if c then 2 else 3`) is a parse error asking for
  parentheses — the grammar above already enforces this, since
  operands are `unary`, not `expr`. The condition of an `if` is a
  full `expr`, terminated by the `then` keyword; a nested `if` in
  condition position must be parenthesized, which the grammar also
  enforces naturally (`if if …` does not parse, because after the
  first `if` an `or_expr` is expected and `if` cannot start one —
  the implementation must make this error message say so).

  Implementation note: the grammar writes `if_expr` with `expr` in
  all three positions for readability. The implementation parses
  condition as `or_expr` (no bare nested `if`), then-branch as
  `expr`, else-branch as `expr`. Dangling-else binds to the nearest
  `if`, as everywhere.

- `and`/`or` chains build left-nested trees: `a and b and c` is
  `And(And(a, b), c)`, matching builder nesting order and keeping
  depth accounting identical to a hand-built AST. Note the depth
  consequence: a chain of 17 `and`s exceeds depth 16 and is
  rejected by structural validation. That is correct behavior —
  the bound is on the AST, not the syntax — and the error message
  from validation already says so.

## 6. Parameters

```text
param budget: number;
param now: timestamp;
param interests: category_set;
```

Maps 1:1 to `ParamDef` with `ParamType::Number` / `Timestamp` /
`CategorySet`. The type names are the JSON serialization names, so
an author moving between DSL and canonical JSON sees one vocabulary.

- Declaring the same parameter twice parses, then fails structural
  validation with the existing duplicate-name error — same as the
  builder. The parser does not add its own duplicate check, so
  error behavior cannot drift between surfaces.
- Referencing `$name` that was never declared parses, then fails
  at plan compilation with `unknown_parameter`, as today. Parsing
  stays schema- and declaration-independent in the same way JSON
  loading is.
- A declared parameter that is never referenced is allowed, as
  today; whether that deserves a lint is out of scope.

## 7. Errors

### 7.1 Shape

Every parse failure is one error, reported at the first problem
found (no error recovery, no cascade): parsing stops, because a
rule set with one syntax error has no meaningful partial AST.

The error carries:

- a stable machine-readable **code** (7.2),
- a human message stating what was expected and what was found,
- a **span**: 1-based line and column of the offending token (or of
  the opening token for unterminated constructs), plus byte offset
  for programmatic use. Columns count Unicode scalar values, not
  bytes, so positions in files with non-ASCII comments are what an
  editor shows.

Illustrative rendering (the library returns structured fields; this
rendering is for CLI/log use and is not itself an API promise):

```text
[invalid_dsl] line 7, column 24: expected expression, found ';'
    term "rating" weight 0.15: ;
                               ^
```

### 7.2 Codes

One new stable code, added to the existing set without changing any
existing meaning:

| Situation | Code |
|---|---|
| Lexical or grammatical error, bad literal, unknown `dsl_version` | `invalid_dsl` (new) |
| Structurally invalid rule set (bounds, duplicates, non-finite weight, bad scale/half-life/clamp) | `invalid_rules` (existing, from `validate_structure`) |
| Unknown field / parameter, type mismatch | existing codes, at `Plan::compile`, unchanged |

The split is principled: `invalid_dsl` means "this text is not a
rule set"; `invalid_rules` means "this rule set, however written,
breaks the rules". A DSL author and a JSON author who write the
same invalid rule set get the same `invalid_rules` error. The
overflow-literal case (`1e999`) is `invalid_dsl` because no finite
AST exists to validate; a negative `saturate` scale is
`invalid_rules` because the AST exists and validation owns that
rule.

In Rust this is a new `Error::InvalidDsl { line, column, message }`
variant (exact field layout is implementation detail; the code
string and the presence of line/column are the contract). In Python
it surfaces as `DouilError` with `.code == "invalid_dsl"` and the
line/column in the message, consistent with how other errors
surface today.

### 7.3 Targeted messages

Generic "unexpected token" is the fallback, not the norm. The
parser must produce specific messages for at least: `/` division
(5.2), `true`/`false` (5.5), chained comparisons (5.3),
`saturate`/`clamp`/`decay` non-literal arguments (5.2),
`is_missing`/`recency` non-field arguments (5.1, 5.2), label on
the left of `==` (5.4), unterminated string, missing `;`, missing
`}` (pointing at the opening `{`), unknown `dsl_version` (naming
the supported version), and a keyword used as a field name.

### 7.4 Robustness and resource limits (security)

The DSL text is untrusted input in the deployments that matter
(rule authors, tenants, stored artifacts), so the parser is
designed as a bounded, linear-time function. Semantic bounds
(64 terms, 512 nodes, depth 16) are enforced by existing
validation; the **resource limits** below are enforced *during*
parsing, before any unbounded structure exists, and exceeding one
is `invalid_dsl` naming the limit. Resource limits sit comfortably
above every semantic bound, so no valid rule set can hit them, and
the error-code split of 7.2 is preserved for everything within
them.

| Resource | Limit |
|---|---|
| Input size | 256 KiB |
| Identifier length | 128 bytes |
| String literal length | 1024 bytes (after unescaping) |
| Number literal length | 64 characters (3.4) |
| Members (params + filters + terms) | 1024 total |
| Expression nodes constructed | 4096 total |
| Expression tree depth constructed | 64 |
| Syntactic nesting (parens, `not`/`-` chains, calls, `if`) | 128 |

Why each exists, from the current code:

- **Input/member caps.** Structural validation bounds terms (64)
  and total nodes (512) but not parameter or filter *count*, and
  its duplicate-name checks are pairwise. Without a parse-time
  cap, a megabyte of tiny `param` declarations builds a huge AST
  and then costs quadratic validation time. The caps make parse +
  validate linear in a bounded input. (The same observation
  applies to `from_json`; hardening that path is a separate,
  recommended follow-up, not silently assumed here.)
- **Node/depth caps during construction.** Validation traversals
  are iterative, but `Box<Expr>` *drop*, `Clone`, `PartialEq`, and
  serialization recurse. A left-nested `a and a and a …` chain
  100,000 deep would overflow the stack when the rejected tree is
  dropped, before validation's verdict matters. Capping
  constructed depth at 64 (semantic bound: 16) and nodes at 4096
  (semantic bound: 512) keeps every later recursive operation
  trivially safe, including dropping a rejected tree. Parentheses
  create no nodes, so syntactic nesting gets its own cap (128):
  `((((…x…))))` with 10,000 parens is `invalid_dsl`, not a crash
  and not a legal depth-1 AST — hostile syntax is rejected as
  syntax, which is the honest verdict.
- **Token/string caps** bound allocation per token; the lexer is
  single-pass, never rescans, and computes line/column
  incrementally (recomputing column from line start per token
  would be quadratic on one huge line). Memory use is O(input)
  with a small constant: tokens are not materialized as a list,
  and strings are allocated once, at their unescaped size.
- **Never panics.** Empty input, NUL bytes (rejected in names,
  labels, and comments per 3.2; elsewhere a lexical error),
  megabyte tokens (capped above), lone surrogates (impossible in
  `&str`; in Python, a `str` containing lone surrogates fails at
  the binding boundary — that must surface as `DouilError` with
  code `invalid_dsl`, not a leaked `UnicodeEncodeError`, and is
  pinned by a parity test), and invalid UTF-8 (rejected by the
  `&str` / `str` API boundary itself). Fuzz-tested per Section 12.
- **Error messages do not echo raw input.** A message may name the
  expected construct and the *kind* of token found; if it quotes
  found text at all, it quotes at most 32 characters with control,
  bidi, and format characters escaped. Rule text can contain
  secrets-adjacent names and will land in logs and terminals;
  raw echo is both an information-leak and a terminal-injection
  vector. The structured span (line/column/offset) is how callers
  show context from their own copy of the text.
- **Columns** count Unicode scalar values; a tab counts as one
  column; CR, LF, and CRLF each end a line exactly once. Byte
  offset is also reported, so editor integration never has to
  guess.

## 8. Determinism and the canonical contract

- Parsing is a pure function: same text, same AST, on every
  platform, forever. No locale dependence (decimal point is `.`
  regardless of environment), no hash-map iteration order anywhere
  in the pipeline, no timestamps.
- **Float literals** are converted with a correctly rounded
  decimal-to-`f64` algorithm (Rust's `f64::from_str` is correctly
  rounded and platform-independent; the implementation uses it
  directly rather than hand-rolling conversion). The same literal
  text therefore yields the same bits everywhere, and a literal
  written by printing an `f64` with round-trip precision parses
  back to the identical value.
- **Canonical JSON remains the contract.** `RuleSet::from_dsl(text)`
  followed by `to_json()` produces the canonical form; two DSL
  texts differing only in whitespace, comments, or literal spelling
  (`0.50` vs `0.5` vs `5e-1`) produce byte-identical JSON. Storage,
  transport, signing, and diffing of record use JSON; DSL is an
  authoring surface. There is no requirement to preserve DSL text,
  and no DSL pretty-printer is promised in v1 (see open question 3).
- Round-trip property, stated precisely: for any rule set `r`
  expressible in the DSL, `from_dsl(dsl_text_of(r)) == r` as ASTs,
  and `from_json(r.to_json()) == r` already holds today. The DSL
  adds no new serialization format to version or secure.

## 9. Versioning

- Optional first directive: `dsl_version 1;`. If present it must be
  the first statement (comments and whitespace may precede it) and
  the integer must be a version this build supports; anything else
  is `invalid_dsl` naming the supported version. The integer is at
  most 9 digits, no sign, no leading zeros except `0` itself
  (which is unsupported): version parsing must not be an overflow
  or spelling-ambiguity surface. A second `dsl_version` directive
  anywhere is `invalid_dsl`. If absent, version
  1 is assumed. Rationale: requiring it in v1 would tax every
  author for a hypothetical future; forbidding it would leave no
  migration path when syntax must change. Optional-with-default is
  the same posture as `ast_version` being explicit in JSON but the
  builder not asking.
- `dsl_version` versions the **syntax only**. It is not stored in
  the AST (the AST has `ast_version`, set to the current
  `AST_VERSION` by the parser, exactly as the builder does). A
  future DSL v2 that compiles to AST v1 changes no stored artifact;
  a future AST v2 is a separate, larger decision.
- Syntax evolution rule: within a `dsl_version`, accepted syntax
  never changes meaning. New syntax that old parsers reject is
  allowed only under a new `dsl_version` if it could change the
  parse of existing text; purely additive syntax (a new function
  name, say) still bumps the version if an old parser would have
  accepted the text with a different meaning — which, given
  function names are not reserved, it generally would not.

## 10. Worked examples

All three sector examples, ported. Each is a golden test fixture
(Section 11): parsing the text must yield an AST equal to the
builder-constructed one in the corresponding `examples/*.rs`.

Products (`examples/products.rs`) — shown in Section 2.

Agent memory (`examples/agent_memory.rs`):

```text
dsl_version 1;

ruleset "memory-ranking" version "1" {
    param now: timestamp;
    param wanted_kinds: category_set;

    term "similarity" weight 0.5: similarity;
    term "recency"    weight 0.3: recency(created_at, $now, 168);
    term "kind-match" weight 0.2: kind in $wanted_kinds;
    term "importance" weight 0.1: saturate(importance, 5);
}
```

Files (`examples/files.rs`), including the negative weight and the
nested normalization:

```text
dsl_version 1;

ruleset "file-ranking" version "1" {
    param now: timestamp;
    param wanted_kinds: category_set;

    term "name-match" weight 0.6:  name_match;
    term "kind-match" weight 0.2:  kind in $wanted_kinds;
    term "recency"    weight 0.15: recency(modified_at, $now, 720);
    term "size"       weight -0.05: saturate(log1p(size_bytes), 10);
}
```

A filter-heavy illustration using forms the examples do not
(bool field, `is_missing`, category equality, logic, `clamp`,
`decay`, `min`/`max`, `abs`):

```text
ruleset "illustration" version "1" {
    param now: timestamp;
    param floor: number;

    filter "active": active;
    filter "known-price": not is_missing(price);
    filter "not-archived": kind != "archive";
    filter "sane": price >= $floor and (rating >= 3 or verified);

    term "value"  weight 0.4: clamp(rating, 0, 5) * saturate(abs(delta), 2);
    term "fresh"  weight 0.3: decay(age_hours, 48);
    term "capped" weight 0.2: min(score_a, max(score_b, 0.25));
    term "boost"  weight 0.1: if kind == "document" then 1 else 0;
}
```

(`age_hours` here is a numeric field the caller computed; where a
timestamp field exists, `recency` is the direct form.)

## 11. API surface

Rust, mirroring `from_json` / `to_json` placement and error type:

```rust
impl RuleSet {
    pub fn from_dsl(text: &str) -> Result<RuleSet>;
}
```

- `from_dsl` parses, then runs the existing
  `validate_structure()`, exactly as `from_json` does. A successful
  return is a structurally valid rule set; schema checking remains
  `Plan::compile`'s job.
- No new public types are required beyond the `Error` variant.
  The parser module itself is private; the grammar in this
  document, not the implementation, is the public contract.
- Implementation constraint: hand-written recursive descent (with
  the nesting cap of 7.4), no parser-generator dependency. The
  core crate currently depends only on `serde`/`serde_json`;
  adding a parser crate for a grammar this size would grow the
  supply-chain surface for no capability gain, and error-message
  quality (7.3) is easier to control by hand.

Python, mirroring `RuleSet.from_json`:

```python
rules = douil.RuleSet.from_dsl(text)   # raises DouilError, .code set
```

Same semantics, same error codes, including `invalid_dsl` with
line/column in the message. No Python-side parsing: the binding
calls the core, so the two surfaces cannot diverge.

## 12. Testing plan

Following the project's rule that a behavior is not closed without
a test that would have failed before it:

1. **Golden fixtures.** The three ported examples of Section 10 as
   `.dsl` fixture files; each parses to an AST asserted equal
   (`PartialEq`) to the builder-constructed rule set from the
   corresponding example, and to byte-identical canonical JSON.
   The illustration example is a fourth fixture checked against a
   builder construction in the test.
2. **Variant coverage.** One minimal DSL text per `Expr` variant
   (all 29), asserting the exact node produced — including the
   `!=` label desugaring and negative-weight literal handling.
   This test is the executable form of the 1:1 claim; adding an
   AST variant without a DSL form (or vice versa) must fail here.
3. **Precedence/associativity.** One assertion per row of the
   Section 5.6 table and per consequence bullet, comparing against
   explicitly nested builder trees.
4. **Property: DSL ≡ builder.** Generate random ASTs within bounds
   (reusing the existing random-AST test machinery), render each to
   DSL text with a test-only renderer that parenthesizes fully,
   parse it back, and assert AST equality. This catches mapping
   drift in both directions. A second property renders with
   minimal parentheses per the precedence table, which is the test
   that the table and the parser agree.
5. **Error cases.** One test per targeted message in 7.3 plus
   generic cases (empty input, trailing garbage after `}`,
   missing `version`, unquoted rule set name, `$` with no
   identifier, keyword as field name), asserting code, line, and
   column — not message text, so wording can improve without
   breaking the contract.
6. **Bounds.** Texts that exceed 64 terms / 512 nodes / depth 16
   (including the long `and`-chain) fail with `invalid_rules`,
   proving validation is shared, not duplicated. Hostile nesting
   (10,000 parentheses, 10,000 `not`s) fails with `invalid_dsl`
   or succeeds within the cap — and in neither case crashes.
7. **Fuzzing.** The parser joins the existing JSON-mutation fuzz
   approach: random mutations of the golden fixtures and fully
   random byte strings (as lossy UTF-8 and as `&str` where valid)
   must never panic; every outcome is `Ok` (then structurally
   valid) or a coded error. Run in CI with a fixed seed corpus,
   longer runs locally.
8. **Determinism.** The golden fixtures parsed on Linux, Windows,
   and macOS in CI produce byte-identical canonical JSON —
   extending the existing conformance-vector practice to the
   parser, with float-literal edge cases (`0.1`, `1e-7`,
   `5e-324`, `1.7976931348623157e308`) in the fixture set.
9. **Resource-limit / hostile-input tests.** One test per row of
   the 7.4 table (oversized input, 100k `and` chain, 10k parens,
   10k `not`s, million-digit literal, 10k params, bidi/control/
   zero-width in names, labels, and comments, NUL via `\u{0}`,
   error messages containing no raw control bytes), asserting
   `invalid_dsl` and no crash — including on drop of the rejected
   tree, run under a small-stack thread so a recursion regression
   fails loudly instead of passing on a big main-thread stack.
10. **Python parity.** `RuleSet.from_dsl` on the golden fixtures
   yields rule sets whose ranking output matches the builder path
   bitwise, an `invalid_dsl` error carries the right `.code`, and a lone-surrogate `str` raises `DouilError`/`invalid_dsl`, not `UnicodeEncodeError`. Parsing holds the GIL (it is bounded and linear per 7.4); that is stated in the binding docstring rather than discovered.

## 13. Adversarial self-review

Checked against `src/ast.rs` variant by variant. Every variant is
reachable, and the mapping is injective except for the one
documented desugaring:

| AST variant | DSL form |
|---|---|
| `Field` | bare identifier |
| `Param` | `$ident` |
| `Const` | number literal |
| `IsMissing` | `is_missing(field)` |
| `Add` / `Sub` / `Mul` | `+` / `-` / `*` |
| `Neg` | prefix `-` |
| `Abs` / `Min` / `Max` | `abs()` / `min()` / `max()` |
| `Clamp` / `Saturate` / `Log1p` | `clamp()` / `saturate()` / `log1p()` |
| `Decay` | `decay(expr, literal)` |
| `Recency` | `recency(field, $param, literal)` |
| `CategoryMatch` | `field in $param` |
| `CategoryEq` | `field == "label"` (and `!=` → `Not(CategoryEq)`) |
| `And` / `Or` / `Not` | `and` / `or` / `not` |
| `Eq` `Ne` `Lt` `Le` `Gt` `Ge` | `== != < <= > >=` |
| `If` | `if … then … else …` |

Ambiguities hunted and resolved:

- **Field vs parameter** — syntactic (`$`), never resolved by
  lookup, so declaration order and schema cannot change a parse.
- **Hyphenated names vs subtraction** — vocabulary names are
  strings; identifiers exclude `-`. `a-b` is subtraction, always.
- **Category equality vs numeric equality** — decided by whether
  the right side of `==`/`!=` is a string literal, which is legal
  in no other expression position. Label-first is an error, not a
  second spelling.
- **`in` as keyword vs field name** — reserved; a field named `in`
  is not referenceable in the DSL (builder/JSON still work). Same
  for the other keywords. The reserved list is short and stated.
- **Function names vs field names** — recognized only before `(`;
  `min` the field and `min(a, b)` the function coexist, but a field
  named `min` can never be *called*, which it never could be
  anyway. The one sharp edge: `decay (x, 2)` with whitespace before
  `(` — whitespace is insignificant, so this is still the function.
  Documented; formatters will normalize it.
- **Unary minus vs negative literal** — in expression position
  `-0.5` is `Neg(Const(0.5))`, not `Const(-0.5)`, because the
  builder spelling `neg(constant(0.5))` and `constant(-0.5)` are
  different ASTs and the DSL must be able to say both: `-0.5` for
  the former, and… the latter is **not directly writable** in
  expression position. This is a real 1:1 gap. Options: (a) accept
  it — `Neg(Const)` evaluates identically, costs one node of the
  512 budget, and canonical JSON differs from a builder-written
  `Const(-0.5)`; (b) fold `-literal` to `Const(-literal)` in the
  parser, making `Neg(Const)` unwritable instead and introducing
  the parser's first constant fold. Recommendation: (a), stated
  plainly here, because a parser that folds one case invites
  folding others (`1 + 2`), and node-for-node honesty is worth
  more than saving one node. The weight/bound/scale/half-life
  positions are unaffected: those are bare `f64` in the AST, so
  the sign is literal syntax there with no node either way.
- **Precedence vs builder semantics** — the builder has no
  precedence; it has explicit nesting. The DSL table follows
  mainstream convention (Python-like for `not`/comparison,
  universal for arithmetic), and the property test with
  minimal-parenthesis rendering (Section 12.4) is what keeps the
  table honest. No reassociation, no folding, left-nested chains:
  the tree is the text.
- **`if` in operand position** — requires parentheses, enforced by
  the grammar; the error message must suggest them.
- **Depth accounting** — parentheses and the `dsl_version`
  directive create no nodes; `not`/`-` chains create one node per
  operator, so hostile or careless text hits the existing depth
  bound through validation, with the parser nesting cap as the
  stack-safety backstop.
- **Empty rule set / empty document** — empty document is
  `invalid_dsl`; `ruleset "x" version "1" {}` parses and is then
  validation's problem, same as the builder with no terms.
- **Duplicate names** — parser does not check; validation does,
  identically for every surface.

Known limitations, stated rather than implied away:

- Fields/parameters whose names are not ASCII identifiers, or that
  collide with keywords, are not referenceable from the DSL in v1.
- `Const(-x)` for literal `x` is not directly writable in
  expression position (above).
- No comments in canonical JSON, obviously; DSL comments are
  authoring-only and are lost on serialization. Anyone needing
  comments of record keeps the `.dsl` file in version control and
  treats JSON as the compiled artifact — the same relationship as
  source and binary.

## 14. Open questions

Each with a recommendation; none blocks the rest of the design.

1. **Non-identifier field names.** Schemas in the wild will have
   fields like `user-rating` or `price.usd`. Recommendation: add a
   quoted field reference in DSL v1 before implementation ships —
   `field("user-rating")` as a primary form mapping to `Field` —
   rather than waiting for v2. It costs one grammar line, is
   unambiguous, and removes the largest adoption papercut. Same
   form covers keyword-named fields. If adopted, `field` joins the
   not-reserved function names (recognized only before `(`), its
   string argument obeys the same name-safety rules as 3.2, and
   `field("x")` vs bare `x` produce identical AST/JSON. (Parameter names are declared
   in the DSL itself, so they can simply follow identifier rules;
   no quoted form needed there.)
2. **Schema in the DSL.** Authors will ask to declare fields next
   to rules. Recommendation: not in v1. Schema has its own
   fingerprint/versioning story; bundling it into the rule syntax
   couples two contracts. Revisit after DSL adoption, as a
   separate document with its own version directive.
3. **DSL pretty-printer** (`RuleSet::to_dsl`). Useful for
   migrating JSON/builder rule sets to text and for rule-diff
   display. Recommendation: defer past v1, but design the golden
   fixtures so a printer can be tested against them later
   (print → parse → equal AST). The `Const(-x)` gap above must be
   decided before a printer ships, since a printer would emit
   `-0.5` for `Const(-0.5)` and re-parsing would yield
   `Neg(Const(0.5))` — equal in value, unequal as AST. If a
   printer is approved, option (b) in Section 13 (fold negative
   literals) becomes the better choice and should be adopted
   before DSL v1 freezes, not after.
4. **Duration suffixes for half-lives** (`168h`, `7d`).
   Recommendation: no. One unit (hours), matching the AST field
   name; suffixes invite `1w` vs `168h` spelling drift in diffs
   for negligible readability gain at these magnitudes.
5. **`weight` position.** `term "x" weight 0.5: expr;` vs
   `term "x": 0.5 * expr;`. Recommendation: keep the explicit
   `weight` keyword form. The weight is metadata the explanation
   reports separately from the raw expression value; spelling it
   as multiplication would blur exactly the distinction the
   explanation contract depends on, and would not compile 1:1
   (it would invent a `Mul` node).
6. **Trailing commas / optional final semicolon.** Recommendation:
   no. One way to write each thing; formatters, not grammar
   leniency, are the answer to style variance.

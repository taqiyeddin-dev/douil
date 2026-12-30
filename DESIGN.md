# douil — AST and Schema Semantics Design

- **Owner:** Taqiyeddin Maatlia
- **Date:** 2026-12-30
- **Status:** Approved by the owner on 2026-12-30, including every
  proposed decision in Section 14. The v0.1 core was then implemented
  locally to this design and tested (see PLAN.md, BENCHMARKS.md).
  The repository was opened publicly on GitHub on 2026-12-30;
  v0.1.0 was published to crates.io on 2026-12-30. Conformance
  vectors with pinned score bits run in CI on Linux, Windows, and
  macOS, which is the cross-platform determinism evidence.
- **Inputs:** `DEFINITION.md` (approved 2026-12-30) and
  `spike/SPIKE.md` (performance spike, completed 2026-12-30).
- **Language rule:** This document and the project are entirely in
  English. Conversation about it may be in Arabic.

Decisions below are labelled:

- **Settled** — already decided in the definition, or forced by spike
  evidence.
- **Proposed** — this document's recommendation at drafting time.
  The owner approved this design on 2026-12-30, so every proposed
  decision below is now settled. Section 14 collects them in one list.

## 1. What this design must guarantee

From the definition, unchanged:

1. douil re-ranks a ready-made candidate set. It stores nothing,
   indexes nothing, fetches nothing, and retains nothing between
   requests.
2. The same inputs and rules always produce the same result,
   including tie-breaking.
3. Explanation is a formal contract: per-term contribution for every
   returned item, a reason for excluded items (capped), and the rule
   version and schema identity recorded in the output.
4. Performance is measured and published with conditions, never
   promised. The spike's architecture constraint is binding:
   **compile the AST, execute vectorized over columnar chunks, keep
   only the streaming top-K. A per-item tree-walking interpreter is
   ruled out** (4.5–5.7x slower than hand-written code).

## 2. Architecture in one pass

```text
Schema (declared once) ──┐
                         ├─► validate ─► compile ─► Plan (immutable, reusable)
Rule AST (versioned) ────┘                              │
                                                        ▼
Candidate chunks (columnar) ─► vectorized execution ─► streaming top-K
                                                        │
Request params (now, sets) ─────────────────────────────┤
                                                        ▼
                              ranked output (+ explanation if requested)
```

- A **Plan** is the compiled form of one schema + one rule version.
  It is immutable, thread-safe, and reused across requests. Compiling
  is where all validation errors surface; ranking a well-formed chunk
  against a compiled plan does not fail on rule errors.
- Execution is **streaming**: chunks are consumed one at a time, only
  the current top-K is retained, and the result is identical for any
  chunking of the same input sequence.
- A **scalar reference evaluator** exists alongside the vectorized
  engine. It is the semantic oracle: property tests require the
  vectorized engine to match it bitwise, and explanation re-evaluates
  individual items through it (Section 9). It is never the ranking
  path for a full candidate set.

## 3. Schema semantics

**Settled:** dynamic schema-declared fields are the core contract;
field names are interned to numeric IDs once; rules are validated
against the schema before ranking.

**Proposed** field types for v0.1:

| Type | Stored as | Notes |
|---|---|---|
| `Float` | f32 or f64 column | Scoring semantics are f64 (Section 7). |
| `Int` | i64 column | Counts, stock, sizes. |
| `Bool` | validity-style bitmap column | Flags. |
| `Category` | u32 dictionary code | The dictionary (code → label) is declared in the schema, in declaration order. Strings never enter the core; encoding happens at the caller's edge. |
| `Timestamp` | i64 epoch milliseconds | Recency is computed against a per-request `now` parameter, never the wall clock. The engine has no clock: time is an input, which determinism requires. |

Rationale for including `Category` and `Timestamp` in v0.1: all three
sector examples need them (memory type, product category, file type;
recency everywhere). Deferring them would force callers to pre-compute
match/decay signals outside douil, which moves rule logic back into
hand-written code — the exact thing douil exists to replace.

Schema rules:

- Field names are unique, non-empty, and stable. Renaming a field is
  a new schema.
- Every field declares a **missing-value policy**:
  `Zero` (score terms see 0), `Exclude` (item is excluded), or
  `Default(v)`. **Proposed default:** `Zero` for score fields,
  `Exclude` when a field is used in a filter, unless declared
  otherwise. The policy is part of the schema, so it is versioned
  and explained, not improvised per request.
- A schema has a **fingerprint**: a hash of its canonical
  serialization. Plans and outputs carry it. A rule compiled against
  one fingerprint cannot run against another; that is an error, not a
  coercion.
- Limits: at most 256 fields. Wider schemas are a design smell the
  engine refuses rather than silently slows down for.

## 4. Input contract: columnar chunks

**Settled by spike evidence:** columnar storage only wins when
execution is vectorized, and vectorized columnar execution is the
winning strategy. Therefore the core input contract is columnar.

**Proposed** contract:

- A chunk is: a slice of candidate IDs (`u64`, stable, caller-owned),
  one column slice per schema field (typed as declared), and an
  optional validity bitmap per column for missing values.
- IDs are required. Tie-breaking is by ascending ID, so an item
  without a stable identity cannot be ranked deterministically.
  Duplicate IDs are the caller's contract violation; the engine does
  not deduplicate (it cannot, while streaming), and equal
  score + equal ID falls back to input order so a given input
  sequence still yields one defined result.
- Chunk size is the caller's choice; 8192 is the engine's internal
  execution block. Results do not depend on chunking.
- Row/struct input is a **convenience adapter** in the SDK that
  converts into columnar chunks. Its conversion cost is stated in
  documentation and measured in benchmarks end-to-end. The spike did
  not measure conversion; v0.1 benchmarks must (Section 12), because
  conversion eating the gain is a named risk in the definition.
- Non-finite inputs: `NaN` and infinities in a column are treated as
  missing values under the field's missing policy, and counted in
  output statistics. They never reach scoring, where a `NaN` score
  would corrupt ordering silently.

## 5. Rule AST semantics

**Settled:** a full rule language with conditions and logic; a human
DSL later compiles to a versioned AST; the AST is the single official
contract across surfaces; AST semantics are fixed before any parser.

**Proposed** top-level structure. A rule set is not an arbitrary
expression tree; it is filters plus named weighted terms, because
that is the shape explanation needs:

```text
RuleSet {
  ast_version: 1,
  name: "product-ranking",
  version: "2026-12-30.1",          // caller-owned rule version string
  filters: [ { name: "in-stock", expr: BoolExpr }, ... ],
  terms:   [ { name: "similarity", weight: 0.5, expr: NumExpr },
             { name: "recency",    weight: 0.3, expr: NumExpr },
             { name: "boost",      weight: 0.1, expr: NumExpr } ],
}
score(item) = Σ weight_i * expr_i(item)     // in declared term order
```

- An item failing any filter is excluded. For explanation, the
  rejection reason is the **first** failing filter in declared order,
  regardless of execution order inside the engine.
- A boost is a term whose expression is conditional
  (`if rating >= 4.5 then 1 else 0`). There is no separate boost
  mechanism to explain differently.
- Term names are unique within a rule set. They are the vocabulary
  of explanation and of rule diffing later, so they are required,
  not optional.

Expression nodes (**proposed** v0.1 set). Every expression is typed
`Number` or `Bool`; type errors are compile-time errors against the
schema:

- Leaves: `Field(name)`, `Param(name)`, `Const(f64)`,
  `IsMissing(field)`.
- Arithmetic: `Add`, `Sub`, `Mul`, `Neg`, `Abs`, `Min`, `Max`,
  `Clamp(x, lo, hi)`. **No general division in v0.1**: its failure
  modes (division by zero, blow-ups) are exactly what declared
  normalization functions exist to avoid.
- Normalization by declared reference only (**settled**):
  `Saturate(x, scale) = x / (x + scale)` for `x >= 0` (clamped below
  at 0), `Log1p(x)` with `x` clamped below at 0,
  `Decay(age, half_life) = 2^(-age / half_life)` with negative age
  clamped to 0 (decay never exceeds 1),
  `Recency(timestamp_field, now_param, half_life)` — the same clamp
  covers future timestamps.
  Every function is total: defined for every input, with clamping
  documented here, never a runtime error mid-request. Declared
  references are validated at compile time: `scale > 0`,
  `half_life > 0`, `Clamp` bounds ordered and finite.
- `Int` fields promote to `Number` in numeric expressions; `Bool`
  and `Category` fields do not — they enter scoring only through
  `If`, comparisons, and category match, so a category code can
  never be silently treated as a quantity.
- Category: `CategoryMatch(field, param_set)` → 1 or 0;
  `CategoryEq(field, label)` → Bool.
- Logic/comparison: `And`, `Or`, `Not`, `Eq`, `Ne`, `Lt`, `Le`,
  `Gt`, `Ge`, and `If(cond, then, else)`.
- **Request parameters** are typed values supplied per request
  (scalar number, timestamp `now`, category set). They are declared
  in the rule set with types, validated at compile time, and bound
  at request time. Per-user context (interests, location bucket,
  `now`) enters only through parameters — never through hidden state.

Safety bounds (**settled** in principle, **proposed** numbers):
at most 64 terms, 512 expression nodes, depth 16, category set 1024
entries, `K` between 1 and 10,000. Constants must be finite.
There are no loops, no I/O, and no user functions, so worst-case
cost per candidate is known at compile time and reported by the
plan (`plan.cost_estimate()`), which the future service uses for
request limits.

Serialization (**proposed**): canonical JSON for schema and AST in
v0.1 — human-inspectable, diffable in version control, and float
constants round-trip exactly. `ast_version` is explicit; an unknown
node type or version is a hard error, never a best-effort parse.
A binary form can be added later behind the same semantics; the
semantics in this document are the contract, not the encoding.

## 6. Scoring and ordering semantics

- Score is the sum of term contributions **in declared term order**.
  Evaluation order is semantics, not an implementation detail,
  because floating-point addition is not associative.
- Ordering: descending score, ties by ascending ID. This is total
  and deterministic for distinct IDs.
- A non-finite score (overflow from extreme weights/inputs) excludes
  the item with reason `NonFiniteScore` and is counted in output
  statistics. It never enters the top-K.
- `K` larger than the eligible candidate count returns all eligible
  candidates. Empty input returns an empty result, not an error.
- Output always carries: ranked IDs with scores, rule name and
  version, schema fingerprint, candidate/eligible/excluded counts,
  and the precision/determinism mode actually used (Section 7).
  An output that cannot say which rules produced it fails the
  definition's explanation contract even with `explain` off.

## 7. Determinism and numeric precision

This section prices the spike's open decision instead of hiding it.

**Proposed default: bitwise determinism, f64 scoring.**

- Scoring arithmetic is f64. Input columns may be f32/f64/int;
  conversion to f64 is exact.
- Transcendental functions (`Decay`, `Log1p`) use douil's own
  deterministic implementations — pure IEEE arithmetic, no libm —
  because libm results are not guaranteed bit-identical across
  platforms. The spike measured this cost at ~35–45% on a
  decay-heavy rule with a scalar polynomial; recovering it with a
  vectorized polynomial is an implementation task with a benchmark
  gate, not a reason to weaken the contract silently.
- No fast-math, no FMA contraction, no reassociation. Vectorized
  loops compute each element with the same operation order as the
  scalar oracle. Parallel execution (deferred, Section 8) merges
  partial top-Ks by (score, ID), so thread count cannot change the
  result.
- The guarantee, stated exactly: **same schema fingerprint, same
  rule AST, same parameters, same candidate sequence → bitwise
  identical scores and ordering, on every supported platform and
  surface.** Published conformance vectors (Section 11) are the
  evidence.

**Proposed opt-in:** a plan flag `fast_math` that permits libm
transcendentals. It is off by default, it is recorded in output
metadata, and enabling it explicitly voids the cross-platform
bitwise guarantee (same-platform determinism remains). A caller who
needs the speed can buy it with open eyes; the default product is
the deterministic one, because that is the category douil owns.

**Proposed:** f32 scoring is **not** in v0.1. The spike showed it
fastest with exact top-K agreement on synthetic data, but it changes
score precision, tie frequency, and explanation arithmetic. If it is
added later, it is an explicit precision mode recorded in output,
never a silent substitution.

## 8. Compilation and execution

**Settled by spike evidence:** compile, then execute vectorized over
columnar chunks; scalar bytecode and tree-walking are ruled out as
the ranking path.

**Proposed** plan compilation:

1. Validate AST against schema: fields exist, types check,
   parameters declared, bounds respected, constants finite.
2. Resolve field names to IDs; resolve category labels to codes.
3. Lower each term: weighted-sum patterns become fused term
   operations; general expressions become vectorized bytecode
   (each instruction is a loop over an execution block, as measured
   in the spike). Filters lower to mask computation.
4. Report a compile-time cost estimate per candidate.

Execution:

- Internal block size 8192; reusable buffers owned by an execution
  context, so steady-state ranking allocates nothing per chunk
  beyond the output. (A goal with a benchmark check, stated as
  such — not a promise until measured in v0.1.)
- Missing/non-finite handling is folded into column loading and
  mask computation, not a separate pass.
- Top-K is a bounded heap with a threshold check; most candidates
  cost one comparison after scoring.
- **Parallelism stays deferred past v0.1** (**settled** scope,
  spike-supported): it hurt at 10k and helped from ~100k. When
  added, it sits behind a size threshold with deterministic merge,
  and changes no semantics in this document.

## 9. Explanation semantics

**Settled:** explanation is opt-in per request (`explain` flag),
with a caller-set cap on documented rejections; the fast path
returns ranking and scores only.

**Proposed** exact semantics:

- For each returned item: one entry per term — term name, weight,
  raw expression value, contribution. Contributions summed in
  declared term order equal the item's score **bitwise**, because
  explanation re-evaluates through the scalar oracle with the same
  operation order. An explanation that does not add up is a bug,
  and a test asserts it.
- For excluded items: up to the caller's cap, in input order, the
  item ID and the first failing filter's name — or
  `MissingField(field)`, `NonFiniteScore` where those are the cause.
  During streaming, the engine retains bounded snapshots (ID + field
  values) for at most `cap` rejected items; memory cost is
  `cap × fields`, known before the request runs.
- Explanation cost is bounded by `O((K + cap) × nodes)` scalar
  re-evaluation plus snapshot retention. It is measured in v0.1
  benchmarks with `explain` on and off; the spike did not measure
  it, so no number is claimed here.
- Field values of returned/rejected items are **not** echoed by
  default. Explanation says which rule did what; echoing caller data
  back is a separate, explicit option if ever needed.

## 10. Errors

Compile-time errors (plan creation fails, nothing ranks):
unknown field, type mismatch, undeclared parameter, duplicate term
or field name, bound exceeded, non-finite constant, unknown
`ast_version` or node type, schema fingerprint mismatch.

Request-time errors (the request fails, no partial ranking):
chunk column count/length mismatch against the schema, missing or
mistyped parameter binding, `K` out of bounds, category code not in
the schema dictionary.

Not errors: empty input, `K` above eligible count, missing values
(policy applies), non-finite inputs (sanitized and counted),
non-finite scores (excluded and counted). The distinction matters:
data conditions are reported in output statistics; contract
violations fail loudly. Nothing fails silently, and nothing is
coerced silently.

Every error carries a stable machine-readable code plus a human
message naming the field/term/parameter involved.

## 11. Testing and conformance

The definition's standard — ready and error-free, honest status —
applied to this design:

- **Oracle property tests:** random schemas, rule ASTs, parameters,
  and candidate data; vectorized engine output must equal the scalar
  oracle bitwise (IDs, order, scores), for many chunkings of the
  same input, including chunk size 1 and single-chunk.
- **Explanation tests:** contributions sum bitwise to scores;
  rejection reasons match first-failing-filter semantics; caps are
  respected exactly.
- **Conformance vectors:** a published set of (schema, AST,
  parameters, candidates) → exact expected output, run in CI on
  Linux, Windows, and macOS. This is the evidence behind the
  cross-platform determinism claim; without it, the claim is not
  made.
- **Validation fuzzing:** malformed ASTs/schemas must produce
  compile errors, never panics. A panic on caller input is a defect
  class of its own.
- **Edge cases by name:** empty input, all filtered out, `K` > n,
  ties at the K boundary, duplicate IDs, missing values under each
  policy, NaN/inf inputs, extreme weights, category codes at
  dictionary bounds, timestamps in the future (negative age clamps
  decay at 1 — **proposed**, stated here so it is a decision, not
  an accident).

## 12. Benchmark contract for v0.1

Per the definition: real numbers, full conditions, no promises.
**Proposed** minimum published set:

- Sizes 10k / 100k / 1M candidates; K = 20 and K = 100.
- Rule tiers: simple weighted sum; full (filter + decay + category
  match + conditional boost); wide (32 fields, 16 terms).
- Input paths measured end-to-end: direct columnar, and the
  row/struct adapter including conversion.
- `explain` off and on (cap 100).
- Deterministic default mode; `fast_math` shown separately if
  shipped, never blended into the headline numbers.
- Machine, OS, CPU, compiler version, and flags named. Numbers from
  a shared VM are labelled as such and are not headline claims —
  the spike's numbers are internal evidence, not marketing.

## 13. Rust API sketch (provisional names)

```rust
let schema = Schema::builder()
    .float("similarity")
    .timestamp("created_at")
    .category("kind", ["memory", "note", "task"])
    .int("stock")
    .build()?;

let rules = RuleSet::builder("memory-ranking", "2026-12-30.1")
    .param_timestamp("now")
    .param_category_set("interests")
    .filter("in-stock", gt(field("stock"), constant(0.0)))
    .term("similarity", 0.5, field("similarity"))
    .term("recency", 0.3, recency("created_at", param("now"), hours(168)))
    .term("match", 0.2, category_match("kind", param("interests")))
    .build()?;

let plan = Plan::compile(&schema, &rules)?;      // all validation here
let mut ctx = plan.context();                    // reusable buffers
let out = ctx.rank(chunks, &params, RankOptions { k: 20, explain: true, rejection_cap: 100 })?;
```

The builder is a convenience that produces the same AST as the JSON
form; there is one semantics, two spellings. A typed derive layer
over user structs is SDK convenience above this, per the definition,
and changes no semantics here.

## 14. Decisions approved by the owner

Approved on 2026-12-30. These decisions are settled:

1. **Determinism default:** bitwise cross-platform determinism with
   douil's own deterministic math functions, accepting the measured
   decay cost and optimizing it vectorized; `fast_math` (libm) is an
   explicit opt-in recorded in output. *Alternative:* scope the
   guarantee to same-platform and use libm by default — faster,
   weaker category claim. Recommendation: deterministic default.
2. **Precision:** f64 scoring in v0.1; f32 scoring deferred as a
   possible explicit mode later, despite being fastest in the spike.
3. **Field types:** `Category` (dictionary-coded) and `Timestamp`
   (epoch ms, `now` as request parameter) are in v0.1, alongside
   `Float`, `Int`, `Bool`.
4. **Input contract:** columnar chunks are the core contract; row
   input is a measured convenience adapter. Stable `u64` IDs are
   required.
5. **Missing values:** per-field policy (`Zero` / `Exclude` /
   `Default`), defaulting to `Zero` in score terms and `Exclude`
   in filters; NaN/inf inputs are sanitized to missing and counted.
6. **Rule shape:** filters + named weighted terms; boosts are
   conditional terms; no general division in v0.1; normalization
   only through declared-reference functions.
7. **Serialization:** canonical JSON for schema and AST in v0.1,
   explicit `ast_version`, unknown nodes are hard errors.
8. **Bounds:** 256 fields, 64 terms, 512 nodes, depth 16, category
   set 1024, K ≤ 10,000 — refused loudly beyond, never degraded
   silently.

## 15. What remains open after this design

- DSL text syntax (deferred by definition until semantics stabilize;
  this document is that stabilization).
- Python SDK surface and its columnar input (NumPy/Arrow) — designed
  against Sections 4–5, built after the Rust core.
- HTTP/gRPC service shape, request limits from `cost_estimate`,
  and hosted pricing (deferred by definition).
- CLA for external contributions (decide before the first one).
- Rule simulation/diff and dead/conflicting-rule detection
  (commercial tier; the named-term AST in Section 5 is designed so
  these are possible without semantic changes).
- Parallel execution above ~100k candidates (semantics already
  fixed here; implementation deferred).

## 16. Acceptance gate

This design was accepted by the owner on 2026-12-30 without
amendments. Acceptance opens no implementation by itself: building
the v0.1 core is the next gate, opened explicitly, with its own
definition of done drawn from Sections 11–12.

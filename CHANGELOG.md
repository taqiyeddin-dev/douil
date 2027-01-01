# Changelog

## v0.2.0 — 2027-01-01

- Landing page on GitHub Pages, served at https://douil.com.
- Python SDK under `bindings/python/` (PyO3/maturin, abi3): same
  schema, rules, determinism and explanation contract; conformance
  vectors verified bitwise from Python. Published to PyPI as
  `douil` 0.1.0 (abi3 wheels + sdist, Trusted Publishing).
- Human rule DSL (`RuleSet::from_dsl`, Python `RuleSet.from_dsl`)
  per `DSL_DESIGN.md`: 1:1 compilation to the existing AST,
  resource limits enforced during parsing, new stable error code
  `invalid_dsl` with line/column.

## v0.1.0 — 2026-12-30

Initial core implementation, built to the approved definition and
design documents:

- Schema with typed fields (Float, Int, Bool, Category
  dictionary-coded, Timestamp), per-field missing-value policies,
  and a schema fingerprint carried in every output.
- Versioned rule AST: filters plus named weighted terms, typed
  request parameters, declared-reference normalization
  (saturate/log1p/half-life decay/recency), category matching,
  conditionals. No general division; explicit size bounds.
- Canonical JSON serialization for schema and AST with
  `ast_version`; unknown versions/nodes are hard errors.
- Plan compilation with full validation up front; stable error codes.
- Vectorized execution over columnar chunks with streaming top-K;
  row adapter as measured convenience input.
- Deterministic f64 scoring by default with douil's own
  deterministic math; `fast_math` opt-in recorded in output.
- Opt-in explanation: per-term contributions summing bitwise to
  scores, capped rejection reasons.
- Scalar reference evaluator as semantic oracle; randomized
  property tests require bitwise engine/oracle agreement across
  chunkings. Conformance vector v1 included.
- Three sector examples and a benchmark program implementing the
  design's benchmark contract; local results in BENCHMARKS.md,
  labelled as shared-VM internal evidence.

Not included: DSL parser, Python SDK, HTTP/gRPC service,
parallelism, f32 scoring, rule simulation/diff.

### Audit and optimization round (2026-12-30)

Correctness audit found and fixed four real bugs, each pinned by a
regression test in `tests/audit.rs` that failed before the fix:

- Extreme timestamps (`i64::MIN`/`MAX`) overflowed recency age
  arithmetic; now saturating.
- `saturate` of a computed infinity returned NaN; now returns 1,
  as a total normalization function should.
- Unknown supplied request parameters were silently ignored; they
  are now rejected (`invalid_parameters`), so a typo'd parameter
  name cannot silently change rankings. Callers must supply exactly
  the declared parameters.
- A deeply nested builder-constructed AST (100k levels) overflowed
  the stack during validation; validation traversals are now
  iterative and reject it cleanly.

Hardening added: random-AST oracle property tests (40 generated
rule sets), deterministic JSON mutation fuzzing (no panics),
explicit bounds tests. 25 tests passing, clippy clean.

Performance: specialized column load/count/mask/recency/category
loops (match hoisted out of hot loops), cached top-K threshold,
reciprocal multiplication in decay/recency. Full rule at 1M
candidates: 63.0 -> 18.3 ms on the shared VM; wide tier
149.6 -> 22.9 ms. See BENCHMARKS.md for conditions and caveats.

### Fused execution round (2026-12-30)

- Fused execution for common shapes: single-field/category/recency
  terms, conditional boosts on field thresholds, and
  field-vs-constant filters run as one loop into score/mask.
  Bitwise-identical to the bytecode path, including -0.0
  accumulation edges; oracle property tests cover it.
- Conformance vectors v1 and v2 now pin exact score bits
  (v2 covers category match, recency with future-timestamp clamp,
  conditional boost, missing values, NaN sanitization).
- Benchmark program also measures K=100 (essentially equal to
  K=20). 27 tests passing, clippy and rustdoc clean.

### Repository opened (2026-12-30)

Public GitHub repository with CI on Linux, Windows, and macOS
(format, clippy with warnings as errors, tests including pinned
conformance bits, rustdoc), repository metadata and private
vulnerability reporting set, and v0.1.0 published to crates.io.

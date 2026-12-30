# douil — v0.1 Implementation Plan

- **Owner:** Taqiyeddin Maatlia
- **Date:** 2026-12-30
- **Status:** Phases 1–6 completed locally on 2026-12-30; see the
  completion note at the end. Repository/CI/publishing not opened.
- **Gate:** Local implementation only, opened by the owner on
  2026-12-30 ("write the v0.1 implementation plan first, then start
  implementing it locally"). No repository creation, no publishing,
  no crates.io reservation under this gate. Those are separate gates
  requiring explicit approval.
- **Inputs:** `DEFINITION.md` (approved), `DESIGN.md` (approved,
  Section 14 decisions settled), `spike/SPIKE.md` (architecture
  constraint: compile, then execute vectorized over columnar chunks;
  no per-item tree-walking).
- **Language rule:** Code, comments, docs, and commits in English.

## Definition of done for v0.1 (local)

v0.1 is done locally when all of the following are true, verified by
running them, not by inspection alone:

1. The crate builds with zero warnings (`cargo build`, release too).
2. `cargo test` passes in full, including:
   - oracle property tests: vectorized engine output equals the
     scalar reference evaluator bitwise (IDs, order, scores) over
     randomized schemas/rules/data and many chunkings;
   - explanation tests: contributions sum bitwise to scores,
     rejection reasons and caps exact;
   - conformance vectors with fixed expected output;
   - named edge cases from DESIGN.md Section 11;
   - validation tests: malformed schema/AST/JSON produce errors with
     stable codes, never panics.
3. The three sector examples (agent memory, products, files) run
   and print ranked, explained output.
4. Benchmarks run at 10k/100k/1M under the DESIGN.md Section 12
   contract (rule tiers, direct columnar vs row adapter, explain
   on/off, deterministic default mode), with machine and conditions
   stated. Numbers from this shared VM are labelled internal
   evidence, not publishable claims.
5. README states honestly what v0.1 is and is not; CHANGELOG and
   dual MIT/Apache-2.0 licenses carry the owner's full name.
6. Status wording in DEFINITION.md / DESIGN.md / this plan matches
   reality at the end (implemented locally; not published; Windows
   and macOS untested until a repository/CI gate is opened).

Explicitly **not** in v0.1 (per definition/design): DSL text parser,
Python SDK, HTTP/gRPC service, parallelism, f32 scoring mode,
rule simulation/diff, connectors, analytics. `fast_math` is an
opt-in plan flag only, recorded in output metadata.

## Phases

### Phase 1 — Foundations
Crate skeleton; error type with stable codes; schema types
(Float/Int/Bool/Category/Timestamp), missing-value policies,
fingerprint; rule AST (filters + named weighted terms, typed
expressions, request parameters); bounds and compile-time
validation; canonical JSON for schema and AST with `ast_version`;
deterministic math (`exp2`, `log1p`) with accuracy tests against
libm; programmatic builders producing the same AST as JSON.
*Exit:* unit tests for validation, JSON round-trip, math accuracy.

### Phase 2 — Engine
Scalar reference evaluator (semantic oracle); plan compilation
(field/parameter resolution, category codes, vectorized bytecode,
cost estimate); columnar chunk input contract; vectorized execution
over 8192-item blocks with reusable buffers; missing/non-finite
sanitization and counting; streaming top-K with deterministic
(score, ID) ordering; output metadata and statistics.
*Exit:* oracle property tests pass bitwise across chunkings.

### Phase 3 — Explanation and adapters
`explain` flag: per-term contributions via oracle re-evaluation,
bounded rejection snapshots with first-failing-filter reasons and
caller cap; row/struct adapter converting to columnar chunks;
parameter binding validation.
*Exit:* explanation sum/reason/cap tests pass.

### Phase 4 — Hardening tests
Conformance vectors; named edge cases; malformed-input tests
(no panics); bounds enforcement; duplicate-ID and tie-at-boundary
behavior; JSON unknown-version/node rejection.
*Exit:* full `cargo test` green, zero warnings, release build clean.

### Phase 5 — Examples and benchmarks
Three sector examples; benchmark program implementing the
Section 12 contract; run it and record results with conditions in
`BENCHMARKS.md`, labelled with this machine's limits.
*Exit:* examples run; benchmark table produced from a real run.

### Phase 6 — Documentation and status
README (honest scope), CHANGELOG, LICENSE-MIT / LICENSE-APACHE with
owner name, status sweep across DEFINITION.md / DESIGN.md / PLAN.md.
*Exit:* docs match verified reality; report to owner with what is
done, what is untested (Windows/macOS, publishable benchmarks),
and the next gate options (repository, CI matrix, publishing).

## Rules of work

- Each phase ends with its exit tests actually run; a phase is not
  reported done on the strength of code existing.
- Known wrong results are fixed, not documented as accepted
  behavior. Unaddressed gaps are stated explicitly where a reader
  would assume them handled.
- No performance claim without a measured run and stated conditions.
- Stop means halt immediately and report state.


## Completion note (2026-12-30)

All six phases were executed locally in one session. Verified:
zero-warning build and clippy (`-D warnings`), 17 tests passing
(unit, integration, oracle property, conformance vector, doc test),
three examples running with explained output, benchmarks run under
the Section 12 contract with results and limits in BENCHMARKS.md.
Outstanding, explicitly: Windows/macOS untested (no CI yet),
publishable benchmarks not produced (shared VM only), repository
and publishing gates not opened. Known optimization headroom versus
the spike is documented in BENCHMARKS.md rather than hidden.

## Audit and optimization round (2026-12-30)

Owner reopened local work only: improve the tool and verify it is
error-free. A correctness audit found four real bugs (extreme
timestamp overflow, saturate(infinity) = NaN, unknown supplied
parameters silently ignored, stack overflow validating a deeply
nested builder AST); each was pinned by a failing test in
`tests/audit.rs`, fixed, and is recorded in CHANGELOG.md. Random-AST
oracle property tests and JSON mutation fuzzing were added
(25 tests total, clippy clean). Hot-path loop specialization then
cut the full-rule 1M benchmark from 63.0 ms to 18.3 ms on the shared
VM (BENCHMARKS.md). Still local only: no repository, no publishing,
Windows/macOS untested, publishable benchmarks not produced.

## Fused execution round (2026-12-30)

Owner chose further local improvements. Fused single-load terms,
conditional boosts, and field-vs-constant filters (same-session
full-tier 1M roughly 42.1 -> 35.6-38.5 ms on a noisy shared VM);
missing-value counting measured at ~2% and left unfused.
Conformance vectors now pin exact score bits. K=100 benchmarked
(equal to K=20). 27 tests, clippy and rustdoc clean. Still local
only; shared-VM session variation (~2x observed same day) is
documented in BENCHMARKS.md.

## Repository gate opened (2026-12-30)

Owner opened the GitHub gate: public repository, CI on Linux,
Windows, and macOS. crates.io publishing remains a separate gate.

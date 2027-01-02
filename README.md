# douil

[![CI](https://github.com/taqiyeddin-dev/douil/actions/workflows/ci.yml/badge.svg)](https://github.com/taqiyeddin-dev/douil/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/douil.svg)](https://crates.io/crates/douil)
[![docs.rs](https://docs.rs/douil/badge.svg)](https://docs.rs/douil)

**Do ranking well.** A deterministic, stateless prioritization and
re-ranking layer in Rust: it receives a set of candidates from any
existing source, applies dynamic rules to them in memory, returns
the best of them ranked with evidence explaining why, and retains
nothing.

douil is what you use when you must explain why this came first —
to a customer, to an auditor, or to yourself a month later.

It is not a storage system, not a database, not an indexing engine,
and not a replacement for search. It re-ranks a ready-made candidate
set; it does not fetch one. Similarity scores, embeddings, and ML
models live elsewhere and arrive as numbers.

## Status

**v0.2.0, open core, published on crates.io and PyPI.** The core
described below is built and tested, with CI on Linux, Windows,
and macOS.
Published benchmark numbers do not exist yet — local measurements
with full conditions are in `BENCHMARKS.md`, labelled as internal
evidence from a shared VM.

```toml
[dependencies]
douil = "0.2"
```

Project documents: `DEFINITION.md` (what douil is and is not),
`DESIGN.md` (AST and schema semantics, approved),
`spike/SPIKE.md` (performance spike).

## How it works

1. Declare a **schema**: typed fields (`Float`, `Int`, `Bool`,
   `Category` dictionary-coded, `Timestamp`), each with a
   missing-value policy.
2. Declare **rules** as a versioned AST: filters plus named
   weighted terms, with typed request parameters (for example
   `now`, a user's category interests). Rules are data — they can
   change per user or per request without redeploying code, and
   they serialize to canonical JSON.
3. **Compile** schema + rules into an immutable plan. All
   validation errors surface here, never mid-request.
4. **Rank** columnar candidate chunks, streamed, keeping only the
   top-K. Scoring is f64 and deterministic: same schema, rules,
   parameters, and candidate sequence give bitwise-identical
   results on every platform, unless `fast_math` is explicitly
   opted into (recorded in the output).
5. Optionally **explain**: per-term contributions that sum to each
   score bitwise, plus capped rejection reasons naming the first
   failing filter.

```rust
use douil::ast::*;
use douil::{Chunk, Column, Context, ParamValues, Plan, RankOptions, Schema};

let schema = Schema::builder()
    .float("similarity")
    .int("stock")
    .build()?;
let rules = RuleSet::builder("demo", "1")
    .filter("in-stock", gt(field("stock"), constant(0.0)))
    .term("similarity", 1.0, field("similarity"))
    .build()?;
let plan = Plan::compile(&schema, &rules)?;
let mut ctx = Context::new(&plan);
let ids = [1u64, 2, 3];
let similarity = [0.9f64, 0.5, 0.99];
let stock = [5i64, 5, 0];
let chunk = Chunk::new(&ids, vec![Column::float64(&similarity), Column::int(&stock)]);
let out = ctx.rank(
    [chunk],
    &ParamValues::new(),
    RankOptions { k: 2, explain: true, rejection_cap: 10 },
)?;
assert_eq!(out.items[0].id, 1);          // item 3 is out of stock
assert_eq!(out.rejections[0].id, 3);     // reason: filter "in-stock"
```

Examples for the three target sectors are in `examples/`:
`agent_memory.rs`, `products.rs`, `files.rs`, plus `bench.rs`.

## Semantics in brief

- Score is the sum of term contributions in declared order;
  ordering is descending score, ties by ascending stable ID.
- Normalization uses references declared in the rule itself
  (saturation, log, half-life decay) — never dataset-wide
  statistics, so an item's score does not change because new
  competitors arrived.
- Missing values follow the field's declared policy; NaN/infinity
  inputs are sanitized to missing and counted in output statistics.
  Non-finite scores are excluded and counted. Contract violations
  (unknown field, type mismatch, chunk shape) fail loudly with
  stable error codes.
- Request parameters must match the declaration exactly: missing,
  mistyped, or unknown supplied parameters are rejected.
- Bounds are explicit: 256 fields, 64 terms, 512 expression nodes,
  depth 16, K ≤ 10,000. Beyond them, douil refuses rather than
  degrading silently.

## Python

```bash
pip install douil
```

The Python SDK (`bindings/python/`) wraps the same core with the
same determinism and explanation contract.

## Rule DSL

Rules can also be written as text and parsed with
`RuleSet::from_dsl` (Python: `RuleSet.from_dsl`); see
`DSL_DESIGN.md`. Canonical JSON remains the contract.

## What v0.2 does not include

HTTP/gRPC service, parallelism,
f32 scoring mode, rule simulation/diff, connectors, analytics.
These are deferred by design until core semantics stabilize in
real use; see `DEFINITION.md` and `DESIGN.md` Section 15.

## License

Dual-licensed under MIT or Apache-2.0, at your option.
Copyright (c) 2026 Taqiyeddin Maatlia.

# douil — Benchmarks (v0.1, local)

## Conditions — read before quoting any number

- **Machine:** shared VM, Intel Xeon Platinum 8321HC @ 1.40 GHz,
  Linux x86_64. This is a slow, noisy, shared CPU. These numbers are
  internal evidence for design decisions, **not publishable claims**.
  Publishable benchmarks require a named, quiet machine (see
  DESIGN.md Section 12) and have not been produced yet.
- **Build:** rustc 1.101.0, release profile (opt-level 3, LTO,
  codegen-units 1), `RUSTFLAGS="-C target-cpu=native"`.
- **Method:** `cargo run --release --example bench`; median of
  101 / 31 / 11 repetitions at 10k / 100k / 1M candidates, K = 20,
  deterministic default mode unless stated. Run-to-run variation within a session is roughly ±10%, but
  session-to-session variation on this shared VM is far larger:
  the same full-tier 1M benchmark measured 18.3 ms in a morning
  session and 36.9 ms later the same day. Absolute numbers here
  are therefore order-of-magnitude evidence; only same-session
  ratios are meaningful.
- **Data:** deterministic synthetic candidates, 6-field schema
  (similarity, timestamp, category, rating, stock, price), f64
  columns. Rule tiers: *simple* = 3 weighted terms with saturation;
  *full* = stock filter + similarity + recency decay + category
  match + conditional boost; *wide* = 32 fields, 16 saturating terms.
- Raw output: `bench-raw.txt`.

## Results (median ms)

| tier / path | 10k | 100k | 1M |
|---|---:|---:|---:|
| simple, columnar, explain off | 0.067 | 0.621 | 6.922 |
| simple, columnar, explain on | 0.072 | 0.637 | 6.811 |
| full, columnar, explain off | 0.143 | 1.708 | 18.318 |
| full, columnar, explain on (cap 100) | 0.162 | 1.715 | 18.468 |
| full, columnar, `fast_math` opt-in | 0.142 | 1.669 | 18.304 |
| full, row adapter end-to-end | 0.627 | 7.710 | not measured* |
| wide (32 fields, 16 terms), columnar | 0.179 | 2.223 | 22.889 |

\* The row representation itself is the memory cost at 1M rows;
the adapter is measured to 100k, where conversion makes end-to-end
time roughly 4.5x direct columnar input. That is the honest
adapter story: columnar input is the fast path by design.

## Reading these numbers honestly

- **Explain is effectively free at these sizes** (within noise):
  it re-evaluates only the returned top-K plus capped rejections
  through the scalar oracle, as designed.
- **Deterministic math now costs nothing measurable** on the
  decay-heavy full tier (18.3 vs 18.3 ms at 1M, within noise),
  after Estrin-form polynomial evaluation and loop specialization
  let the deterministic `exp2` autovectorize. The default remains
  deterministic; `fast_math` is opt-in and recorded in output.
- **Audit-round optimization (2026-12-30, same machine):** the
  first v0.1 numbers were full-tier 63.0 ms and wide-tier 149.6 ms
  at 1M. The cause was per-element type matching in column loads,
  which blocked autovectorization. Hoisting the match out of the
  loops (specialized load/count/mask/recency/category loops,
  cached heap threshold, reciprocal multiplication) brought the
  full tier to 18.3 ms and wide to 22.9 ms — about 3.4x and 6.5x.
  Shared-VM noise means treat the exact ratios as approximate;
  repeated runs agreed within a few percent. Block sizes
  2048/4096/8192/16384 were within noise of each other; 8192 kept.
- For scale against the spike (same machine class, f32 inputs,
  libm decay, no product semantics): its vectorized variant ran
  the similar full rule in 25 ms at 1M and optimized hand-written
  code in 16.8 ms. v0.1 now runs its richer full rule — f64
  columns, deterministic math, validation, missing counting,
  category dictionaries, metadata — in 18.3 ms. No formal
  ratio-versus-hand-written claim is made until publishable
  benchmarks on a named quiet machine exist.
- Absolute scale on this shared CPU, single-threaded: ~0.14 ms at
  10k and ~1.7 ms at 100k for the full rule in the table's session.
  Parallelism remains deferred by design (spike: it helps only
  from ~100k).
- **Fused term/filter round (2026-12-30, later session):**
  single-load terms, category/recency terms, conditional boosts,
  and field-vs-constant filters now execute as one fused loop into
  score/mask instead of materializing intermediate buffers.
  Same-session full-tier 1M: 42.1 ms before, 35.6–38.5 ms after
  (roughly 10–15%; session noise is large). K=100 measured
  essentially equal to K=20 (37.4 vs 36.9 ms), as expected for
  streaming top-K. Missing-value counting was measured at ~2% and
  deliberately not fused.

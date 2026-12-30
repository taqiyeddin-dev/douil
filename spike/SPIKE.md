# douil — Performance Spike Report

- **Date:** 2026-12-30
- **Gate:** Performance spike only, opened by the owner after approving
  `../DEFINITION.md`. Throwaway measurement code. No repository, no
  publishing, and v0.1 implementation has not started.
- **Question:** Can a dynamic-rule ranking engine (schema-declared fields,
  serializable AST rules, streaming top-K) stay close to hand-written
  ranking code at 10k / 100k / 1M candidates — and which execution
  strategy does that require?

## Method

- Machine: shared VM, Intel Xeon Platinum 8321HC @ 1.40 GHz, 4 vCPUs
  visible. This is a slow, noisy, shared CPU: absolute numbers are a
  floor, not publishable benchmark claims. Ratios between variants
  measured interleaved on the same machine are the real output.
- Toolchain: rustc 1.101.0, release profile (opt-level 3, LTO,
  codegen-units 1), `target-cpu=native`. No external crates.
- K = 20, chunk = 8192, schema = 6 numeric fields (one unused by the
  rules, for realistic width). Values are f32 inputs, f64 scoring
  (except the exploratory f32 variant).
- Data: deterministic PRNG; similarity/match uniform, age skewed recent
  over 30 days, rating 1–5, 15% out of stock. Each variant received data
  already laid out in its own format; conversion cost is **not** measured
  (see limits).
- Two rule scenarios:
  - **full:** `exclude stock == 0; score = 0.5*similarity
    + 0.3*recency(age_hours, half-life 168h) + 0.2*match
    + (0.1 if rating >= 4.5)`
  - **simple:** `exclude stock == 0; score = 0.5*similarity
    + 0.3*match + 0.04*rating` (no transcendental function, so
    interpreter overhead cannot hide behind `exp2`)
- Timing: interleaved rounds with rotating variant order, median of
  101 / 31 / 11 repetitions at 10k / 100k / 1M. A second full run
  reproduced the same ordering; medians moved by ~5% typically.
- Correctness gate before any timing: every exact variant must return
  the identical top-K IDs in the identical order with bitwise-identical
  scores as the hand-written reference. All passed, at every size and
  scenario. Approximate variants (deterministic `exp2` approximation)
  required identical IDs and score difference < 1e-9; observed maximum
  difference was 2.7e-14. The exploratory f32 variant is not gated; its
  top-K overlap with the reference was 20/20 at every size and scenario,
  with maximum score difference ~1e-7.

## Results (median ms, primary run)

Full scenario:

| variant | 10k | 100k | 1M | vs hand-written top-K at 1M |
|---|---:|---:|---:|---:|
| handwritten-sort (naive) | 0.694 | 5.940 | 68.815 | 4.09x slower |
| handwritten-topk (optimized) | 0.209 | 1.642 | 16.821 | 1.00x |
| douil-ast (tree-walking) | 0.861 | 7.024 | 76.066 | 4.52x slower |
| douil-bytecode (scalar) | 0.701 | 5.148 | 54.718 | 3.25x slower |
| douil-fused (scalar terms) | 0.364 | 2.730 | 28.058 | 1.67x slower |
| **douil-vec-columnar** | **0.265** | **2.255** | **25.226** | **1.50x slower** |
| douil-vec-fused-f32 (exploratory) | 0.243 | 1.991 | 21.821 | 1.30x slower |
| douil-vec-fused-par4 | 0.503 | 1.873 | 10.765 | 0.64x (4 threads) |

Simple scenario:

| variant | 10k | 100k | 1M | vs hand-written top-K at 1M |
|---|---:|---:|---:|---:|
| handwritten-sort (naive) | 0.583 | 5.199 | 62.316 | 8.04x slower |
| handwritten-topk (optimized) | 0.090 | 0.818 | 7.752 | 1.00x |
| douil-ast (tree-walking) | 0.502 | 4.100 | 43.784 | 5.65x slower |
| douil-bytecode (scalar) | 0.375 | 3.110 | 31.555 | 4.07x slower |
| douil-fused (scalar terms) | 0.225 | 1.882 | 19.145 | 2.47x slower |
| **douil-vec-columnar** | **0.132** | **1.325** | **14.824** | **1.91x slower** |
| douil-vec-fused-f32 (exploratory) | 0.132 | 1.192 | 13.990 | 1.80x slower |
| douil-vec-fused-par4 | 0.463 | 1.151 | 6.920 | 0.89x (4 threads) |

Raw output of all 15 variants: `run3-raw.txt` (primary) and
`run4-raw.txt` (repeat). Earlier partial runs: `run1-raw.txt`,
`run2-raw.txt`.

## Findings

1. **A tree-walking AST interpreter is a dead end.** 4.5–5.7x slower
   than optimized hand-written code, and no faster than naive
   hand-written sort. The AST is the contract; it must be compiled
   before execution, never interpreted per item.
2. **Scalar bytecode is not enough either** (3.3–4.1x). Per-item
   instruction dispatch dominates when the rule itself is cheap.
3. **Fused weighted terms** (flattening the score sum into single
   operations, with bytecode fallback for anything unmatched) cut the
   gap to 1.7–2.5x scalar. This compilation step is worth keeping.
4. **Vectorized execution over columnar chunks is the winning
   strategy.** Compiling the AST to bytecode and running each
   instruction as a simple loop over a chunk of columnar data is the
   best exact-f64 single-threaded variant: 1.27–1.91x slower than
   optimized hand-written Rust, and 2.6–4.2x faster than the naive
   hand-written sort most developers actually write. Absolute times on
   this slow shared CPU, full scenario: ~0.27 ms at 10k, ~2.3 ms at
   100k, ~25 ms at 1M.
5. **Columnar storage only wins when execution is vectorized.**
   Per-item columnar access was slightly worse than row-major. The
   data model and the execution model are one decision, not two — and
   columnar chunks also align with Python/Arrow-style input later.
6. **f32 scoring is faster but is a semantics decision, not just an
   optimization.** The exploratory f32 variant was the fastest
   single-threaded douil variant and matched the reference top-K
   exactly on this data, but score precision (~1e-7 differences),
   tie frequency, and explanation arithmetic all change. Not adopted
   by this spike; decide explicitly in the design document.
7. **Parallelism helps only above a threshold.** Four threads hurt at
   10k (spawn/merge overhead), helped at 100k, and at 1M brought the
   full scenario to ~11 ms. That beats single-threaded hand-written
   code, but hand-written code can parallelize too, so this is not a
   superiority claim. Exact scaling on a shared VM is noisy; the
   threshold (~100k) is the usable result. This confirms the v0.1
   decision to defer parallelism unless measurement demands it:
   single-threaded numbers are already credible, and parallelism can
   be added behind a size threshold later without changing semantics,
   because the merge is deterministic.
8. **Deterministic decay costs speed on this machine.** A pure-IEEE
   `exp2` approximation (max relative error 3.1e-11 vs libm, identical
   top-K) was ~35–45% slower than libm `exp2` in the decay-heavy
   scenario. But libm results are not guaranteed bit-identical across
   platforms, which conflicts with the cross-platform determinism
   contract in the definition. The design document must choose:
   own deterministic math functions and pay the cost (possibly
   recovered with a lower-degree or vectorized polynomial — untested),
   or scope the determinism contract (same platform/surface, or a
   stated tolerance). This is now a known, priced decision instead of
   a hidden one.

## Verdict

The performance hypothesis survives, with an architecture constraint:
**compile the AST, execute vectorized over columnar chunks, keep only
the streaming top-K.** Under that strategy douil is within ~1.3–1.9x
of optimized hand-written Rust while adding dynamic rules and
explanation, and several times faster than naive hand-written ranking.
An interpreter-based design would have failed the hypothesis; that is
what the spike was for.

## What this spike does not prove

- **Conversion cost.** Data was pre-laid-out per variant. If callers
  must convert structs/dicts into columnar chunks, that cost can eat
  the gain. The input contract must make the fast layout the natural
  one, and v0.1 benchmarks must measure end-to-end.
- **Explain cost.** Not measured. Re-evaluating only the returned
  top-K for contribution breakdowns should be negligible, and
  rejection reasons are capped, but that is reasoning, not measurement.
- **Wider schemas and richer rules** (more fields, category/string
  matching, nested conditions): untested. Overhead ratios will move.
- **Other platforms** (ARM64, Windows, macOS) and publishable numbers:
  this shared VM cannot produce them. v0.1 benchmarks need a named,
  quiet machine and full conditions, per the definition.
- **Python and gRPC surfaces:** data movement there remains the
  make-or-break risk named in the definition; nothing here measures it.

## Implications for the AST/schema design document

1. AST compiles to an execution plan; no per-item tree-walking, ever.
2. Core input contract is columnar chunks; row/struct input is a
   convenience conversion whose cost is stated and measured.
3. Fused-term compilation for weighted sums, bytecode/vectorized
   fallback for general expressions.
4. Decide f32 vs f64 scoring semantics explicitly.
5. Decide the determinism contract scope vs deterministic math cost.
6. Parallelism behind a ~100k threshold, deterministic merge; may stay
   deferred past v0.1 on this evidence.

## Reproduce

```sh
cd spike
RUSTFLAGS="-C target-cpu=native" cargo build --release
./target/release/douil-spike
```

# douil Python SDK — design

Status: approved by owner 2027-01-01 after adversarial review
the same day (pending-publisher prerequisite, label conversion cost,
buffer mutation contract, exact buffer formats, cross-built wheel
testing limits). Design only; no
implementation until approved.

## Goal

Make douil usable where ranking actually lives. Most candidate sets
are produced in Python services; a Rust-only core cannot be adopted
there. The Python SDK is a thin, honest binding over the same core:
same schema, same rule AST, same determinism and explanation
contract, no second implementation of semantics.

Non-goals for the first Python release: async API, pandas-specific
API, Arrow input, DSL text parser, HTTP/gRPC. Each is a later gate.

## Facts checked 2027-01-01

- The name `douil` is free on PyPI (JSON API returns 404). It is
  reserved only by the first upload.
- PyO3 0.30.1 and maturin 1.16 are current. `abi3-py311` gives one
  wheel per platform serving CPython 3.11 through 3.15; free-threaded
  builds are not covered by abi3 and would build from sdist.
- Supported CPython range proposed: 3.11-3.15 (3.10 reached end of
  life 2026-10-01).

## Package shape

- PyPI project and import name: `douil`. `pip install douil`.
- Source in this repository under `bindings/python/`: a PyO3 crate
  depending on the core crate by path, maturin mixed layout with a
  small pure-Python layer (`douil/__init__.py`, type stubs
  `douil/__init__.pyi`, `py.typed`).
- The core crate stays dependency-light; PyO3 never enters it.
- Version tracks the core version (0.1.x SDK over 0.1.x core);
  a binding-only fix increments the patch with a changelog entry
  stating the core is unchanged.

## API surface (mirrors the Rust builder)

```python
import douil

schema = (douil.Schema.builder()
    .float("similarity").int("stock")
    .category("cat", ["books", "tech", "home"])
    .timestamp("created")
    .build())

rules = (douil.RuleSet.builder("shop", "1")
    .param_timestamp("now")
    .param_category_set("interests")
    .filter("in-stock", douil.gt(douil.field("stock"), douil.constant(0.0)))
    .term("similarity", 0.5, douil.field("similarity"))
    .term("recency", 0.3, douil.recency("created", "now", 168.0))
    .term("match", 0.2, douil.category_match("cat", "interests"))
    .build())

plan = douil.Plan.compile(schema, rules)
ctx = douil.Context(plan)
out = ctx.rank_columns(
    ids=[1, 2, 3],
    columns={"similarity": [0.9, 0.5, 0.99], "stock": [5, 5, 0],
             "cat": ["tech", "books", "tech"],
             "created": [1700000000000, 1699900000000, 1700000000000]},
    params={"now": 1700000000000, "interests": ["tech"]},
    k=2, explain=True, rejection_cap=10)
for item in out.items:
    print(item.id, item.score,
          [(c.term, c.contribution) for c in item.explanation])
for r in out.rejections:
    print("excluded", r.id, r.reason)
print(out.stats)
```

Design rules:

- Names and semantics match Rust one-to-one. Where Python idiom and
  Rust differ, semantics win; the docstring states the contract.
- Schema and rules also load from the canonical JSON
  (`Schema.from_json`, `RuleSet.from_json`) so rules stored by a
  control plane run unchanged in Python.
- Category columns accept labels (strings) in the convenience path
  and dictionary codes (ints) in the columnar path; unknown labels
  are an error naming the field and label, never silently coded.
  Labels always convert (a per-value dictionary lookup), so the
  zero-copy claim applies only to coded columns; the example above
  uses labels for readability and is the convenience form.
- Timestamps are epoch milliseconds (int), matching the core.
  `datetime` convenience is deferred; guessing timezones is worse
  than an explicit integer.
- Missing values: `None` in row/list input; validity is derived.
  NaN/inf floats follow core sanitization and are counted in stats.

## Input paths, in order of honesty

1. **Columnar (the contract):** `rank_columns(ids, columns, ...)`
   where each column is a list, `array('d')`/`array('q')`, or any
   object exposing the buffer protocol with a matching format
   (NumPy arrays included, no NumPy dependency). Formats are exact:
   Float `d`, Int/Timestamp `q`, Category `I`, Bool `?`, ids `Q`.
   A float32 or int32 column is converted once, documented, never
   silently reinterpreted. Contiguous matching buffers are read
   zero-copy under a held buffer export; the caller must not mutate
   a buffer from another thread while ranking reads it (the same
   contract NumPy itself documents for released-GIL operations),
   and this is stated in the docstring. Lists always convert.
2. **Rows (convenience):** `rank_rows(rows, ...)` with dicts or
   tuples; conversion cost documented and benchmarked end-to-end,
   exactly as the Rust row adapter.
3. **Chunked:** both paths accept an iterable of chunks so a caller
   can stream from a cursor without materializing 1M rows.

The benchmark contract from DESIGN.md extends to Python: columnar
zero-copy, columnar from lists, and rows, at 10k/100k/1M, with
conversion cost separated from ranking cost. No headline number
without its path named.

## Execution and threading

- `rank` releases the GIL for the duration of core execution.
  Input buffers are validated and their exports held before release;
  output objects are built after reacquiring it. Chunked iterables
  reacquire the GIL between chunks to pull the next chunk, so a
  slow producer never blocks other Python threads.
- A `Context` is not thread-safe, mirroring Rust; a `Plan` is
  immutable and shareable. This is stated in docstrings, and misuse
  raises instead of corrupting.
- No parallelism inside the core (unchanged from v0.1); Python
  callers parallelize across requests.

## Errors

Core errors map to `douil.DouilError` carrying the stable machine
code (`invalid_schema`, `unknown_field`, ...) as `.code` and the
same human message. Python-side type errors (wrong argument types)
raise `TypeError`/`ValueError` before entering the core. No error
is swallowed; no partial ranking is returned.

## Packaging and release

- Wheels via maturin-action: manylinux and musllinux (x86_64,
  aarch64), macOS (arm64, x86_64), Windows (x86_64), abi3-py311,
  plus sdist. Wheel builds are gated on the three-platform core CI
  plus Python tests on Linux/Windows/macOS. Honest limit: macOS
  x86_64 and Linux aarch64 wheels are cross-built and import-tested
  where a runner exists; a platform with no test run is stated as
  built-but-untested, never implied verified.
- PyPI Trusted Publishing (OIDC) from GitHub Actions, environment
  `release`, same pattern as crates.io. No long-lived PyPI token.
  Because the project does not exist yet, the first upload needs a
  **pending publisher** registered at account level before the
  release workflow runs; it converts to a normal publisher on first
  upload and does not reserve the name until then. A PyPI account
  with two-factor authentication is a prerequisite the owner
  completes once; credentials never pass through chat.
- First upload reserves the name; it happens only on owner approval
  of the release, like every other publish. Name availability is
  rechecked immediately before that upload.

## Testing

- The pinned conformance vectors run from Python and must produce
  bitwise-identical scores to Rust on all three platforms.
- API tests: builders, JSON round-trip, category labels, missing
  values, error codes, GIL release (a second thread makes progress
  during a 1M rank), buffer-protocol input including a NumPy array
  when NumPy is present (optional test dependency).
- Examples: the three sector examples ported to Python.

## Open-core boundary

The basic Python SDK is open (MIT OR Apache-2.0, same as the core):
adoption is its job. Commercial features (rule simulation/diff,
constraints, connectors, audit) would ship as separate advanced
packages later; nothing in the open SDK is crippled to force that.

## Decisions for owner approval

1. Package/import name `douil` on PyPI, source in `bindings/python/`.
2. CPython 3.11-3.15, abi3 wheels, free-threaded from sdist only.
3. API mirrors Rust builders; JSON loading included; no datetime
   convenience in v1.
4. Columnar buffer-protocol input as the contract; rows as
   documented convenience; chunked iterables supported.
5. Basic SDK open under MIT OR Apache-2.0.
6. PyPI Trusted Publishing; first upload only on explicit approval.

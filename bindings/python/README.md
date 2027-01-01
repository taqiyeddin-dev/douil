# douil for Python

Deterministic, stateless prioritization and re-ranking with
explainable dynamic rules. A thin binding over the Rust core: same
schema, same rule AST, same determinism and explanation contract.

## Install

```bash
pip install douil
```

Requires Python 3.11+. Wheels are abi3: one wheel per platform
(Linux glibc/musl x86_64 and aarch64, macOS arm64 and x86_64,
Windows x64), plus an sdist. The design is in
`PYTHON_SDK_DESIGN.md` at the repository root.

## Install from source

Requires Python 3.11+ and a Rust toolchain.

```bash
cd bindings/python
python -m venv .venv
source .venv/bin/activate
pip install maturin
maturin develop --release
python -m unittest discover -s tests -v
python examples/products.py
```

## Example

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

## Input paths

- `rank_columns(ids, columns, params, ...)` — the columnar
  contract. Each column is a list/tuple (converted; `None` is a
  missing value; category fields accept labels or codes) or a
  buffer-protocol object (for example a NumPy array, with no NumPy
  dependency). Exact buffer formats are read zero-copy: Float `d`,
  Int/Timestamp `q`, Category `I`, Bool `?`, ids `Q`. Other numeric
  formats (float32 `f`, int32 `i`, ...) are converted once.
  Category label lists always convert through the dictionary, so
  zero-copy applies to coded columns.
- `rank_rows(rows, params, ...)` — convenience: dicts with `id`
  plus field values. Conversion cost is part of the call.
- `rank_chunks(chunks, params, ...)` — an iterable of
  `(ids, columns)` pairs, ranked as one request with results
  identical to a single chunk.

Ranking releases the GIL. Do not mutate a buffer from another
thread while ranking reads it. A `Context` is not thread-safe (use
one per thread); a `Plan` is immutable and shareable.

Timestamps are epoch milliseconds (int). Schema and rules also load
from the canonical JSON (`Schema.from_json`, `RuleSet.from_json`),
so rules stored by a control plane run unchanged.

Errors from the core raise `douil.DouilError` with a stable `.code`
(for example `"unknown_field"`, `"invalid_parameters"`). Wrong
Python argument types raise `TypeError`/`ValueError`.

Name mapping: the Rust helpers `and`, `or`, and `not` are Python
keywords, so they are exposed as `and_`, `or_`, and `not_`.
Everything else mirrors the Rust builder names one-to-one.

## License

MIT OR Apache-2.0. Copyright (c) 2026 Taqiyeddin Maatlia.

The sdist is self-contained: maturin packages the repository root,
so the core crate the binding depends on by path is included and
`pip install --no-binary douil douil-0.1.0.tar.gz` builds without
the repository checkout (a Rust toolchain is still required).
`LICENSE-MIT` and `LICENSE-APACHE` in this directory are copies of
the repository-root license files, kept here so wheels carry them;
keep them in sync with the root copies.

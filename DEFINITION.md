# douil — Project Definition

- **Owner:** Taqiyeddin Maatlia
- **Date:** 2026-12-30
- **Status:** Definition approved by the owner on 2026-12-30. A performance spike was opened and completed the same day (findings in `spike/SPIKE.md`); it is throwaway measurement code. An AST and schema semantics design document (`DESIGN.md`) was drafted and approved by the owner the same day, settling its proposed decisions. v0.1 core implementation was opened by the owner and completed locally on 2026-12-30 (see PLAN.md and BENCHMARKS.md): schema, AST, validation, JSON, vectorized columnar engine, explanation, examples, benchmarks, and tests passing locally. The repository was opened publicly on GitHub on 2026-12-30 with CI on Linux, Windows, and macOS. Publishing to crates.io remains a separate gate requiring explicit approval.
- **Name:** douil, from "Do well". The douil.com domain is owned by the project owner.
- **Relation to other projects:** Fully independent. Not part of VOLDBASE, not part of kawim.
- **Language rule:** The project is entirely in English — documentation, code, comments, commits, and public text. Conversation about it may be in Arabic.

## 1. The idea in one sentence

douil is a deterministic, stateless prioritization / re-ranking layer: it receives a set of candidates from any existing source, applies dynamic rules to them in memory in real time, returns the best of them ranked with evidence explaining why, and then retains nothing.

It is not a storage system, not a database, not an indexing engine, and not a replacement for search. It re-ranks a ready-made candidate set; it does not fetch one.

## 2. Positioning

douil does not compete with search engines at search, nor with semantic re-ranking models at understanding meaning. It owns one narrow category:

> **A deterministic ranking layer that proves why it ranked the way it did.**

- Explanation is a formal contract, not a side feature: every result carries each rule's contribution, every excluded item carries its exclusion reason, and the rule version used is recorded.
- Re-running the same inputs and rules yields the same result, on every platform and surface (Rust, Python, and over gRPC).
- Rule simulation before publishing: try a new rule version against yesterday's data, diff the two rankings, see exactly which items moved and why, and detect dead or conflicting rules through static analysis.
- Performance is measured and published with its conditions, never promised.
- Zero infrastructure: an embedded library that just works — no server, no index, no data migration.

The sentence the market should say about it: "douil is what you use when you must explain why this came first — to a customer, to an auditor, or to yourself a month later."

## 3. Audience

A general tool for any system, not built first for one sector. The core knows nothing about memories or products; it knows items, fields, and rules only. Examples and documentation are sector-specific to offset the risk of generality, with at least three examples:

1. An AI agent re-ranking its memories by similarity, recency, and content type.
2. An e-commerce platform re-ranking products for one specific user's context.
3. A file system re-ranking search results by name, type, date, and size.

## 4. Form and architecture

- **A library/SDK is the core**, embedded in the caller's process. This is a condition of the speed promise: network round-trips and data serialization can consume the entire performance gain.
- **An HTTP/gRPC service is an optional layer** over the same core, for languages other than Rust or for centralized deployment. A thin wrapper, not a second engine.
- **Rules are serializable from day one**, so their contract is one and the same in-process and over the wire.
- **Stateless between requests:** the same inputs and rules always yield the same result, including tie-breaking by stable ID.
- **Streaming core:** candidates are consumed in chunks, keeping only the current top-K. The single-batch interface is a convenience wrapper over it (streaming with one chunk).
- **Design scale:** up to one million candidates per request. Parallelism behind a size threshold (below it, one thread is faster), columnar input in Python so data conversion does not eat the speed gain, and streaming over gRPC for large volumes.

## 5. Data model

- **The core contract is dynamic:** a schema declared once (field names and types), and items carrying values conforming to that schema.
- Field names are interned to numeric IDs once; values are arrays ordered by the schema. No `HashMap<String, Value>` per item.
- Rules are validated against the schema before ranking, so errors surface early, not mid-request.
- **A typed layer in the Rust SDK** (trait or derive) converts the user's struct into the core contract, so each language's experience fits it while the core stays one.

## 6. Rule language

- **A full language with conditions and logic**, not weights only: weighted signals, hard filters (exclusion), boost/penalty, and conditions.
- **A human DSL that compiles to an AST, and the AST is the single official contract**, versioned: it is what crosses the wire, what the SDK builder generates, and what the engine validates.
- AST semantics are fixed before the parser is built.
- **Strict safety bounds:** an expression language, not a programming language. No loops, no I/O, no free-form user functions, and cost bounded in advance (limits on expression depth and node count). Any rule of unbounded cost is a potential DoS hole, especially through the service.
- **Normalization by a reference declared in the rule itself** (a known range, time decay, saturation), never by whole-dataset statistics: an item's score must not change merely because new competitors arrived, and streaming cannot know the maximum before seeing everything. Weights without normalization are meaningless.

Illustrative DSL syntax (not final):

```text
exclude if stock == 0
score = 0.5 * similarity
      + 0.3 * recency(created_at, half_life: 7d)
      + 0.2 * match(category, user.interests)
boost 0.1 if rating >= 4.5
```

## 7. Output and explanation

- Default: ranking and final scores only, at maximum speed (the fast top-K path).
- **An opt-in explain flag per request:** per-rule contribution breakdown for every returned item, and exclusion reasons for rejected items, with a caller-set cap on documented rejections. Always-on explanation would cancel the fast path and generate output larger than the input at large scales.

## 8. Explicit non-goals — what douil will never do

- No storage, no indexing, no data fetching. Candidates arrive ready-made.
- No text search, no embeddings, no ML models. A similarity score is a signal computed elsewhere and delivered as a number.
- No automatic weight learning in the open version. Rules are as the human wrote them, deterministic and reproducible.
- No state between requests.

## 9. Business model: open-core

- **The basic core is open source** under the dual MIT/Apache-2.0 license, at full performance. Speed (parallelism/SIMD) is never withheld from the open version: anyone who tries a deliberately slow build will neither trust nor buy, and will fork instead. The open part's job is adoption and trust, not revenue.
- **Advanced features are commercial.** With a permissive license this means, explicitly: any company may host the core commercially without permission, so the commercial offering must win on features and service, not on a legal lock.
- **First realistic revenue:** an annual commercial license per company/deployment, for rule simulation and version diffing before publishing, result constraints and diversity, ready-made connectors, advanced SDKs, rule analytics and A/B testing, and an audit log.
- **Hosted comes later:** a gRPC service priced by volume (per million candidates ranked) and an enterprise tier (SSO, audit logs, support). It arrives after demand is proven, not before.
- **Rules of the model:** sell a product, not the owner's time (no consulting or bespoke support as core revenue). No pricing before real open adoption; the first company that asks for an advanced feature sets the first price. Every commercial feature must save a team time or compliance risk, or it will not be bought.
- **SDKs:** Rust first, Python the first additional SDK (that is where agent and AI users live). Basic Python is most likely open with its advanced tier commercial, like the core, so adoption in the most important community is not strangled.

## 10. v0.1 open scope

Included:

- Rust core only: schema and dynamic fields, AST rules with conditions, filters, and boost, declared-reference normalization.
- Streaming top-K, full determinism, explain flag with breakdown and exclusion reasons.
- A programmatic builder for constructing rules.
- Three sector examples (agent memory, products, files).
- Published benchmarks with real numbers at 10k, 100k, and 1M candidates, with full measurement conditions (machine, field count, rule count, K). No performance claim without measurement.

Explicitly deferred until core semantics stabilize:

- The DSL text parser.
- The Python SDK.
- The HTTP/gRPC service.
- Parallelism, unless measurement proves it needed in v0.1.

## 11. Competitors and risks

Competitors in order of real danger:

1. **Hand-written code in SQL or Python** — free, present, and trusted. douil beats it only with measured speed, dynamic rules without redeploying code, and complete explanation, together.
2. **Search engines with built-in ranking** (Vespa with full ranking expressions, Elasticsearch with function_score, decay, and rescore, Meilisearch with simpler rules). Heavy storage and indexing systems whose ranking is captive to their data; douil's opening is where the data does not live in a search engine, or where rules change per user and per request.
3. **Nearby libraries** for score fusion and set selection, and model-based re-rankers that solve a different problem (semantic relevance, not deterministic business rules).

The major risks:

- **Adoption:** every developer will ask "why not write it myself?" If douil does not answer in one sentence backed by measurement and example, it will not be used.
- **Generality:** a general core is technically right, but marketing needs a first door; the sector examples are that door.
- **The rule language:** every added power is security, documentation, and testing surface; expression bounds are a condition of survival.
- **Data movement:** at one million candidates, conversion cost in Python or over gRPC can consume the entire speed gain; columnar input and streaming are make-or-break decisions.
- **Permissive open-core:** the only protection is keeping the advanced tier genuinely advanced and developing it fastest.
- **A single owner:** commercial support and SLAs are promises not to make before they can be kept; the model sells a product, not time.

## 12. Deliberately deferred questions

- Final DSL syntax and schema field types in detail (settled when AST semantics are fixed).
- A CLA for external contributions if they are to be folded into the commercial tier (decided before the first external contribution).
- A solution for accepting payments and issuing licenses from Algeria (researched at first revenue).
- Pricing (after real open adoption).
- Actually reserving the package name on crates.io and PyPI happens at first publish; a check on 2026-12-30 found no crate named douil, which does not reserve the name.

## 13. The next gate

No implementation before the owner explicitly opens the gate. The performance measurement spike is done (2026-12-30, `spike/SPIKE.md`): the hypothesis survives only under a compile-then-vectorize architecture — AST compiled to bytecode, executed vectorized over columnar chunks, streaming top-K — which measured within ~1.3–1.9x of optimized hand-written Rust and several times faster than naive hand-written sort, while a tree-walking interpreter measured 4.5–5.7x slower than hand-written and is ruled out. The next candidate step is an AST and schema semantics design document that settles the spike's open decisions (columnar input contract and conversion cost, f32 vs f64 scoring, determinism scope vs deterministic-math cost, explain cost), then building the v0.1 core within the scope above.

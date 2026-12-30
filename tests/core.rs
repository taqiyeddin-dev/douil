use douil::ast::*;
use douil::*;

fn product_schema() -> Schema {
    Schema::builder()
        .float("similarity")
        .timestamp("created_at")
        .category("kind", &["memory", "note", "task"])
        .float("rating")
        .int("stock")
        .build()
        .unwrap()
}

fn product_rules() -> RuleSet {
    RuleSet::builder("ranking", "2026-12-30.1")
        .param_timestamp("now")
        .param_category_set("interests")
        .filter("in-stock", gt(field("stock"), constant(0.0)))
        .term("similarity", 0.5, field("similarity"))
        .term("recency", 0.3, recency("created_at", "now", 168.0))
        .term("match", 0.2, category_match("kind", "interests"))
        .term(
            "boost",
            0.1,
            if_then_else(
                ge(field("rating"), constant(4.5)),
                constant(1.0),
                constant(0.0),
            ),
        )
        .build()
        .unwrap()
}

fn params() -> ParamValues {
    ParamValues::new()
        .set_timestamp("now", 1_767_225_600_000) // 2026-01-01T00:00:00Z
        .set_category_set("interests", &["memory", "task"])
}

fn sample_rows() -> Vec<Row> {
    let now = 1_767_225_600_000i64;
    let hour = 3_600_000i64;
    vec![
        Row {
            id: 1,
            values: vec![
                Some(Value::Float(0.9)),
                Some(Value::Timestamp(now - hour)),
                Some(Value::Category(0)),
                Some(Value::Float(4.8)),
                Some(Value::Int(5)),
            ],
        },
        Row {
            id: 2,
            values: vec![
                Some(Value::Float(0.5)),
                Some(Value::Timestamp(now - 24 * hour)),
                Some(Value::Category(1)),
                Some(Value::Float(3.0)),
                Some(Value::Int(5)),
            ],
        },
        Row {
            id: 3,
            values: vec![
                Some(Value::Float(0.99)),
                Some(Value::Timestamp(now)),
                Some(Value::Category(0)),
                Some(Value::Float(5.0)),
                Some(Value::Int(0)),
            ],
        },
        Row {
            id: 4,
            values: vec![
                Some(Value::Float(0.7)),
                Some(Value::Timestamp(now - 168 * hour)),
                Some(Value::Category(2)),
                Some(Value::Float(4.5)),
                Some(Value::Int(1)),
            ],
        },
    ]
}

#[test]
fn ranking_explain_and_rejections() {
    let plan = Plan::compile(&product_schema(), &product_rules()).unwrap();
    let mut ctx = Context::new(&plan);
    let out = ctx
        .rank_rows(
            &sample_rows(),
            &params(),
            RankOptions {
                k: 3,
                explain: true,
                rejection_cap: 10,
            },
        )
        .unwrap();
    let ids: Vec<u64> = out.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![1, 4, 2]);
    assert_eq!(out.stats.candidates, 4);
    assert_eq!(out.stats.eligible, 3);
    assert_eq!(out.stats.excluded, 1);
    assert_eq!(out.rejections.len(), 1);
    assert_eq!(out.rejections[0].id, 3);
    assert_eq!(
        out.rejections[0].reason,
        RejectionReason::Filter("in-stock".into())
    );
    assert_eq!(out.rule_name, "ranking");
    assert_eq!(out.rule_version, "2026-12-30.1");
    assert!(!out.fast_math);
    // Explanation contributions sum to the score bitwise.
    for item in &out.items {
        let explanation = item.explanation.as_ref().unwrap();
        assert_eq!(explanation.len(), 4);
        let sum: f64 = explanation.iter().map(|c| c.contribution).sum();
        assert_eq!(sum.to_bits(), item.score.to_bits());
    }
    // Item 1: 0.5*0.9 + 0.3*2^(-1/168) + 0.2*1 + 0.1*1
    let expected = 0.5 * 0.9 + 0.3 * (-1.0f64 / 168.0).exp2() + 0.2 + 0.1;
    assert!((out.items[0].score - expected).abs() < 1e-9);
}

#[test]
fn rejection_cap_is_exact() {
    let plan = Plan::compile(&product_schema(), &product_rules()).unwrap();
    let mut ctx = Context::new(&plan);
    let mut rows = sample_rows();
    for id in 10..20 {
        let mut row = rows[2].clone();
        row.id = id;
        rows.push(row);
    }
    let out = ctx
        .rank_rows(
            &rows,
            &params(),
            RankOptions {
                k: 3,
                explain: true,
                rejection_cap: 4,
            },
        )
        .unwrap();
    assert_eq!(out.rejections.len(), 4);
    assert_eq!(out.stats.excluded, 11);
}

#[test]
fn ties_break_by_ascending_id_and_duplicates_keep_input_order() {
    let schema = Schema::builder().float("s").build().unwrap();
    let rules = RuleSet::builder("r", "1")
        .term("s", 1.0, field("s"))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let ids = [9u64, 3, 7, 3];
    let s = [1.0f64, 1.0, 1.0, 1.0];
    let chunk = Chunk::new(&ids, vec![Column::float64(&s)]);
    let out = ctx
        .rank([chunk], &ParamValues::new(), RankOptions::default())
        .unwrap();
    let got: Vec<u64> = out.items.iter().map(|i| i.id).collect();
    assert_eq!(got, vec![3, 3, 7, 9]);
}

#[test]
fn empty_input_and_k_above_eligible() {
    let plan = Plan::compile(&product_schema(), &product_rules()).unwrap();
    let mut ctx = Context::new(&plan);
    let out = ctx
        .rank_rows(
            &[],
            &params(),
            RankOptions {
                k: 100,
                explain: true,
                rejection_cap: 10,
            },
        )
        .unwrap();
    assert!(out.items.is_empty());
    assert_eq!(out.stats.candidates, 0);
    let out = ctx
        .rank_rows(
            &sample_rows(),
            &params(),
            RankOptions {
                k: 100,
                explain: false,
                rejection_cap: 0,
            },
        )
        .unwrap();
    assert_eq!(out.items.len(), 3);
    assert!(out.items[0].explanation.is_none());
    assert!(out.rejections.is_empty());
}

#[test]
fn missing_policies_and_nonfinite_sanitization() {
    // similarity: explicit Default(0.25). stock: used in filter with
    // no explicit policy, so missing stock excludes by design default.
    let schema = Schema::builder()
        .field(
            FieldDef::new("similarity", FieldType::Float)
                .missing(MissingPolicy::Default { value: 0.25 }),
        )
        .int("stock")
        .build()
        .unwrap();
    let rules = RuleSet::builder("r", "1")
        .filter("in-stock", gt(field("stock"), constant(0.0)))
        .term("similarity", 1.0, field("similarity"))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let rows = vec![
        Row {
            id: 1,
            values: vec![None, Some(Value::Int(1))],
        },
        Row {
            id: 2,
            values: vec![Some(Value::Float(f64::NAN)), Some(Value::Int(1))],
        },
        Row {
            id: 3,
            values: vec![Some(Value::Float(0.9)), None],
        },
        Row {
            id: 4,
            values: vec![Some(Value::Float(f64::INFINITY)), Some(Value::Int(1))],
        },
    ];
    let out = ctx
        .rank_rows(
            &rows,
            &ParamValues::new(),
            RankOptions {
                k: 10,
                explain: true,
                rejection_cap: 10,
            },
        )
        .unwrap();
    // 1, 2, 4 all score the default 0.25; tie by ascending ID.
    let ids: Vec<u64> = out.items.iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![1, 2, 4]);
    assert!(out.items.iter().all(|i| i.score == 0.25));
    assert_eq!(out.rejections.len(), 1);
    assert_eq!(
        out.rejections[0].reason,
        RejectionReason::MissingField("stock".into())
    );
    assert_eq!(out.stats.missing_values, 4);
}

#[test]
fn nonfinite_score_is_excluded_and_counted() {
    let schema = Schema::builder().float("x").build().unwrap();
    let rules = RuleSet::builder("r", "1")
        .term("big", 1e308, field("x"))
        .term("neg", -1e308, field("x"))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let ids = [1u64, 2];
    let x = [10.0f64, 0.0];
    let chunk = Chunk::new(&ids, vec![Column::float64(&x)]);
    let out = ctx
        .rank(
            [chunk],
            &ParamValues::new(),
            RankOptions {
                k: 10,
                explain: true,
                rejection_cap: 10,
            },
        )
        .unwrap();
    // Item 1: inf + -inf = NaN score. Item 2: 0.
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.items[0].id, 2);
    assert_eq!(out.stats.nonfinite_scores, 1);
    assert_eq!(out.rejections[0].reason, RejectionReason::NonFiniteScore);
}

#[test]
fn validation_errors_are_loud_and_coded() {
    let schema = product_schema();
    // Unknown field
    let rules = RuleSet::builder("r", "1")
        .term("t", 1.0, field("nope"))
        .build()
        .unwrap();
    let err = Plan::compile(&schema, &rules).unwrap_err();
    assert_eq!(err.code(), "unknown_field");
    // Category field as number
    let rules = RuleSet::builder("r", "1")
        .term("t", 1.0, field("kind"))
        .build()
        .unwrap();
    assert_eq!(
        Plan::compile(&schema, &rules).unwrap_err().code(),
        "type_mismatch"
    );
    // Timestamp field as number
    let rules = RuleSet::builder("r", "1")
        .term("t", 1.0, field("created_at"))
        .build()
        .unwrap();
    assert_eq!(
        Plan::compile(&schema, &rules).unwrap_err().code(),
        "type_mismatch"
    );
    // Filter must be boolean
    let rules = RuleSet::builder("r", "1")
        .filter("f", field("similarity"))
        .term("t", 1.0, field("similarity"))
        .build()
        .unwrap();
    assert_eq!(
        Plan::compile(&schema, &rules).unwrap_err().code(),
        "type_mismatch"
    );
    // Unknown category label
    let rules = RuleSet::builder("r", "1")
        .filter("f", category_eq("kind", "nope"))
        .term("t", 1.0, field("similarity"))
        .build()
        .unwrap();
    assert_eq!(
        Plan::compile(&schema, &rules).unwrap_err().code(),
        "type_mismatch"
    );
    // Undeclared parameter
    let rules = RuleSet::builder("r", "1")
        .term("t", 1.0, param("nope"))
        .build()
        .unwrap();
    assert_eq!(
        Plan::compile(&schema, &rules).unwrap_err().code(),
        "unknown_parameter"
    );
    // Duplicate term name, non-finite weight, bad half-life: builder rejects
    assert!(RuleSet::builder("r", "1")
        .term("t", 1.0, field("similarity"))
        .term("t", 1.0, field("similarity"))
        .build()
        .is_err());
    assert!(RuleSet::builder("r", "1")
        .term("t", f64::NAN, field("similarity"))
        .build()
        .is_err());
    assert!(RuleSet::builder("r", "1")
        .term("t", 1.0, decay(field("similarity"), -1.0))
        .build()
        .is_err());
    assert!(RuleSet::builder("r", "1")
        .term("t", 1.0, saturate(field("similarity"), 0.0))
        .build()
        .is_err());
}

#[test]
fn json_round_trip_and_unknown_version_rejection() {
    let schema = product_schema();
    let rules = product_rules();
    let schema2 = Schema::from_json(&schema.to_json().unwrap()).unwrap();
    let rules2 = RuleSet::from_json(&rules.to_json().unwrap()).unwrap();
    assert_eq!(schema, schema2);
    assert_eq!(rules, rules2);
    assert_eq!(schema.fingerprint(), schema2.fingerprint());

    // Same ranking through JSON-loaded definitions.
    let plan = Plan::compile(&schema2, &rules2).unwrap();
    let mut ctx = Context::new(&plan);
    let out = ctx
        .rank_rows(&sample_rows(), &params(), RankOptions::default())
        .unwrap();
    assert_eq!(out.items[0].id, 1);

    // Unknown ast_version and unknown node are hard errors.
    let bad_version = rules
        .to_json()
        .unwrap()
        .replace("\"ast_version\":1", "\"ast_version\":99");
    assert!(RuleSet::from_json(&bad_version).is_err());
    let bad_node = r#"{"ast_version":1,"name":"r","version":"1","terms":[{"name":"t","weight":1.0,"expr":{"op":"teleport"}}]}"#;
    assert_eq!(
        RuleSet::from_json(bad_node).unwrap_err().code(),
        "invalid_json"
    );
    assert!(RuleSet::from_json("not json").is_err());
    assert!(Schema::from_json("{}").is_err());
}

#[test]
fn chunk_and_parameter_contract_violations() {
    let plan = Plan::compile(&product_schema(), &product_rules()).unwrap();
    let mut ctx = Context::new(&plan);
    // Missing parameters
    let err = ctx
        .rank_rows(&sample_rows(), &ParamValues::new(), RankOptions::default())
        .unwrap_err();
    assert_eq!(err.code(), "invalid_parameters");
    // Wrong parameter type
    let wrong = ParamValues::new()
        .set_number("now", 1.0)
        .set_category_set("interests", &["memory"]);
    assert_eq!(
        ctx.rank_rows(&sample_rows(), &wrong, RankOptions::default())
            .unwrap_err()
            .code(),
        "invalid_parameters"
    );
    // K out of bounds
    assert_eq!(
        ctx.rank_rows(
            &sample_rows(),
            &params(),
            RankOptions {
                k: 0,
                explain: false,
                rejection_cap: 0
            }
        )
        .unwrap_err()
        .code(),
        "invalid_options"
    );
    // Column count mismatch
    let ids = [1u64];
    let sim = [0.5f64];
    let chunk = Chunk::new(&ids, vec![Column::float64(&sim)]);
    assert_eq!(
        ctx.rank([chunk], &params(), RankOptions::default())
            .unwrap_err()
            .code(),
        "chunk_mismatch"
    );
    // Category code out of dictionary range
    let mut rows = sample_rows();
    rows[0].values[2] = Some(Value::Category(99));
    assert_eq!(
        ctx.rank_rows(&rows, &params(), RankOptions::default())
            .unwrap_err()
            .code(),
        "chunk_mismatch"
    );
}

#[test]
fn chunking_does_not_change_result() {
    let plan = Plan::compile(&product_schema(), &product_rules()).unwrap();
    let rows: Vec<Row> = (0..500u64)
        .map(|i| {
            let mut row = sample_rows()[(i % 4) as usize].clone();
            row.id = i;
            if let Some(Value::Float(s)) = &mut row.values[0] {
                *s = ((i * 37) % 100) as f64 / 100.0;
            }
            row
        })
        .collect();
    let owned = OwnedChunk::from_rows(&product_schema(), &rows).unwrap();
    let whole = owned.as_chunk();

    let mut ctx = Context::new(&plan);
    let one = ctx
        .rank(
            [whole.clone()],
            &params(),
            RankOptions {
                k: 20,
                explain: true,
                rejection_cap: 5,
            },
        )
        .unwrap();

    // Same data in chunks of 1, 7, and the rest, via row adapter slices.
    let mut ctx = Context::new(&plan);
    let mut chunks = Vec::new();
    let owned_parts: Vec<OwnedChunk> = [&rows[..1], &rows[1..8], &rows[8..]]
        .iter()
        .map(|part| OwnedChunk::from_rows(&product_schema(), part).unwrap())
        .collect();
    for part in &owned_parts {
        chunks.push(part.as_chunk());
    }
    let many = ctx
        .rank(
            chunks,
            &params(),
            RankOptions {
                k: 20,
                explain: true,
                rejection_cap: 5,
            },
        )
        .unwrap();
    assert_eq!(one.items, many.items);
    assert_eq!(one.rejections, many.rejections);
    assert_eq!(one.stats, many.stats);
}

#[test]
fn fast_math_is_opt_in_and_recorded() {
    let plan = Plan::compile_with_options(
        &product_schema(),
        &product_rules(),
        PlanOptions { fast_math: true },
    )
    .unwrap();
    assert!(plan.fast_math());
    let mut ctx = Context::new(&plan);
    let out = ctx
        .rank_rows(&sample_rows(), &params(), RankOptions::default())
        .unwrap();
    assert!(out.fast_math);
    assert_eq!(out.items[0].id, 1);
}

#[test]
fn conformance_vector_v1() {
    // Fixed input -> fixed expected output. This vector is part of
    // the cross-platform determinism evidence: it must produce these
    // exact IDs and score bits on every platform.
    let schema = Schema::builder().float("a").float("b").build().unwrap();
    let rules = RuleSet::builder("conformance", "v1")
        .term("a", 0.5, field("a"))
        .term("b-decay", 0.3, decay(field("b"), 24.0))
        .term("b-sat", 0.2, saturate(field("b"), 10.0))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let ids = [10u64, 20, 30, 40];
    let a = [0.9f64, 0.1, 0.5, 0.5];
    let b = [0.0f64, 48.0, 24.0, 24.0];
    let chunk = Chunk::new(&ids, vec![Column::float64(&a), Column::float64(&b)]);
    let out = ctx
        .rank(
            [chunk],
            &ParamValues::new(),
            RankOptions {
                k: 4,
                explain: false,
                rejection_cap: 0,
            },
        )
        .unwrap();
    let got_ids: Vec<u64> = out.items.iter().map(|i| i.id).collect();
    assert_eq!(got_ids, vec![10, 30, 40, 20]);
    // Scores checked against independently computed values using
    // libm; deterministic math must agree to <1e-9, and the exact
    // bits are pinned below once verified on the reference platform.
    let expected = [
        0.5 * 0.9 + 0.3 * 1.0 + 0.2 * 0.0,
        0.5 * 0.5 + 0.3 * 0.5 + 0.2 * (24.0 / 34.0),
        0.5 * 0.5 + 0.3 * 0.5 + 0.2 * (24.0 / 34.0),
        0.5 * 0.1 + 0.3 * 0.25 + 0.2 * (48.0 / 58.0),
    ];
    for (item, exp) in out.items.iter().zip(expected.iter()) {
        assert!((item.score - exp).abs() < 1e-9, "{} vs {exp}", item.score);
    }
    // Tie between 30 and 40 is bitwise and broken by ascending ID.
    assert_eq!(out.items[1].score.to_bits(), out.items[2].score.to_bits());
}

#[test]
fn conformance_vector_v1_exact_bits() {
    // Exact score bits, pinned 2026-12-30. Any platform producing
    // different bits breaks the determinism contract.
    let schema = Schema::builder().float("a").float("b").build().unwrap();
    let rules = RuleSet::builder("conformance", "v1")
        .term("a", 0.5, field("a"))
        .term("b-decay", 0.3, decay(field("b"), 24.0))
        .term("b-sat", 0.2, saturate(field("b"), 10.0))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let ids = [10u64, 20, 30, 40];
    let a = [0.9f64, 0.1, 0.5, 0.5];
    let b = [0.0f64, 48.0, 24.0, 24.0];
    let chunk = Chunk::new(&ids, vec![Column::float64(&a), Column::float64(&b)]);
    let out = ctx
        .rank(
            [chunk],
            &ParamValues::new(),
            RankOptions {
                k: 4,
                explain: false,
                rejection_cap: 0,
            },
        )
        .unwrap();
    let bits: Vec<(u64, u64)> = out
        .items
        .iter()
        .map(|i| (i.id, i.score.to_bits()))
        .collect();
    assert_eq!(
        bits,
        vec![
            (10, 0x3fe8_0000_0000_0000),
            (30, 0x3fe1_5151_5151_5152),
            (40, 0x3fe1_5151_5151_5152),
            (20, 0x3fd2_97d5_a0a9_7d5a),
        ]
    );
}

#[test]
fn conformance_vector_v2_exact_bits() {
    // Category match, recency (including future-timestamp clamp),
    // conditional boost, missing values, and NaN sanitization, with
    // exact pinned score bits.
    let schema = Schema::builder()
        .float("sim")
        .timestamp("created")
        .category("kind", &["a", "b"])
        .float("rating")
        .build()
        .unwrap();
    let rules = RuleSet::builder("conformance", "v2")
        .param_timestamp("now")
        .param_category_set("interests")
        .term("sim", 0.5, field("sim"))
        .term("recency", 0.3, recency("created", "now", 168.0))
        .term("match", 0.2, category_match("kind", "interests"))
        .term(
            "boost",
            0.1,
            if_then_else(
                ge(field("rating"), constant(4.5)),
                constant(1.0),
                constant(0.0),
            ),
        )
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let now = 1_767_225_600_000i64;
    let hour = 3_600_000i64;
    let rows = vec![
        Row {
            id: 1,
            values: vec![
                Some(Value::Float(0.9)),
                Some(Value::Timestamp(now - hour)),
                Some(Value::Category(0)),
                Some(Value::Float(4.8)),
            ],
        },
        Row {
            id: 2,
            values: vec![
                None,
                Some(Value::Timestamp(now - 168 * hour)),
                Some(Value::Category(1)),
                Some(Value::Float(3.0)),
            ],
        },
        Row {
            id: 3,
            values: vec![
                Some(Value::Float(f64::NAN)),
                Some(Value::Timestamp(now + 24 * hour)),
                Some(Value::Category(0)),
                None,
            ],
        },
        Row {
            id: 4,
            values: vec![Some(Value::Float(0.5)), None, None, Some(Value::Float(4.5))],
        },
    ];
    let params = ParamValues::new()
        .set_timestamp("now", now)
        .set_category_set("interests", &["a"]);
    let out = ctx
        .rank_rows(
            &rows,
            &params,
            RankOptions {
                k: 4,
                explain: true,
                rejection_cap: 10,
            },
        )
        .unwrap();
    let bits: Vec<(u64, u64)> = out
        .items
        .iter()
        .map(|i| (i.id, i.score.to_bits()))
        .collect();
    assert_eq!(
        bits,
        vec![
            (1, 0x3ff0_c7bd_95dc_7b5e),
            (3, 0x3fe0_0000_0000_0000),
            (4, 0x3fd6_6666_6666_6666),
            (2, 0x3fc3_3333_3333_3333),
        ]
    );
    assert_eq!(out.stats.missing_values, 5);
    assert_eq!(out.stats.eligible, 4);
}

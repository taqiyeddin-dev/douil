//! Audit regression tests: each test here pins a failure mode found
//! by reviewing the v0.1 core for correctness, not features.

use douil::ast::*;
use douil::*;

#[test]
fn extreme_timestamps_do_not_overflow() {
    let schema = Schema::builder().timestamp("created_at").build().unwrap();
    let rules = RuleSet::builder("r", "1")
        .param_timestamp("now")
        .term("recency", 1.0, recency("created_at", "now", 168.0))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let rows = vec![
        Row {
            id: 1,
            values: vec![Some(Value::Timestamp(i64::MIN))],
        },
        Row {
            id: 2,
            values: vec![Some(Value::Timestamp(i64::MAX))],
        },
        Row {
            id: 3,
            values: vec![Some(Value::Timestamp(0))],
        },
    ];
    let params = ParamValues::new().set_timestamp("now", 0);
    let out = ctx
        .rank_rows(&rows, &params, RankOptions::default())
        .unwrap();
    // Future timestamp clamps to recency 1; ancient clamps to 0.
    assert_eq!(out.items[0].id, 2);
    assert_eq!(out.items[0].score, 1.0);
    assert_eq!(out.items[2].id, 1);
    assert_eq!(out.items[2].score, 0.0);
}

#[test]
fn saturate_of_computed_infinity_is_one() {
    let schema = Schema::builder().float("x").build().unwrap();
    let rules = RuleSet::builder("r", "1")
        .term("s", 1.0, saturate(mul(field("x"), field("x")), 10.0))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let ids = [1u64, 2];
    let x = [1e200f64, 1.0];
    let chunk = Chunk::new(&ids, vec![Column::float64(&x)]);
    let out = ctx
        .rank([chunk], &ParamValues::new(), RankOptions::default())
        .unwrap();
    assert_eq!(out.items[0].id, 1);
    assert_eq!(out.items[0].score, 1.0);
}

#[test]
fn unknown_supplied_parameter_is_rejected() {
    let schema = Schema::builder().float("x").build().unwrap();
    let rules = RuleSet::builder("r", "1")
        .param_number("w")
        .term("t", 1.0, mul(field("x"), param("w")))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let ids = [1u64];
    let x = [1.0f64];
    let chunk = Chunk::new(&ids, vec![Column::float64(&x)]);
    // Typo'd parameter name must not be silently ignored.
    let params = ParamValues::new()
        .set_number("w", 1.0)
        .set_number("ww", 2.0);
    let err = ctx
        .rank([chunk], &params, RankOptions::default())
        .unwrap_err();
    assert_eq!(err.code(), "invalid_parameters");
}

#[test]
fn deeply_nested_builder_ast_is_rejected_without_crashing() {
    let mut expr = constant(1.0);
    for _ in 0..100_000 {
        expr = neg(expr);
    }
    let rules = RuleSet {
        ast_version: AST_VERSION,
        name: "r".into(),
        version: "1".into(),
        params: Vec::new(),
        filters: Vec::new(),
        terms: vec![Term {
            name: "t".into(),
            weight: 1.0,
            expr,
        }],
    };
    let result = rules.validate_structure();
    assert!(result.is_err());
    // Dropping a 100k-deep Box chain would itself recurse; the
    // library cannot prevent a caller constructing one, but
    // validation must reject it without stack overflow.
    std::mem::forget(rules);
}

#[test]
fn bounds_are_enforced() {
    // 257 fields
    let mut builder = Schema::builder();
    for i in 0..257 {
        builder = builder.float(format!("f{i}"));
    }
    assert!(builder.build().is_err());
    // 65 terms
    let mut builder = RuleSet::builder("r", "1");
    for i in 0..65 {
        builder = builder.term(format!("t{i}"), 1.0, constant(1.0));
    }
    assert!(builder.build().is_err());
    // Depth 17
    let mut expr = constant(1.0);
    for _ in 0..17 {
        expr = neg(expr);
    }
    assert!(RuleSet::builder("r", "1")
        .term("t", 1.0, expr)
        .build()
        .is_err());
    // >512 nodes: balanced add tree of depth 10 has 2047 nodes but
    // depth is fine; node bound must catch it.
    fn tree(depth: usize) -> Expr {
        if depth == 0 {
            constant(1.0)
        } else {
            add(tree(depth - 1), tree(depth - 1))
        }
    }
    assert!(RuleSet::builder("r", "1")
        .term("t", 1.0, tree(9))
        .build()
        .is_err());
    // Category set above 1024 entries at bind time
    let schema = Schema::builder().category("kind", &["a"]).build().unwrap();
    let rules = RuleSet::builder("r", "1")
        .param_category_set("s")
        .term("t", 1.0, category_match("kind", "s"))
        .build()
        .unwrap();
    let plan = Plan::compile(&schema, &rules).unwrap();
    let mut ctx = Context::new(&plan);
    let labels: Vec<String> = (0..1025).map(|i| format!("l{i}")).collect();
    let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
    let params = ParamValues::new().set_category_set("s", &label_refs);
    let ids = [1u64];
    let kind = [0u32];
    let chunk = Chunk::new(&ids, vec![Column::category(&kind)]);
    assert!(ctx.rank([chunk], &params, RankOptions::default()).is_err());
    // K above bound
    let ids = [1u64];
    let kind = [0u32];
    let chunk = Chunk::new(&ids, vec![Column::category(&kind)]);
    let params = ParamValues::new().set_category_set("s", &["a"]);
    assert!(ctx
        .rank(
            [chunk],
            &params,
            RankOptions {
                k: 10_001,
                explain: false,
                rejection_cap: 0
            }
        )
        .is_err());
}

#[test]
fn json_nonfinite_constant_is_rejected() {
    let json = r#"{"ast_version":1,"name":"r","version":"1","terms":[{"name":"t","weight":1.0,"expr":{"op":"const","value":1e999}}]}"#;
    assert!(RuleSet::from_json(json).is_err());
}

#[test]
fn malformed_json_never_panics() {
    // Deterministic mutation fuzz over valid documents: every input
    // must produce Ok or Err, never a panic.
    let schema = Schema::builder()
        .float("similarity")
        .category("kind", &["a", "b"])
        .build()
        .unwrap();
    let rules = RuleSet::builder("r", "1")
        .filter("f", gt(field("similarity"), constant(0.5)))
        .term("t", 0.5, saturate(field("similarity"), 2.0))
        .build()
        .unwrap();
    let docs = [schema.to_json().unwrap(), rules.to_json().unwrap()];
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for doc in &docs {
        for _ in 0..2000 {
            let mut bytes = doc.clone().into_bytes();
            for _ in 0..(next() % 8 + 1) {
                let pos = (next() as usize) % bytes.len();
                bytes[pos] = (next() % 128) as u8;
            }
            if let Ok(text) = String::from_utf8(bytes) {
                let _ = Schema::from_json(&text);
                let _ = RuleSet::from_json(&text);
            }
        }
        // Truncations at every length
        for len in 0..doc.len() {
            let _ = Schema::from_json(&doc[..len]);
            let _ = RuleSet::from_json(&doc[..len]);
        }
    }
}

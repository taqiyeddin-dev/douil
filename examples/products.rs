//! Example: an e-commerce platform re-ranking products for one
//! user's context. Rules change per user/request without redeploying
//! code; out-of-stock products are excluded with a stated reason.

use douil::ast::*;
use douil::*;

fn main() -> Result<()> {
    let schema = Schema::builder()
        .float("relevance")
        .category("category", &["phones", "laptops", "audio", "home"])
        .float("rating")
        .float("price")
        .int("stock")
        .build()?;
    let rules = RuleSet::builder("product-ranking", "2026-12-30.1")
        .param_category_set("interests")
        .param_number("budget")
        .filter("in-stock", gt(field("stock"), constant(0.0)))
        .term("relevance", 0.5, field("relevance"))
        .term(
            "category-match",
            0.25,
            category_match("category", "interests"),
        )
        .term("rating", 0.15, saturate(field("rating"), 5.0))
        .term(
            "within-budget",
            0.1,
            if_then_else(
                le(field("price"), param("budget")),
                constant(1.0),
                constant(0.0),
            ),
        )
        .build()?;
    let plan = Plan::compile(&schema, &rules)?;
    let mut ctx = Context::new(&plan);

    let rows = vec![
        Row {
            id: 1,
            values: vec![
                Some(Value::Float(0.91)),
                Some(Value::Category(0)),
                Some(Value::Float(4.7)),
                Some(Value::Float(299.0)),
                Some(Value::Int(12)),
            ],
        },
        Row {
            id: 2,
            values: vec![
                Some(Value::Float(0.85)),
                Some(Value::Category(2)),
                Some(Value::Float(4.9)),
                Some(Value::Float(89.0)),
                Some(Value::Int(40)),
            ],
        },
        Row {
            id: 3,
            values: vec![
                Some(Value::Float(0.97)),
                Some(Value::Category(0)),
                Some(Value::Float(4.8)),
                Some(Value::Float(349.0)),
                Some(Value::Int(0)),
            ],
        },
        Row {
            id: 4,
            values: vec![
                Some(Value::Float(0.70)),
                Some(Value::Category(1)),
                Some(Value::Float(4.2)),
                Some(Value::Float(999.0)),
                Some(Value::Int(3)),
            ],
        },
    ];
    let params = ParamValues::new()
        .set_category_set("interests", &["phones", "audio"])
        .set_number("budget", 400.0);
    let out = ctx.rank_rows(
        &rows,
        &params,
        RankOptions {
            k: 3,
            explain: true,
            rejection_cap: 10,
        },
    )?;

    for item in &out.items {
        println!("product {} score {:.4}", item.id, item.score);
        for c in item.explanation.as_ref().unwrap() {
            println!("  {:<16} contribution {:.4}", c.term, c.contribution);
        }
    }
    for rejection in &out.rejections {
        println!("excluded product {}: {:?}", rejection.id, rejection.reason);
    }
    println!("stats: {:?}", out.stats);
    Ok(())
}

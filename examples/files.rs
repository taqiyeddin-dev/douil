//! Example: a file system re-ranking search results by name match,
//! type, recency, and size. The search itself happened elsewhere;
//! douil only re-ranks the candidate set it is given.

use douil::ast::*;
use douil::*;

fn main() -> Result<()> {
    let schema = Schema::builder()
        .float("name_match")
        .category("kind", &["document", "image", "archive", "code"])
        .timestamp("modified_at")
        .int("size_bytes")
        .build()?;
    let rules = RuleSet::builder("file-ranking", "1")
        .param_timestamp("now")
        .param_category_set("wanted_kinds")
        .term("name-match", 0.6, field("name_match"))
        .term("kind-match", 0.2, category_match("kind", "wanted_kinds"))
        .term("recency", 0.15, recency("modified_at", "now", 720.0))
        .term("size", -0.05, saturate(log1p(field("size_bytes")), 10.0))
        .build()?;
    let plan = Plan::compile(&schema, &rules)?;
    let mut ctx = Context::new(&plan);

    let now = 1_767_225_600_000i64;
    let day = 86_400_000i64;
    let rows = vec![
        Row {
            id: 11,
            values: vec![
                Some(Value::Float(0.95)),
                Some(Value::Category(0)),
                Some(Value::Timestamp(now - day)),
                Some(Value::Int(48_000)),
            ],
        },
        Row {
            id: 12,
            values: vec![
                Some(Value::Float(0.90)),
                Some(Value::Category(2)),
                Some(Value::Timestamp(now - 90 * day)),
                Some(Value::Int(2_400_000_000)),
            ],
        },
        Row {
            id: 13,
            values: vec![
                Some(Value::Float(0.80)),
                Some(Value::Category(3)),
                Some(Value::Timestamp(now - 2 * day)),
                Some(Value::Int(12_000)),
            ],
        },
        Row {
            id: 14,
            values: vec![
                Some(Value::Float(0.65)),
                Some(Value::Category(0)),
                Some(Value::Timestamp(now - 5 * day)),
                Some(Value::Int(900_000)),
            ],
        },
    ];
    let params = ParamValues::new()
        .set_timestamp("now", now)
        .set_category_set("wanted_kinds", &["document", "code"]);
    let out = ctx.rank_rows(
        &rows,
        &params,
        RankOptions {
            k: 4,
            explain: true,
            rejection_cap: 10,
        },
    )?;

    for item in &out.items {
        println!("file {} score {:.4}", item.id, item.score);
        for c in item.explanation.as_ref().unwrap() {
            println!("  {:<12} contribution {:.4}", c.term, c.contribution);
        }
    }
    Ok(())
}

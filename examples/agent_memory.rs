//! Example: an AI agent re-ranking its memories for the current task.
//! Similarity comes from an embedding model elsewhere; douil applies
//! the deterministic business rules and explains the result.

use douil::ast::*;
use douil::*;

fn main() -> Result<()> {
    let schema = Schema::builder()
        .float("similarity")
        .timestamp("created_at")
        .category("kind", &["fact", "preference", "task", "note"])
        .float("importance")
        .build()?;
    let rules = RuleSet::builder("memory-ranking", "1")
        .param_timestamp("now")
        .param_category_set("wanted_kinds")
        .term("similarity", 0.5, field("similarity"))
        .term("recency", 0.3, recency("created_at", "now", 168.0))
        .term("kind-match", 0.2, category_match("kind", "wanted_kinds"))
        .term("importance", 0.1, saturate(field("importance"), 5.0))
        .build()?;
    let plan = Plan::compile(&schema, &rules)?;
    let mut ctx = Context::new(&plan);

    let now = 1_767_225_600_000i64;
    let hour = 3_600_000i64;
    let rows = vec![
        Row {
            id: 101,
            values: vec![
                Some(Value::Float(0.92)),
                Some(Value::Timestamp(now - 2 * hour)),
                Some(Value::Category(1)),
                Some(Value::Float(8.0)),
            ],
        },
        Row {
            id: 102,
            values: vec![
                Some(Value::Float(0.88)),
                Some(Value::Timestamp(now - 30 * 24 * hour)),
                Some(Value::Category(0)),
                Some(Value::Float(3.0)),
            ],
        },
        Row {
            id: 103,
            values: vec![
                Some(Value::Float(0.75)),
                Some(Value::Timestamp(now - hour)),
                Some(Value::Category(2)),
                Some(Value::Float(9.0)),
            ],
        },
        Row {
            id: 104,
            values: vec![
                Some(Value::Float(0.60)),
                Some(Value::Timestamp(now - 12 * hour)),
                Some(Value::Category(3)),
                Some(Value::Float(1.0)),
            ],
        },
    ];
    let params = ParamValues::new()
        .set_timestamp("now", now)
        .set_category_set("wanted_kinds", &["preference", "task"]);
    let out = ctx.rank_rows(
        &rows,
        &params,
        RankOptions {
            k: 3,
            explain: true,
            rejection_cap: 10,
        },
    )?;

    println!(
        "rule {} v{} (schema {})",
        out.rule_name, out.rule_version, out.schema_fingerprint
    );
    for item in &out.items {
        println!("memory {} score {:.4}", item.id, item.score);
        for c in item.explanation.as_ref().unwrap() {
            println!(
                "  {:<12} weight {:.2} raw {:.4} contribution {:.4}",
                c.term, c.weight, c.raw_value, c.contribution
            );
        }
    }
    Ok(())
}

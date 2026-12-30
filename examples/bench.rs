//! Benchmark program implementing the DESIGN.md Section 12 contract:
//! sizes 10k/100k/1M, rule tiers (simple/full/wide), direct columnar
//! vs row adapter end-to-end, explain on/off, deterministic default
//! mode. Run in release mode:
//!
//!   cargo run --release --example bench
//!
//! Numbers are only meaningful with the machine and conditions
//! stated alongside them (see BENCHMARKS.md).

use douil::ast::*;
use douil::*;
use std::hint::black_box;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn median_ms(reps: usize, mut f: impl FnMut() -> u64) -> f64 {
    // Warmup
    black_box(f());
    let mut times = Vec::with_capacity(reps);
    for _ in 0..reps {
        let t0 = Instant::now();
        black_box(f());
        times.push(t0.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    times[times.len() / 2]
}

fn reps(n: usize) -> usize {
    match n {
        10_000 => 101,
        100_000 => 31,
        _ => 11,
    }
}

fn main() -> Result<()> {
    println!("# douil bench raw output");
    println!(
        "os={} arch={}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let now = 1_767_225_600_000i64;

    for &n in &[10_000usize, 100_000, 1_000_000] {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let ids: Vec<u64> = (0..n as u64).collect();
        let similarity: Vec<f64> = (0..n).map(|_| rng.unit()).collect();
        let created: Vec<i64> = (0..n)
            .map(|_| now - (rng.unit().powi(2) * 720.0 * 3_600_000.0) as i64)
            .collect();
        let kind: Vec<u32> = (0..n).map(|_| (rng.next() % 4) as u32).collect();
        let rating: Vec<f64> = (0..n).map(|_| 1.0 + rng.unit() * 4.0).collect();
        let stock: Vec<i64> = (0..n)
            .map(|_| {
                if rng.unit() < 0.15 {
                    0
                } else {
                    1 + (rng.next() % 99) as i64
                }
            })
            .collect();
        let price: Vec<f64> = (0..n).map(|_| 5.0 + rng.unit() * 495.0).collect();

        let schema = Schema::builder()
            .float("similarity")
            .timestamp("created_at")
            .category("kind", &["a", "b", "c", "d"])
            .float("rating")
            .int("stock")
            .float("price")
            .build()?;

        let simple = RuleSet::builder("bench-simple", "1")
            .term("similarity", 0.5, field("similarity"))
            .term("rating", 0.3, saturate(field("rating"), 5.0))
            .term("price", -0.2, saturate(field("price"), 100.0))
            .build()?;
        let full = RuleSet::builder("bench-full", "1")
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
            .build()?;

        let params = ParamValues::new()
            .set_timestamp("now", now)
            .set_category_set("interests", &["a", "c"]);

        let make_chunk = || {
            Chunk::new(
                &ids,
                vec![
                    Column::float64(&similarity),
                    Column::timestamp(&created),
                    Column::category(&kind),
                    Column::float64(&rating),
                    Column::int(&stock),
                    Column::float64(&price),
                ],
            )
        };

        let empty_params = ParamValues::new();
        for (tier, rules, tier_params) in
            [("simple", &simple, &empty_params), ("full", &full, &params)]
        {
            let plan = Plan::compile(&schema, rules)?;
            let mut ctx = Context::new(&plan);
            for explain in [false, true] {
                let options = RankOptions {
                    k: 20,
                    explain,
                    rejection_cap: 100,
                };
                let ms = median_ms(reps(n), || {
                    let out = ctx.rank([make_chunk()], tier_params, options).unwrap();
                    out.items.iter().map(|i| i.id).sum()
                });
                println!(
                    "RESULT n={n} tier={tier} path=columnar explain={explain} k=20 median_ms={ms:.3}"
                );
            }
        }

        // K sensitivity for the full tier (design contract: K=20/100).
        {
            let plan = Plan::compile(&schema, &full)?;
            let mut ctx = Context::new(&plan);
            let options = RankOptions {
                k: 100,
                explain: false,
                rejection_cap: 100,
            };
            let ms = median_ms(reps(n), || {
                let out = ctx.rank([make_chunk()], &params, options).unwrap();
                out.items.iter().map(|i| i.id).sum()
            });
            println!("RESULT n={n} tier=full path=columnar explain=false k=100 median_ms={ms:.3}");
        }

        // fast_math comparison for the full tier: isolates the cost
        // of deterministic math. Never blended into headline numbers.
        {
            let plan = Plan::compile_with_options(&schema, &full, PlanOptions { fast_math: true })?;
            let mut ctx = Context::new(&plan);
            let options = RankOptions {
                k: 20,
                explain: false,
                rejection_cap: 100,
            };
            let ms = median_ms(reps(n), || {
                let out = ctx.rank([make_chunk()], &params, options).unwrap();
                out.items.iter().map(|i| i.id).sum()
            });
            println!("RESULT n={n} tier=full path=columnar explain=false k=20 fast_math=true median_ms={ms:.3}");
        }

        // Row adapter end-to-end (conversion included). Capped at
        // 100k: the row representation itself is the memory cost at
        // 1M, which is part of the honest adapter story.
        if n <= 100_000 {
            let rows: Vec<Row> = (0..n)
                .map(|i| Row {
                    id: ids[i],
                    values: vec![
                        Some(Value::Float(similarity[i])),
                        Some(Value::Timestamp(created[i])),
                        Some(Value::Category(kind[i])),
                        Some(Value::Float(rating[i])),
                        Some(Value::Int(stock[i])),
                        Some(Value::Float(price[i])),
                    ],
                })
                .collect();
            let plan = Plan::compile(&schema, &full)?;
            let mut ctx = Context::new(&plan);
            let options = RankOptions {
                k: 20,
                explain: false,
                rejection_cap: 100,
            };
            let ms = median_ms(reps(n), || {
                let out = ctx.rank_rows(&rows, &params, options).unwrap();
                out.items.iter().map(|i| i.id).sum()
            });
            println!(
                "RESULT n={n} tier=full path=row-adapter explain=false k=20 median_ms={ms:.3}"
            );
        }

        // Wide tier: 32 fields, 16 terms.
        let mut schema_builder = Schema::builder();
        for i in 0..32 {
            schema_builder = schema_builder.float(format!("f{i}"));
        }
        let wide_schema = schema_builder.build()?;
        let mut rules_builder = RuleSet::builder("bench-wide", "1");
        for i in 0..16 {
            rules_builder = rules_builder.term(
                format!("t{i}"),
                1.0 / 16.0,
                saturate(field(format!("f{}", i * 2)), 1.0),
            );
        }
        let wide_rules = rules_builder.build()?;
        let wide_plan = Plan::compile(&wide_schema, &wide_rules)?;
        let wide_cols: Vec<Vec<f64>> = (0..32)
            .map(|_| (0..n).map(|_| rng.unit()).collect())
            .collect();
        let mut ctx = Context::new(&wide_plan);
        let options = RankOptions {
            k: 20,
            explain: false,
            rejection_cap: 100,
        };
        let empty_params = ParamValues::new();
        let ms = median_ms(reps(n), || {
            let chunk = Chunk::new(&ids, wide_cols.iter().map(|c| Column::float64(c)).collect());
            let out = ctx.rank([chunk], &empty_params, options).unwrap();
            out.items.iter().map(|i| i.id).sum()
        });
        println!("RESULT n={n} tier=wide path=columnar explain=false k=20 median_ms={ms:.3}");
    }
    println!("# done");
    Ok(())
}

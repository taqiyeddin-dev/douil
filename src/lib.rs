//! douil — deterministic, stateless prioritization and re-ranking.
//!
//! douil receives a set of candidates from any existing source,
//! applies dynamic rules to them in memory, returns the best of them
//! ranked with evidence explaining why, and retains nothing.
//!
//! It is not a storage system, not a database, not an indexing
//! engine, and not a replacement for search. It re-ranks a ready-made
//! candidate set; it does not fetch one.
//!
//! Core contract (see DESIGN.md in the project repository):
//! - a declared [`Schema`] with typed fields, interned to IDs;
//! - a versioned [`RuleSet`] AST: filters plus named weighted terms;
//! - compilation to an immutable [`Plan`] with all validation up front;
//! - columnar [`Chunk`] input, streamed, keeping only the top-K;
//! - deterministic scoring: same schema, rules, parameters, and
//!   candidate sequence give bitwise-identical results on every
//!   platform, unless `fast_math` is explicitly opted into;
//! - opt-in explanation whose term contributions sum to the score.
//!
//! # Example
//!
//! ```
//! use douil::ast::*;
//! use douil::{Chunk, Column, Context, ParamValues, Plan, RankOptions, Schema};
//!
//! let schema = Schema::builder()
//!     .float("similarity")
//!     .int("stock")
//!     .build()
//!     .unwrap();
//! let rules = RuleSet::builder("demo", "1")
//!     .filter("in-stock", gt(field("stock"), constant(0.0)))
//!     .term("similarity", 1.0, field("similarity"))
//!     .build()
//!     .unwrap();
//! let plan = Plan::compile(&schema, &rules).unwrap();
//! let mut ctx = Context::new(&plan);
//! let ids = [1u64, 2, 3];
//! let similarity = [0.9f64, 0.5, 0.99];
//! let stock = [5i64, 5, 0];
//! let chunk = Chunk::new(
//!     &ids,
//!     vec![Column::float64(&similarity), Column::int(&stock)],
//! );
//! let out = ctx
//!     .rank([chunk], &ParamValues::new(), RankOptions { k: 2, explain: true, rejection_cap: 10 })
//!     .unwrap();
//! assert_eq!(out.items[0].id, 1);
//! assert_eq!(out.rejections[0].id, 3);
//! ```

pub mod ast;
mod data;
mod dsl;
mod engine;
mod error;
mod math;
mod plan;
mod schema;

pub use ast::{Expr, Filter, ParamDef, ParamType, RuleSet, Term, AST_VERSION};
pub use data::{Chunk, Column, ColumnData, OwnedChunk, ParamValue, ParamValues, Row, Value};
pub use engine::{
    Context, RankOptions, RankOutput, RankStats, RankedItem, Rejection, RejectionReason,
    TermContribution, MAX_K,
};
pub use error::{Error, Result};
pub use plan::{Plan, PlanOptions};
pub use schema::{FieldDef, FieldType, MissingPolicy, Schema, SchemaBuilder};

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};

pub const AST_VERSION: u32 = 1;
pub const MAX_TERMS: usize = 64;
pub const MAX_NODES: usize = 512;
pub const MAX_DEPTH: usize = 16;
pub const MAX_CATEGORY_SET: usize = 1024;

/// A typed expression. Every expression is `Number` or `Bool`;
/// type checking happens at plan compilation against the schema.
/// There is no general division and no loops, I/O, or user functions:
/// worst-case cost per candidate is known at compile time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Expr {
    Field {
        name: String,
    },
    Param {
        name: String,
    },
    Const {
        value: f64,
    },
    IsMissing {
        field: String,
    },
    Add {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Sub {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Mul {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Neg {
        expr: Box<Expr>,
    },
    Abs {
        expr: Box<Expr>,
    },
    Min {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Max {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Clamp {
        expr: Box<Expr>,
        lo: f64,
        hi: f64,
    },
    /// x / (x + scale), x clamped below at 0. Declared-reference
    /// normalization: an item's score never depends on competitors.
    Saturate {
        expr: Box<Expr>,
        scale: f64,
    },
    /// log(1 + x), x clamped below at 0.
    Log1p {
        expr: Box<Expr>,
    },
    /// 2^(-age_hours / half_life_hours), negative age clamped to 0.
    Decay {
        expr: Box<Expr>,
        half_life_hours: f64,
    },
    /// Decay of a timestamp field against a `now` request parameter.
    /// Time is an input, never the wall clock.
    Recency {
        field: String,
        now_param: String,
        half_life_hours: f64,
    },
    CategoryMatch {
        field: String,
        param: String,
    },
    CategoryEq {
        field: String,
        label: String,
    },
    And {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Or {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Not {
        expr: Box<Expr>,
    },
    Eq {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ne {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Lt {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Le {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Gt {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ge {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    If {
        cond: Box<Expr>,
        then: Box<Expr>,
        #[serde(rename = "else")]
        else_: Box<Expr>,
    },
}

impl Expr {
    /// Direct children, for iterative traversals. Validation must
    /// never recurse: a caller can construct an arbitrarily deep
    /// expression through the builder, and rejecting it must not
    /// overflow the stack.
    pub(crate) fn children(&self) -> Vec<&Expr> {
        match self {
            Expr::Field { .. }
            | Expr::Param { .. }
            | Expr::Const { .. }
            | Expr::IsMissing { .. }
            | Expr::Recency { .. }
            | Expr::CategoryMatch { .. }
            | Expr::CategoryEq { .. } => Vec::new(),
            Expr::Neg { expr }
            | Expr::Abs { expr }
            | Expr::Clamp { expr, .. }
            | Expr::Saturate { expr, .. }
            | Expr::Log1p { expr }
            | Expr::Decay { expr, .. }
            | Expr::Not { expr } => vec![expr],
            Expr::Add { left, right }
            | Expr::Sub { left, right }
            | Expr::Mul { left, right }
            | Expr::Min { left, right }
            | Expr::Max { left, right }
            | Expr::And { left, right }
            | Expr::Or { left, right }
            | Expr::Eq { left, right }
            | Expr::Ne { left, right }
            | Expr::Lt { left, right }
            | Expr::Le { left, right }
            | Expr::Gt { left, right }
            | Expr::Ge { left, right } => vec![left, right],
            Expr::If { cond, then, else_ } => vec![cond, then, else_],
        }
    }

    pub fn node_count(&self) -> usize {
        let mut count = 0usize;
        let mut stack = vec![self];
        while let Some(expr) = stack.pop() {
            count += 1;
            stack.extend(expr.children());
        }
        count
    }

    pub fn depth(&self) -> usize {
        let mut max = 0usize;
        let mut stack = vec![(self, 1usize)];
        while let Some((expr, depth)) = stack.pop() {
            max = max.max(depth);
            for child in expr.children() {
                stack.push((child, depth + 1));
            }
        }
        max
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    Number,
    Timestamp,
    CategorySet,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamDef {
    pub name: String,
    #[serde(rename = "type")]
    pub param_type: ParamType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    pub name: String,
    pub expr: Expr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Term {
    pub name: String,
    pub weight: f64,
    pub expr: Expr,
}

/// A versioned rule set: filters plus named weighted terms.
/// `score = Σ weight_i * expr_i` in declared term order.
/// A boost is a term whose expression is conditional.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleSet {
    pub ast_version: u32,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<Filter>,
    pub terms: Vec<Term>,
}

impl RuleSet {
    pub fn builder(name: impl Into<String>, version: impl Into<String>) -> RuleSetBuilder {
        RuleSetBuilder {
            name: name.into(),
            version: version.into(),
            params: Vec::new(),
            filters: Vec::new(),
            terms: Vec::new(),
        }
    }

    /// Structural validation that does not need a schema: names,
    /// bounds, finite constants and declared references.
    pub fn validate_structure(&self) -> Result<()> {
        if self.ast_version != AST_VERSION {
            return Err(Error::InvalidRules(format!(
                "unsupported ast_version {}, this build supports {AST_VERSION}",
                self.ast_version
            )));
        }
        if self.name.is_empty() || self.version.is_empty() {
            return Err(Error::InvalidRules(
                "rule set name and version must be non-empty".into(),
            ));
        }
        if self.terms.len() > MAX_TERMS {
            return Err(Error::InvalidRules(format!(
                "rule set has {} terms, maximum is {MAX_TERMS}",
                self.terms.len()
            )));
        }
        let mut nodes = 0usize;
        for (i, p) in self.params.iter().enumerate() {
            if p.name.is_empty() || self.params[..i].iter().any(|q| q.name == p.name) {
                return Err(Error::InvalidRules(format!(
                    "empty or duplicate parameter name '{}'",
                    p.name
                )));
            }
        }
        for (i, f) in self.filters.iter().enumerate() {
            if f.name.is_empty() || self.filters[..i].iter().any(|g| g.name == f.name) {
                return Err(Error::InvalidRules(format!(
                    "empty or duplicate filter name '{}'",
                    f.name
                )));
            }
            nodes += f.expr.node_count();
            check_expr_bounds(&f.expr)?;
        }
        for (i, t) in self.terms.iter().enumerate() {
            if t.name.is_empty() || self.terms[..i].iter().any(|u| u.name == t.name) {
                return Err(Error::InvalidRules(format!(
                    "empty or duplicate term name '{}'",
                    t.name
                )));
            }
            if !t.weight.is_finite() {
                return Err(Error::InvalidRules(format!(
                    "term '{}' has a non-finite weight",
                    t.name
                )));
            }
            nodes += t.expr.node_count();
            check_expr_bounds(&t.expr)?;
        }
        if nodes > MAX_NODES {
            return Err(Error::InvalidRules(format!(
                "rule set has {nodes} expression nodes, maximum is {MAX_NODES}"
            )));
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| Error::InvalidJson(e.to_string()))
    }

    /// Parse the human DSL (see `DSL_DESIGN.md` in the repository)
    /// into this AST, then run the same structural validation as
    /// [`RuleSet::from_json`]. Parse failures carry code
    /// `invalid_dsl` with 1-based line/column; structurally invalid
    /// rule sets fail with `invalid_rules`, exactly as from JSON.
    pub fn from_dsl(text: &str) -> Result<RuleSet> {
        crate::dsl::parse(text)
    }

    pub fn from_json(json: &str) -> Result<RuleSet> {
        let rules: RuleSet =
            serde_json::from_str(json).map_err(|e| Error::InvalidJson(e.to_string()))?;
        rules.validate_structure()?;
        Ok(rules)
    }
}

fn check_expr_bounds(root: &Expr) -> Result<()> {
    // Iterative: see Expr::children for why validation never recurses.
    let mut stack = vec![(root, 1usize)];
    while let Some((expr, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return Err(Error::InvalidRules(format!(
                "expression depth exceeds maximum {MAX_DEPTH}"
            )));
        }
        match expr {
            Expr::Const { value } if !value.is_finite() => {
                return Err(Error::InvalidRules(
                    "non-finite constant in expression".into(),
                ));
            }
            Expr::Clamp { lo, hi, .. } if !lo.is_finite() || !hi.is_finite() || lo > hi => {
                return Err(Error::InvalidRules(
                    "clamp bounds must be finite and ordered".into(),
                ));
            }
            Expr::Saturate { scale, .. } if !scale.is_finite() || *scale <= 0.0 => {
                return Err(Error::InvalidRules(
                    "saturate scale must be positive".into(),
                ));
            }
            Expr::Decay {
                half_life_hours, ..
            }
            | Expr::Recency {
                half_life_hours, ..
            } if !half_life_hours.is_finite() || *half_life_hours <= 0.0 => {
                return Err(Error::InvalidRules("half-life must be positive".into()));
            }
            _ => {}
        }
        for child in expr.children() {
            stack.push((child, depth + 1));
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct RuleSetBuilder {
    name: String,
    version: String,
    params: Vec<ParamDef>,
    filters: Vec<Filter>,
    terms: Vec<Term>,
}

impl RuleSetBuilder {
    pub fn param_number(mut self, name: impl Into<String>) -> Self {
        self.params.push(ParamDef {
            name: name.into(),
            param_type: ParamType::Number,
        });
        self
    }
    pub fn param_timestamp(mut self, name: impl Into<String>) -> Self {
        self.params.push(ParamDef {
            name: name.into(),
            param_type: ParamType::Timestamp,
        });
        self
    }
    pub fn param_category_set(mut self, name: impl Into<String>) -> Self {
        self.params.push(ParamDef {
            name: name.into(),
            param_type: ParamType::CategorySet,
        });
        self
    }
    pub fn filter(mut self, name: impl Into<String>, expr: Expr) -> Self {
        self.filters.push(Filter {
            name: name.into(),
            expr,
        });
        self
    }
    pub fn term(mut self, name: impl Into<String>, weight: f64, expr: Expr) -> Self {
        self.terms.push(Term {
            name: name.into(),
            weight,
            expr,
        });
        self
    }
    pub fn build(self) -> Result<RuleSet> {
        let rules = RuleSet {
            ast_version: AST_VERSION,
            name: self.name,
            version: self.version,
            params: self.params,
            filters: self.filters,
            terms: self.terms,
        };
        rules.validate_structure()?;
        Ok(rules)
    }
}

// ------------------------------------------------------- builder helpers ----

pub fn field(name: impl Into<String>) -> Expr {
    Expr::Field { name: name.into() }
}
pub fn param(name: impl Into<String>) -> Expr {
    Expr::Param { name: name.into() }
}
pub fn constant(value: f64) -> Expr {
    Expr::Const { value }
}
pub fn is_missing(field_name: impl Into<String>) -> Expr {
    Expr::IsMissing {
        field: field_name.into(),
    }
}
pub fn add(left: Expr, right: Expr) -> Expr {
    Expr::Add {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn sub(left: Expr, right: Expr) -> Expr {
    Expr::Sub {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn mul(left: Expr, right: Expr) -> Expr {
    Expr::Mul {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn neg(expr: Expr) -> Expr {
    Expr::Neg {
        expr: Box::new(expr),
    }
}
pub fn abs(expr: Expr) -> Expr {
    Expr::Abs {
        expr: Box::new(expr),
    }
}
pub fn min(left: Expr, right: Expr) -> Expr {
    Expr::Min {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn max(left: Expr, right: Expr) -> Expr {
    Expr::Max {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn clamp(expr: Expr, lo: f64, hi: f64) -> Expr {
    Expr::Clamp {
        expr: Box::new(expr),
        lo,
        hi,
    }
}
pub fn saturate(expr: Expr, scale: f64) -> Expr {
    Expr::Saturate {
        expr: Box::new(expr),
        scale,
    }
}
pub fn log1p(expr: Expr) -> Expr {
    Expr::Log1p {
        expr: Box::new(expr),
    }
}
pub fn decay(expr: Expr, half_life_hours: f64) -> Expr {
    Expr::Decay {
        expr: Box::new(expr),
        half_life_hours,
    }
}
pub fn recency(
    field_name: impl Into<String>,
    now_param: impl Into<String>,
    half_life_hours: f64,
) -> Expr {
    Expr::Recency {
        field: field_name.into(),
        now_param: now_param.into(),
        half_life_hours,
    }
}
pub fn category_match(field_name: impl Into<String>, param_name: impl Into<String>) -> Expr {
    Expr::CategoryMatch {
        field: field_name.into(),
        param: param_name.into(),
    }
}
pub fn category_eq(field_name: impl Into<String>, label: impl Into<String>) -> Expr {
    Expr::CategoryEq {
        field: field_name.into(),
        label: label.into(),
    }
}
pub fn and(left: Expr, right: Expr) -> Expr {
    Expr::And {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn or(left: Expr, right: Expr) -> Expr {
    Expr::Or {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn not(expr: Expr) -> Expr {
    Expr::Not {
        expr: Box::new(expr),
    }
}
pub fn eq(left: Expr, right: Expr) -> Expr {
    Expr::Eq {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn ne(left: Expr, right: Expr) -> Expr {
    Expr::Ne {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn lt(left: Expr, right: Expr) -> Expr {
    Expr::Lt {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn le(left: Expr, right: Expr) -> Expr {
    Expr::Le {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn gt(left: Expr, right: Expr) -> Expr {
    Expr::Gt {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn ge(left: Expr, right: Expr) -> Expr {
    Expr::Ge {
        left: Box::new(left),
        right: Box::new(right),
    }
}
pub fn if_then_else(cond: Expr, then: Expr, else_: Expr) -> Expr {
    Expr::If {
        cond: Box::new(cond),
        then: Box::new(then),
        else_: Box::new(else_),
    }
}

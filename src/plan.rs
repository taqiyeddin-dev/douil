use crate::ast::{Expr, ParamDef, ParamType, RuleSet, MAX_CATEGORY_SET};
use crate::data::{ParamValue, ParamValues, Value};
use crate::error::{Error, Result};
use crate::math;
use crate::schema::{FieldType, MissingPolicy, Schema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    Number,
    Bool,
}

/// An expression with names resolved against a schema: field and
/// parameter indices, category codes. The scalar oracle evaluates
/// this form; the vectorized engine executes its bytecode lowering.
/// Both must agree bitwise, and property tests enforce it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RExpr {
    Field(usize),
    Param(usize),
    Const(f64),
    IsMissing(usize),
    Add(Box<RExpr>, Box<RExpr>),
    Sub(Box<RExpr>, Box<RExpr>),
    Mul(Box<RExpr>, Box<RExpr>),
    Neg(Box<RExpr>),
    Abs(Box<RExpr>),
    Min(Box<RExpr>, Box<RExpr>),
    Max(Box<RExpr>, Box<RExpr>),
    Clamp(Box<RExpr>, f64, f64),
    Saturate(Box<RExpr>, f64),
    Log1p(Box<RExpr>),
    Decay(Box<RExpr>, f64),
    Recency {
        field: usize,
        now_param: usize,
        half_life_hours: f64,
    },
    CategoryMatch {
        field: usize,
        param: usize,
    },
    CategoryEq {
        field: usize,
        code: u32,
    },
    And(Box<RExpr>, Box<RExpr>),
    Or(Box<RExpr>, Box<RExpr>),
    Not(Box<RExpr>),
    Eq(Box<RExpr>, Box<RExpr>),
    Ne(Box<RExpr>, Box<RExpr>),
    Lt(Box<RExpr>, Box<RExpr>),
    Le(Box<RExpr>, Box<RExpr>),
    Gt(Box<RExpr>, Box<RExpr>),
    Ge(Box<RExpr>, Box<RExpr>),
    If(Box<RExpr>, Box<RExpr>, Box<RExpr>),
}

/// Vectorized bytecode: each instruction is a simple loop over an
/// execution block of columnar data (the spike's winning strategy).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Instr {
    LoadField(usize),
    LoadParam(usize),
    Const(f64),
    IsMissing(usize),
    Recency {
        field: usize,
        now_param: usize,
        half_life_hours: f64,
    },
    CategoryMatch {
        field: usize,
        param: usize,
    },
    CategoryEq {
        field: usize,
        code: u32,
    },
    Add,
    Sub,
    Mul,
    Neg,
    Abs,
    Min,
    Max,
    Clamp {
        lo: f64,
        hi: f64,
    },
    Saturate {
        scale: f64,
    },
    Log1p,
    Decay {
        half_life_hours: f64,
    },
    And,
    Or,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Select,
}

fn compile_expr(expr: &RExpr, out: &mut Vec<Instr>) {
    match expr {
        RExpr::Field(f) => out.push(Instr::LoadField(*f)),
        RExpr::Param(p) => out.push(Instr::LoadParam(*p)),
        RExpr::Const(v) => out.push(Instr::Const(*v)),
        RExpr::IsMissing(f) => out.push(Instr::IsMissing(*f)),
        RExpr::Recency {
            field,
            now_param,
            half_life_hours,
        } => out.push(Instr::Recency {
            field: *field,
            now_param: *now_param,
            half_life_hours: *half_life_hours,
        }),
        RExpr::CategoryMatch { field, param } => out.push(Instr::CategoryMatch {
            field: *field,
            param: *param,
        }),
        RExpr::CategoryEq { field, code } => out.push(Instr::CategoryEq {
            field: *field,
            code: *code,
        }),
        RExpr::Neg(e) => {
            compile_expr(e, out);
            out.push(Instr::Neg);
        }
        RExpr::Abs(e) => {
            compile_expr(e, out);
            out.push(Instr::Abs);
        }
        RExpr::Clamp(e, lo, hi) => {
            compile_expr(e, out);
            out.push(Instr::Clamp { lo: *lo, hi: *hi });
        }
        RExpr::Saturate(e, scale) => {
            compile_expr(e, out);
            out.push(Instr::Saturate { scale: *scale });
        }
        RExpr::Log1p(e) => {
            compile_expr(e, out);
            out.push(Instr::Log1p);
        }
        RExpr::Decay(e, half_life_hours) => {
            compile_expr(e, out);
            out.push(Instr::Decay {
                half_life_hours: *half_life_hours,
            });
        }
        RExpr::Not(e) => {
            compile_expr(e, out);
            out.push(Instr::Not);
        }
        RExpr::If(cond, then, else_) => {
            compile_expr(cond, out);
            compile_expr(then, out);
            compile_expr(else_, out);
            out.push(Instr::Select);
        }
        RExpr::Add(a, b) => binary(a, b, Instr::Add, out),
        RExpr::Sub(a, b) => binary(a, b, Instr::Sub, out),
        RExpr::Mul(a, b) => binary(a, b, Instr::Mul, out),
        RExpr::Min(a, b) => binary(a, b, Instr::Min, out),
        RExpr::Max(a, b) => binary(a, b, Instr::Max, out),
        RExpr::And(a, b) => binary(a, b, Instr::And, out),
        RExpr::Or(a, b) => binary(a, b, Instr::Or, out),
        RExpr::Eq(a, b) => binary(a, b, Instr::Eq, out),
        RExpr::Ne(a, b) => binary(a, b, Instr::Ne, out),
        RExpr::Lt(a, b) => binary(a, b, Instr::Lt, out),
        RExpr::Le(a, b) => binary(a, b, Instr::Le, out),
        RExpr::Gt(a, b) => binary(a, b, Instr::Gt, out),
        RExpr::Ge(a, b) => binary(a, b, Instr::Ge, out),
    }
}

fn binary(a: &RExpr, b: &RExpr, instr: Instr, out: &mut Vec<Instr>) {
    compile_expr(a, out);
    compile_expr(b, out);
    out.push(instr);
}

pub(crate) struct CompiledFilter {
    pub name: String,
    pub resolved: RExpr,
    pub prog: Vec<Instr>,
}

pub(crate) struct CompiledTerm {
    pub name: String,
    pub weight: f64,
    pub resolved: RExpr,
    pub prog: Vec<Instr>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PlanOptions {
    /// Permit libm transcendentals. Off by default. Enabling it
    /// voids the cross-platform bitwise determinism guarantee
    /// (same-platform determinism remains) and is recorded in
    /// output metadata.
    pub fast_math: bool,
}

/// A compiled plan: one schema + one rule version, validated and
/// lowered. Immutable and reusable across requests. All rule errors
/// surface here, at compile time.
pub struct Plan {
    pub(crate) schema: Schema,
    pub(crate) fingerprint: String,
    pub(crate) rule_name: String,
    pub(crate) rule_version: String,
    pub(crate) params: Vec<ParamDef>,
    pub(crate) filters: Vec<CompiledFilter>,
    pub(crate) terms: Vec<CompiledTerm>,
    pub(crate) effective_policies: Vec<MissingPolicy>,
    pub(crate) referenced_fields: Vec<bool>,
    pub(crate) exclude_fields: Vec<usize>,
    pub(crate) fast_math: bool,
    pub(crate) cost_estimate: usize,
    pub(crate) max_stack_depth: usize,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("rule_name", &self.rule_name)
            .field("rule_version", &self.rule_version)
            .field("schema_fingerprint", &self.fingerprint)
            .field("fast_math", &self.fast_math)
            .field("cost_estimate", &self.cost_estimate)
            .finish()
    }
}

impl Plan {
    pub fn compile(schema: &Schema, rules: &RuleSet) -> Result<Plan> {
        Plan::compile_with_options(schema, rules, PlanOptions::default())
    }

    pub fn compile_with_options(
        schema: &Schema,
        rules: &RuleSet,
        options: PlanOptions,
    ) -> Result<Plan> {
        schema.validate()?;
        rules.validate_structure()?;

        let mut referenced = vec![false; schema.fields.len()];
        let mut used_in_filter = vec![false; schema.fields.len()];

        let mut filters = Vec::with_capacity(rules.filters.len());
        for filter in &rules.filters {
            let (resolved, ty) = resolve(schema, rules, &filter.expr, &mut referenced)?;
            if ty != Type::Bool {
                return Err(Error::TypeMismatch(format!(
                    "filter '{}' must be a boolean expression",
                    filter.name
                )));
            }
            mark_fields(&resolved, &mut used_in_filter);
            let mut prog = Vec::new();
            compile_expr(&resolved, &mut prog);
            filters.push(CompiledFilter {
                name: filter.name.clone(),
                resolved,
                prog,
            });
        }

        let mut terms = Vec::with_capacity(rules.terms.len());
        for term in &rules.terms {
            let (resolved, ty) = resolve(schema, rules, &term.expr, &mut referenced)?;
            if ty != Type::Number {
                return Err(Error::TypeMismatch(format!(
                    "term '{}' must be a numeric expression",
                    term.name
                )));
            }
            let mut prog = Vec::new();
            compile_expr(&resolved, &mut prog);
            terms.push(CompiledTerm {
                name: term.name.clone(),
                weight: term.weight,
                resolved,
                prog,
            });
        }

        // Effective missing policy: explicit policy wins; otherwise
        // Exclude for fields used in filters, Zero elsewhere.
        let effective_policies: Vec<MissingPolicy> = schema
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| match &f.missing {
                Some(policy) => policy.clone(),
                None => {
                    if used_in_filter[i] {
                        MissingPolicy::Exclude
                    } else {
                        MissingPolicy::Zero
                    }
                }
            })
            .collect();

        let exclude_fields: Vec<usize> = (0..schema.fields.len())
            .filter(|&i| referenced[i] && matches!(effective_policies[i], MissingPolicy::Exclude))
            .collect();

        let cost_estimate = filters.iter().map(|f| f.prog.len()).sum::<usize>()
            + terms.iter().map(|t| t.prog.len()).sum::<usize>();
        let max_stack_depth = filters
            .iter()
            .map(|f| stack_depth(&f.prog))
            .chain(terms.iter().map(|t| stack_depth(&t.prog)))
            .max()
            .unwrap_or(1)
            .max(1);

        Ok(Plan {
            fingerprint: schema.fingerprint(),
            schema: schema.clone(),
            rule_name: rules.name.clone(),
            rule_version: rules.version.clone(),
            params: rules.params.clone(),
            filters,
            terms,
            effective_policies,
            referenced_fields: referenced,
            exclude_fields,
            fast_math: options.fast_math,
            cost_estimate,
            max_stack_depth,
        })
    }

    pub fn schema_fingerprint(&self) -> &str {
        &self.fingerprint
    }
    pub fn rule_name(&self) -> &str {
        &self.rule_name
    }
    pub fn rule_version(&self) -> &str {
        &self.rule_version
    }
    pub fn fast_math(&self) -> bool {
        self.fast_math
    }
    /// Compile-time upper bound on work per candidate, in bytecode
    /// instructions. The future service uses this for request limits.
    pub fn cost_estimate(&self) -> usize {
        self.cost_estimate
    }
}

fn mark_fields(expr: &RExpr, marks: &mut [bool]) {
    match expr {
        RExpr::Field(f)
        | RExpr::IsMissing(f)
        | RExpr::Recency { field: f, .. }
        | RExpr::CategoryMatch { field: f, .. }
        | RExpr::CategoryEq { field: f, .. } => marks[*f] = true,
        RExpr::Param(_) | RExpr::Const(_) => {}
        RExpr::Neg(e)
        | RExpr::Abs(e)
        | RExpr::Clamp(e, ..)
        | RExpr::Saturate(e, ..)
        | RExpr::Log1p(e)
        | RExpr::Decay(e, _)
        | RExpr::Not(e) => mark_fields(e, marks),
        RExpr::Add(a, b)
        | RExpr::Sub(a, b)
        | RExpr::Mul(a, b)
        | RExpr::Min(a, b)
        | RExpr::Max(a, b)
        | RExpr::And(a, b)
        | RExpr::Or(a, b)
        | RExpr::Eq(a, b)
        | RExpr::Ne(a, b)
        | RExpr::Lt(a, b)
        | RExpr::Le(a, b)
        | RExpr::Gt(a, b)
        | RExpr::Ge(a, b) => {
            mark_fields(a, marks);
            mark_fields(b, marks);
        }
        RExpr::If(a, b, c) => {
            mark_fields(a, marks);
            mark_fields(b, marks);
            mark_fields(c, marks);
        }
    }
}

fn field_id(schema: &Schema, name: &str, referenced: &mut [bool]) -> Result<usize> {
    let id = schema
        .field_id(name)
        .ok_or_else(|| Error::UnknownField(format!("unknown field '{name}'")))?;
    referenced[id] = true;
    Ok(id)
}

fn param_id(rules: &RuleSet, name: &str) -> Result<(usize, ParamType)> {
    rules
        .params
        .iter()
        .position(|p| p.name == name)
        .map(|i| (i, rules.params[i].param_type))
        .ok_or_else(|| Error::UnknownParameter(format!("unknown parameter '{name}'")))
}

fn expect_number(ty: Type, context: &str) -> Result<()> {
    if ty != Type::Number {
        return Err(Error::TypeMismatch(format!(
            "{context} requires a numeric expression"
        )));
    }
    Ok(())
}
fn expect_bool(ty: Type, context: &str) -> Result<()> {
    if ty != Type::Bool {
        return Err(Error::TypeMismatch(format!(
            "{context} requires a boolean expression"
        )));
    }
    Ok(())
}

fn resolve(
    schema: &Schema,
    rules: &RuleSet,
    expr: &Expr,
    referenced: &mut [bool],
) -> Result<(RExpr, Type)> {
    let resolved = match expr {
        Expr::Field { name } => {
            let id = field_id(schema, name, referenced)?;
            let ty = match &schema.fields[id].field_type {
                FieldType::Float | FieldType::Int => Type::Number,
                FieldType::Bool => Type::Bool,
                FieldType::Category { .. } => {
                    return Err(Error::TypeMismatch(format!(
                        "category field '{name}' cannot be used as a number; use category_match or category_eq"
                    )))
                }
                FieldType::Timestamp => {
                    return Err(Error::TypeMismatch(format!(
                        "timestamp field '{name}' cannot be used as a number; use recency"
                    )))
                }
            };
            return Ok((RExpr::Field(id), ty));
        }
        Expr::Param { name } => {
            let (id, param_type) = param_id(rules, name)?;
            if param_type != ParamType::Number {
                return Err(Error::TypeMismatch(format!(
                    "parameter '{name}' is not a number parameter"
                )));
            }
            return Ok((RExpr::Param(id), Type::Number));
        }
        Expr::Const { value } => return Ok((RExpr::Const(*value), Type::Number)),
        Expr::IsMissing { field } => {
            let id = field_id(schema, field, referenced)?;
            return Ok((RExpr::IsMissing(id), Type::Bool));
        }
        Expr::Recency {
            field,
            now_param,
            half_life_hours,
        } => {
            let id = field_id(schema, field, referenced)?;
            if !matches!(schema.fields[id].field_type, FieldType::Timestamp) {
                return Err(Error::TypeMismatch(format!(
                    "recency field '{field}' is not a timestamp field"
                )));
            }
            let (pid, param_type) = param_id(rules, now_param)?;
            if param_type != ParamType::Timestamp {
                return Err(Error::TypeMismatch(format!(
                    "recency now parameter '{now_param}' is not a timestamp parameter"
                )));
            }
            return Ok((
                RExpr::Recency {
                    field: id,
                    now_param: pid,
                    half_life_hours: *half_life_hours,
                },
                Type::Number,
            ));
        }
        Expr::CategoryMatch { field, param } => {
            let id = field_id(schema, field, referenced)?;
            if !matches!(schema.fields[id].field_type, FieldType::Category { .. }) {
                return Err(Error::TypeMismatch(format!(
                    "category_match field '{field}' is not a category field"
                )));
            }
            let (pid, param_type) = param_id(rules, param)?;
            if param_type != ParamType::CategorySet {
                return Err(Error::TypeMismatch(format!(
                    "category_match parameter '{param}' is not a category set parameter"
                )));
            }
            return Ok((
                RExpr::CategoryMatch {
                    field: id,
                    param: pid,
                },
                Type::Number,
            ));
        }
        Expr::CategoryEq { field, label } => {
            let id = field_id(schema, field, referenced)?;
            let code = schema.fields[id]
                .field_type
                .category_code(label)
                .ok_or_else(|| {
                    Error::TypeMismatch(format!(
                        "label '{label}' is not in the dictionary of category field '{field}'"
                    ))
                })?;
            return Ok((RExpr::CategoryEq { field: id, code }, Type::Bool));
        }
        Expr::Neg { expr } => unary_number(schema, rules, expr, referenced, "neg", RExpr::Neg)?,
        Expr::Abs { expr } => unary_number(schema, rules, expr, referenced, "abs", RExpr::Abs)?,
        Expr::Log1p { expr } => {
            unary_number(schema, rules, expr, referenced, "log1p", RExpr::Log1p)?
        }
        Expr::Clamp { expr, lo, hi } => {
            let (e, ty) = resolve(schema, rules, expr, referenced)?;
            expect_number(ty, "clamp")?;
            RExpr::Clamp(Box::new(e), *lo, *hi)
        }
        Expr::Saturate { expr, scale } => {
            let (e, ty) = resolve(schema, rules, expr, referenced)?;
            expect_number(ty, "saturate")?;
            RExpr::Saturate(Box::new(e), *scale)
        }
        Expr::Decay {
            expr,
            half_life_hours,
        } => {
            let (e, ty) = resolve(schema, rules, expr, referenced)?;
            expect_number(ty, "decay")?;
            RExpr::Decay(Box::new(e), *half_life_hours)
        }
        Expr::Not { expr } => {
            let (e, ty) = resolve(schema, rules, expr, referenced)?;
            expect_bool(ty, "not")?;
            return Ok((RExpr::Not(Box::new(e)), Type::Bool));
        }
        Expr::Add { left, right } => {
            binary_number(schema, rules, left, right, referenced, "add", RExpr::Add)?
        }
        Expr::Sub { left, right } => {
            binary_number(schema, rules, left, right, referenced, "sub", RExpr::Sub)?
        }
        Expr::Mul { left, right } => {
            binary_number(schema, rules, left, right, referenced, "mul", RExpr::Mul)?
        }
        Expr::Min { left, right } => {
            binary_number(schema, rules, left, right, referenced, "min", RExpr::Min)?
        }
        Expr::Max { left, right } => {
            binary_number(schema, rules, left, right, referenced, "max", RExpr::Max)?
        }
        Expr::And { left, right } => {
            return binary_bool(schema, rules, left, right, referenced, "and", RExpr::And)
        }
        Expr::Or { left, right } => {
            return binary_bool(schema, rules, left, right, referenced, "or", RExpr::Or)
        }
        Expr::Lt { left, right } => {
            return comparison(schema, rules, left, right, referenced, "lt", RExpr::Lt)
        }
        Expr::Le { left, right } => {
            return comparison(schema, rules, left, right, referenced, "le", RExpr::Le)
        }
        Expr::Gt { left, right } => {
            return comparison(schema, rules, left, right, referenced, "gt", RExpr::Gt)
        }
        Expr::Ge { left, right } => {
            return comparison(schema, rules, left, right, referenced, "ge", RExpr::Ge)
        }
        Expr::Eq { left, right } => {
            return equality(schema, rules, left, right, referenced, "eq", RExpr::Eq)
        }
        Expr::Ne { left, right } => {
            return equality(schema, rules, left, right, referenced, "ne", RExpr::Ne)
        }
        Expr::If { cond, then, else_ } => {
            let (c, cty) = resolve(schema, rules, cond, referenced)?;
            expect_bool(cty, "if condition")?;
            let (t, tty) = resolve(schema, rules, then, referenced)?;
            let (e, ety) = resolve(schema, rules, else_, referenced)?;
            if tty != ety {
                return Err(Error::TypeMismatch(
                    "if branches must have the same type".into(),
                ));
            }
            return Ok((RExpr::If(Box::new(c), Box::new(t), Box::new(e)), tty));
        }
    };
    Ok((resolved, Type::Number))
}

fn unary_number(
    schema: &Schema,
    rules: &RuleSet,
    expr: &Expr,
    referenced: &mut [bool],
    context: &str,
    make: fn(Box<RExpr>) -> RExpr,
) -> Result<RExpr> {
    let (e, ty) = resolve(schema, rules, expr, referenced)?;
    expect_number(ty, context)?;
    Ok(make(Box::new(e)))
}

fn binary_number(
    schema: &Schema,
    rules: &RuleSet,
    left: &Expr,
    right: &Expr,
    referenced: &mut [bool],
    context: &str,
    make: fn(Box<RExpr>, Box<RExpr>) -> RExpr,
) -> Result<RExpr> {
    let (l, lty) = resolve(schema, rules, left, referenced)?;
    let (r, rty) = resolve(schema, rules, right, referenced)?;
    expect_number(lty, context)?;
    expect_number(rty, context)?;
    Ok(make(Box::new(l), Box::new(r)))
}

fn binary_bool(
    schema: &Schema,
    rules: &RuleSet,
    left: &Expr,
    right: &Expr,
    referenced: &mut [bool],
    context: &str,
    make: fn(Box<RExpr>, Box<RExpr>) -> RExpr,
) -> Result<(RExpr, Type)> {
    let (l, lty) = resolve(schema, rules, left, referenced)?;
    let (r, rty) = resolve(schema, rules, right, referenced)?;
    expect_bool(lty, context)?;
    expect_bool(rty, context)?;
    Ok((make(Box::new(l), Box::new(r)), Type::Bool))
}

fn comparison(
    schema: &Schema,
    rules: &RuleSet,
    left: &Expr,
    right: &Expr,
    referenced: &mut [bool],
    context: &str,
    make: fn(Box<RExpr>, Box<RExpr>) -> RExpr,
) -> Result<(RExpr, Type)> {
    let (l, lty) = resolve(schema, rules, left, referenced)?;
    let (r, rty) = resolve(schema, rules, right, referenced)?;
    expect_number(lty, context)?;
    expect_number(rty, context)?;
    Ok((make(Box::new(l), Box::new(r)), Type::Bool))
}

fn equality(
    schema: &Schema,
    rules: &RuleSet,
    left: &Expr,
    right: &Expr,
    referenced: &mut [bool],
    context: &str,
    make: fn(Box<RExpr>, Box<RExpr>) -> RExpr,
) -> Result<(RExpr, Type)> {
    let (l, lty) = resolve(schema, rules, left, referenced)?;
    let (r, rty) = resolve(schema, rules, right, referenced)?;
    if lty != rty {
        return Err(Error::TypeMismatch(format!(
            "{context} operands must have the same type"
        )));
    }
    Ok((make(Box::new(l), Box::new(r)), Type::Bool))
}

// ------------------------------------------------------ bound parameters ----

pub(crate) struct BoundParams {
    pub numbers: Vec<f64>,
    pub timestamps: Vec<i64>,
    pub category_sets: Vec<Vec<String>>,
}

pub(crate) fn bind_params(plan: &Plan, values: &ParamValues) -> Result<BoundParams> {
    for name in values.values.keys() {
        if !plan.params.iter().any(|def| &def.name == name) {
            return Err(Error::InvalidParameters(format!(
                "unknown parameter '{name}' supplied"
            )));
        }
    }
    let mut bound = BoundParams {
        numbers: vec![0.0; plan.params.len()],
        timestamps: vec![0; plan.params.len()],
        category_sets: vec![Vec::new(); plan.params.len()],
    };
    for (i, def) in plan.params.iter().enumerate() {
        let value = values
            .values
            .get(&def.name)
            .ok_or_else(|| Error::InvalidParameters(format!("missing parameter '{}'", def.name)))?;
        match (def.param_type, value) {
            (ParamType::Number, ParamValue::Number(v)) => {
                if !v.is_finite() {
                    return Err(Error::InvalidParameters(format!(
                        "parameter '{}' must be finite",
                        def.name
                    )));
                }
                bound.numbers[i] = *v;
            }
            (ParamType::Timestamp, ParamValue::Timestamp(v)) => {
                bound.timestamps[i] = *v;
            }
            (ParamType::CategorySet, ParamValue::CategorySet(labels)) => {
                if labels.len() > MAX_CATEGORY_SET {
                    return Err(Error::InvalidParameters(format!(
                        "category set parameter '{}' has {} entries, maximum is {MAX_CATEGORY_SET}",
                        def.name,
                        labels.len()
                    )));
                }
                bound.category_sets[i] = labels.clone();
            }
            _ => {
                return Err(Error::InvalidParameters(format!(
                    "parameter '{}' has the wrong type",
                    def.name
                )))
            }
        }
    }
    Ok(bound)
}

// --------------------------------------------------------- scalar oracle ----

pub(crate) fn value_is_missing(value: &Option<Value>) -> bool {
    match value {
        None => true,
        Some(Value::Float(v)) => !v.is_finite(),
        Some(_) => false,
    }
}

fn field_number(plan: &Plan, field: usize, row: &[Option<Value>]) -> f64 {
    let value = &row[field];
    if value_is_missing(value) {
        return match plan.effective_policies[field] {
            MissingPolicy::Zero | MissingPolicy::Exclude => 0.0,
            MissingPolicy::Default { value } => value,
        };
    }
    match value {
        Some(Value::Float(v)) => *v,
        Some(Value::Int(v)) => *v as f64,
        Some(Value::Bool(v)) => *v as u8 as f64,
        // Category/Timestamp fields cannot reach numeric evaluation;
        // the compiler rejects those expressions.
        _ => 0.0,
    }
}

/// The semantic oracle: evaluate one resolved expression for one item.
/// Explanation uses this; property tests require the vectorized
/// engine to match it bitwise.
pub(crate) fn eval_scalar(
    plan: &Plan,
    expr: &RExpr,
    row: &[Option<Value>],
    bound: &BoundParams,
) -> f64 {
    match expr {
        RExpr::Field(f) => field_number(plan, *f, row),
        RExpr::Param(p) => bound.numbers[*p],
        RExpr::Const(v) => *v,
        RExpr::IsMissing(f) => {
            if value_is_missing(&row[*f]) {
                1.0
            } else {
                0.0
            }
        }
        RExpr::Add(a, b) => eval_scalar(plan, a, row, bound) + eval_scalar(plan, b, row, bound),
        RExpr::Sub(a, b) => eval_scalar(plan, a, row, bound) - eval_scalar(plan, b, row, bound),
        RExpr::Mul(a, b) => eval_scalar(plan, a, row, bound) * eval_scalar(plan, b, row, bound),
        RExpr::Neg(e) => -eval_scalar(plan, e, row, bound),
        RExpr::Abs(e) => eval_scalar(plan, e, row, bound).abs(),
        RExpr::Min(a, b) => eval_scalar(plan, a, row, bound).min(eval_scalar(plan, b, row, bound)),
        RExpr::Max(a, b) => eval_scalar(plan, a, row, bound).max(eval_scalar(plan, b, row, bound)),
        RExpr::Clamp(e, lo, hi) => eval_scalar(plan, e, row, bound).clamp(*lo, *hi),
        RExpr::Saturate(e, scale) => {
            let x = eval_scalar(plan, e, row, bound).max(0.0);
            if x.is_infinite() {
                1.0
            } else {
                x / (x + scale)
            }
        }
        RExpr::Log1p(e) => math::log1p(eval_scalar(plan, e, row, bound).max(0.0), plan.fast_math),
        RExpr::Decay(e, half_life) => {
            let age = eval_scalar(plan, e, row, bound).max(0.0);
            math::exp2(-age * (1.0 / half_life), plan.fast_math)
        }
        RExpr::Recency {
            field,
            now_param,
            half_life_hours,
        } => match &row[*field] {
            Some(Value::Timestamp(ts)) => {
                let age_hours =
                    bound.timestamps[*now_param].saturating_sub(*ts) as f64 * (1.0 / 3_600_000.0);
                math::exp2(
                    -age_hours.max(0.0) * (1.0 / half_life_hours),
                    plan.fast_math,
                )
            }
            // Missing timestamp earns no recency credit. An Exclude
            // policy on the field excludes the item before scoring.
            _ => 0.0,
        },
        RExpr::CategoryMatch { field, param } => match &row[*field] {
            Some(Value::Category(code)) => {
                if let FieldType::Category { labels } = &plan.schema.fields[*field].field_type {
                    if let Some(label) = labels.get(*code as usize) {
                        if bound.category_sets[*param].iter().any(|l| l == label) {
                            return 1.0;
                        }
                    }
                }
                0.0
            }
            _ => 0.0,
        },
        RExpr::CategoryEq { field, code } => match &row[*field] {
            Some(Value::Category(c)) if c == code => 1.0,
            _ => 0.0,
        },
        RExpr::And(a, b) => bool_num(
            eval_scalar(plan, a, row, bound) != 0.0 && eval_scalar(plan, b, row, bound) != 0.0,
        ),
        RExpr::Or(a, b) => bool_num(
            eval_scalar(plan, a, row, bound) != 0.0 || eval_scalar(plan, b, row, bound) != 0.0,
        ),
        RExpr::Not(e) => bool_num(eval_scalar(plan, e, row, bound) == 0.0),
        RExpr::Eq(a, b) => {
            bool_num(eval_scalar(plan, a, row, bound) == eval_scalar(plan, b, row, bound))
        }
        RExpr::Ne(a, b) => {
            bool_num(eval_scalar(plan, a, row, bound) != eval_scalar(plan, b, row, bound))
        }
        RExpr::Lt(a, b) => {
            bool_num(eval_scalar(plan, a, row, bound) < eval_scalar(plan, b, row, bound))
        }
        RExpr::Le(a, b) => {
            bool_num(eval_scalar(plan, a, row, bound) <= eval_scalar(plan, b, row, bound))
        }
        RExpr::Gt(a, b) => {
            bool_num(eval_scalar(plan, a, row, bound) > eval_scalar(plan, b, row, bound))
        }
        RExpr::Ge(a, b) => {
            bool_num(eval_scalar(plan, a, row, bound) >= eval_scalar(plan, b, row, bound))
        }
        RExpr::If(cond, then, else_) => {
            if eval_scalar(plan, cond, row, bound) != 0.0 {
                eval_scalar(plan, then, row, bound)
            } else {
                eval_scalar(plan, else_, row, bound)
            }
        }
    }
}

pub(crate) fn bool_num(b: bool) -> f64 {
    if b {
        1.0
    } else {
        0.0
    }
}

/// Oracle score for one item: sum of term contributions in declared
/// order. Returns (score, per-term raw values).
pub(crate) fn oracle_score(
    plan: &Plan,
    row: &[Option<Value>],
    bound: &BoundParams,
) -> (f64, Vec<f64>) {
    let mut score = 0.0f64;
    let mut raw_values = Vec::with_capacity(plan.terms.len());
    for term in &plan.terms {
        let raw = eval_scalar(plan, &term.resolved, row, bound);
        raw_values.push(raw);
        score += term.weight * raw;
    }
    (score, raw_values)
}

/// Maximum bytecode stack depth of a compiled program, so execution
/// contexts allocate exactly the buffers they need.
fn stack_depth(prog: &[Instr]) -> usize {
    let mut sp = 0usize;
    let mut max = 0usize;
    for instr in prog {
        match instr {
            Instr::LoadField(_)
            | Instr::LoadParam(_)
            | Instr::Const(_)
            | Instr::IsMissing(_)
            | Instr::Recency { .. }
            | Instr::CategoryMatch { .. }
            | Instr::CategoryEq { .. } => {
                sp += 1;
                max = max.max(sp);
            }
            Instr::Neg
            | Instr::Abs
            | Instr::Not
            | Instr::Clamp { .. }
            | Instr::Saturate { .. }
            | Instr::Log1p
            | Instr::Decay { .. } => {}
            Instr::Select => sp -= 2,
            _ => sp -= 1,
        }
    }
    max
}

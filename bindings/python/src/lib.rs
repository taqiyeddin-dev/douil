//! Python bindings for douil.
//!
//! A thin binding over the Rust core: same schema, same rule AST,
//! same determinism and explanation contract. No ranking semantics
//! are reimplemented here; this crate only converts values, holds
//! buffer exports, releases the GIL during core execution, and maps
//! errors.

use douil::ast::{self, Expr, ParamDef, ParamType};
use douil::{
    Chunk, Column, Context as CoreContext, Error as CoreError, FieldDef, FieldType, MissingPolicy,
    ParamValues, Plan as CorePlan, PlanOptions, RankOptions, RankOutput as CoreOutput,
    RejectionReason, Row, RuleSet as CoreRuleSet, Schema as CoreSchema, Value,
};
use pyo3::exceptions::{PyException, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple, PyType};
use std::sync::Arc;

pyo3::create_exception!(douil, DouilError, PyException);

/// Map a core error to `douil.DouilError` with a stable `.code`.
fn core_err(py: Python<'_>, err: CoreError) -> PyErr {
    let code = err.code();
    let py_err = DouilError::new_err(err.to_string());
    let _ = py_err.value(py).setattr("code", code);
    py_err
}

fn type_err(message: String) -> PyErr {
    PyTypeError::new_err(message)
}

fn value_err(message: String) -> PyErr {
    PyValueError::new_err(message)
}

/// Extract an f64 argument, rejecting bool: in Python `True` is an
/// int, and silently treating it as 1.0 in a weight or constant is
/// a trap the binding closes everywhere, consistently.
fn number_arg(value: &Bound<'_, PyAny>, what: &str) -> PyResult<f64> {
    if value.is_instance_of::<pyo3::types::PyBool>() {
        return Err(type_err(format!("{what} must be a number, got bool")));
    }
    value
        .extract::<f64>()
        .map_err(|_| type_err(format!("{what} must be a number")))
}

/// A usize argument that rejects bool (`k=True` is not `k=1`).
struct UsizeArg(usize);

impl<'a, 'py> FromPyObject<'a, 'py> for UsizeArg {
    type Error = PyErr;

    fn extract(obj: pyo3::Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        if obj.is_instance_of::<pyo3::types::PyBool>() {
            return Err(type_err("expected an int, got bool".into()));
        }
        obj.extract::<usize>().map(UsizeArg)
    }
}

// ------------------------------------------------------------------ Expr ----

/// A rule expression. Build with the module-level helpers
/// (`field`, `constant`, `gt`, `term` expressions, ...), mirroring
/// the Rust `douil::ast` builder helpers one-to-one.
#[pyclass(name = "Expr", module = "douil")]
#[derive(Clone)]
struct PyExpr {
    inner: Expr,
}

impl PyExpr {
    fn new(inner: Expr) -> Self {
        PyExpr { inner }
    }
}

#[pymethods]
impl PyExpr {
    fn __repr__(&self) -> String {
        format!("Expr({:?})", self.inner)
    }
}

macro_rules! expr_unary {
    ($name:ident, $core:expr) => {
        #[pyfunction]
        fn $name(expr: &PyExpr) -> PyExpr {
            PyExpr::new($core(expr.inner.clone()))
        }
    };
}

macro_rules! expr_binary {
    ($name:ident, $core:expr) => {
        #[pyfunction]
        fn $name(left: &PyExpr, right: &PyExpr) -> PyExpr {
            PyExpr::new($core(left.inner.clone(), right.inner.clone()))
        }
    };
}

#[pyfunction]
fn field(name: String) -> PyExpr {
    PyExpr::new(ast::field(name))
}

#[pyfunction]
fn param(name: String) -> PyExpr {
    PyExpr::new(ast::param(name))
}

#[pyfunction]
fn constant(value: &Bound<'_, PyAny>) -> PyResult<PyExpr> {
    Ok(PyExpr::new(ast::constant(number_arg(
        value,
        "constant value",
    )?)))
}

#[pyfunction]
fn is_missing(field_name: String) -> PyExpr {
    PyExpr::new(ast::is_missing(field_name))
}

expr_binary!(add, ast::add);
expr_binary!(sub, ast::sub);
expr_binary!(mul, ast::mul);
expr_unary!(neg, ast::neg);
expr_unary!(abs, ast::abs);
expr_binary!(min, ast::min);
expr_binary!(max, ast::max);

#[pyfunction]
fn clamp(expr: &PyExpr, lo: &Bound<'_, PyAny>, hi: &Bound<'_, PyAny>) -> PyResult<PyExpr> {
    Ok(PyExpr::new(ast::clamp(
        expr.inner.clone(),
        number_arg(lo, "clamp lo")?,
        number_arg(hi, "clamp hi")?,
    )))
}

#[pyfunction]
fn saturate(expr: &PyExpr, scale: &Bound<'_, PyAny>) -> PyResult<PyExpr> {
    Ok(PyExpr::new(ast::saturate(
        expr.inner.clone(),
        number_arg(scale, "saturate scale")?,
    )))
}

expr_unary!(log1p, ast::log1p);

#[pyfunction]
fn decay(expr: &PyExpr, half_life_hours: &Bound<'_, PyAny>) -> PyResult<PyExpr> {
    Ok(PyExpr::new(ast::decay(
        expr.inner.clone(),
        number_arg(half_life_hours, "decay half_life_hours")?,
    )))
}

#[pyfunction]
fn recency(
    field_name: String,
    now_param: String,
    half_life_hours: &Bound<'_, PyAny>,
) -> PyResult<PyExpr> {
    Ok(PyExpr::new(ast::recency(
        field_name,
        now_param,
        number_arg(half_life_hours, "recency half_life_hours")?,
    )))
}

#[pyfunction]
fn category_match(field_name: String, param_name: String) -> PyExpr {
    PyExpr::new(ast::category_match(field_name, param_name))
}

#[pyfunction]
fn category_eq(field_name: String, label: String) -> PyExpr {
    PyExpr::new(ast::category_eq(field_name, label))
}

// `and`, `or`, and `not` are Python keywords, so the helpers are
// named `and_`, `or_`, and `not_`; they map to the Rust `and`, `or`,
// and `not` helpers.
expr_binary!(and_, ast::and);
expr_binary!(or_, ast::or);
expr_unary!(not_, ast::not);

expr_binary!(eq, ast::eq);
expr_binary!(ne, ast::ne);
expr_binary!(lt, ast::lt);
expr_binary!(le, ast::le);
expr_binary!(gt, ast::gt);
expr_binary!(ge, ast::ge);

#[pyfunction]
fn if_then_else(cond: &PyExpr, then: &PyExpr, else_: &PyExpr) -> PyExpr {
    PyExpr::new(ast::if_then_else(
        cond.inner.clone(),
        then.inner.clone(),
        else_.inner.clone(),
    ))
}

// ---------------------------------------------------------------- Schema ----

fn parse_missing(missing: Option<&Bound<'_, PyAny>>) -> PyResult<Option<MissingPolicy>> {
    let Some(value) = missing else {
        return Ok(None);
    };
    if value.is_none() {
        return Ok(None);
    }
    if let Ok(text) = value.extract::<String>() {
        return match text.as_str() {
            "zero" => Ok(Some(MissingPolicy::Zero)),
            "exclude" => Ok(Some(MissingPolicy::Exclude)),
            other => Err(value_err(format!(
                "missing must be None, 'zero', 'exclude', or a finite number, got {other:?}"
            ))),
        };
    }
    if let Ok(number) = value.extract::<f64>() {
        if value.is_instance_of::<pyo3::types::PyBool>() {
            return Err(type_err("missing must not be a bool".into()));
        }
        return Ok(Some(MissingPolicy::Default { value: number }));
    }
    Err(type_err(
        "missing must be None, 'zero', 'exclude', or a finite number".into(),
    ))
}

/// Builder for `Schema`. Methods chain; `build()` validates.
#[pyclass(name = "SchemaBuilder", module = "douil")]
struct PySchemaBuilder {
    fields: Vec<FieldDef>,
}

#[pymethods]
impl PySchemaBuilder {
    #[pyo3(signature = (name, missing=None))]
    fn float<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        missing: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<PyRefMut<'py, Self>> {
        let def = FieldDef::new(name, FieldType::Float);
        slf.fields.push(match parse_missing(missing)? {
            Some(policy) => def.missing(policy),
            None => def,
        });
        Ok(slf)
    }

    #[pyo3(signature = (name, missing=None))]
    fn int<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        missing: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<PyRefMut<'py, Self>> {
        let def = FieldDef::new(name, FieldType::Int);
        slf.fields.push(match parse_missing(missing)? {
            Some(policy) => def.missing(policy),
            None => def,
        });
        Ok(slf)
    }

    #[pyo3(signature = (name, missing=None))]
    fn bool<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        missing: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<PyRefMut<'py, Self>> {
        let def = FieldDef::new(name, FieldType::Bool);
        slf.fields.push(match parse_missing(missing)? {
            Some(policy) => def.missing(policy),
            None => def,
        });
        Ok(slf)
    }

    #[pyo3(signature = (name, missing=None))]
    fn timestamp<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        missing: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<PyRefMut<'py, Self>> {
        let def = FieldDef::new(name, FieldType::Timestamp);
        slf.fields.push(match parse_missing(missing)? {
            Some(policy) => def.missing(policy),
            None => def,
        });
        Ok(slf)
    }

    #[pyo3(signature = (name, labels, missing=None))]
    fn category<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        labels: Vec<String>,
        missing: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<PyRefMut<'py, Self>> {
        let def = FieldDef::new(name, FieldType::Category { labels });
        slf.fields.push(match parse_missing(missing)? {
            Some(policy) => def.missing(policy),
            None => def,
        });
        Ok(slf)
    }

    fn build(&self, py: Python<'_>) -> PyResult<PySchema> {
        CoreSchema::new(self.fields.clone())
            .map(|inner| PySchema { inner })
            .map_err(|e| core_err(py, e))
    }
}

/// A declared schema: typed fields in declaration order, identified
/// by a fingerprint carried in every output.
#[pyclass(name = "Schema", module = "douil")]
#[derive(Clone)]
struct PySchema {
    inner: CoreSchema,
}

#[pymethods]
impl PySchema {
    #[staticmethod]
    fn builder() -> PySchemaBuilder {
        PySchemaBuilder { fields: Vec::new() }
    }

    #[classmethod]
    fn from_json(_cls: &Bound<'_, PyType>, py: Python<'_>, json: &str) -> PyResult<Self> {
        CoreSchema::from_json(json)
            .map(|inner| PySchema { inner })
            .map_err(|e| core_err(py, e))
    }

    fn to_json(&self, py: Python<'_>) -> PyResult<String> {
        self.inner.to_json().map_err(|e| core_err(py, e))
    }

    fn fingerprint(&self) -> String {
        self.inner.fingerprint()
    }

    #[getter]
    fn field_names(&self) -> Vec<String> {
        self.inner.fields.iter().map(|f| f.name.clone()).collect()
    }

    fn __repr__(&self) -> String {
        format!(
            "Schema(fields={:?}, fingerprint={:?})",
            self.field_names(),
            self.inner.fingerprint()
        )
    }
}

// --------------------------------------------------------------- RuleSet ----

/// Builder for `RuleSet`. Methods chain; `build()` validates.
#[pyclass(name = "RuleSetBuilder", module = "douil")]
struct PyRuleSetBuilder {
    name: String,
    version: String,
    params: Vec<ParamDef>,
    filters: Vec<ast::Filter>,
    terms: Vec<ast::Term>,
}

#[pymethods]
impl PyRuleSetBuilder {
    fn param_number(mut slf: PyRefMut<'_, Self>, name: String) -> PyRefMut<'_, Self> {
        slf.params.push(ParamDef {
            name,
            param_type: ParamType::Number,
        });
        slf
    }

    fn param_timestamp(mut slf: PyRefMut<'_, Self>, name: String) -> PyRefMut<'_, Self> {
        slf.params.push(ParamDef {
            name,
            param_type: ParamType::Timestamp,
        });
        slf
    }

    fn param_category_set(mut slf: PyRefMut<'_, Self>, name: String) -> PyRefMut<'_, Self> {
        slf.params.push(ParamDef {
            name,
            param_type: ParamType::CategorySet,
        });
        slf
    }

    fn filter<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        expr: &PyExpr,
    ) -> PyRefMut<'py, Self> {
        slf.filters.push(ast::Filter {
            name,
            expr: expr.inner.clone(),
        });
        slf
    }

    fn term<'py>(
        mut slf: PyRefMut<'py, Self>,
        name: String,
        weight: &Bound<'py, PyAny>,
        expr: &PyExpr,
    ) -> PyResult<PyRefMut<'py, Self>> {
        let weight = number_arg(weight, "term weight")?;
        slf.terms.push(ast::Term {
            name,
            weight,
            expr: expr.inner.clone(),
        });
        Ok(slf)
    }

    fn build(&self, py: Python<'_>) -> PyResult<PyRuleSet> {
        let rules = CoreRuleSet {
            ast_version: ast::AST_VERSION,
            name: self.name.clone(),
            version: self.version.clone(),
            params: self.params.clone(),
            filters: self.filters.clone(),
            terms: self.terms.clone(),
        };
        rules
            .validate_structure()
            .map(|()| PyRuleSet { inner: rules })
            .map_err(|e| core_err(py, e))
    }
}

/// A versioned rule set: filters plus named weighted terms.
/// `score = sum(weight_i * expr_i)` in declared term order.
#[pyclass(name = "RuleSet", module = "douil")]
#[derive(Clone)]
struct PyRuleSet {
    inner: CoreRuleSet,
}

#[pymethods]
impl PyRuleSet {
    #[staticmethod]
    fn builder(name: String, version: String) -> PyRuleSetBuilder {
        PyRuleSetBuilder {
            name,
            version,
            params: Vec::new(),
            filters: Vec::new(),
            terms: Vec::new(),
        }
    }

    #[classmethod]
    fn from_json(_cls: &Bound<'_, PyType>, py: Python<'_>, json: &str) -> PyResult<Self> {
        CoreRuleSet::from_json(json)
            .map(|inner| PyRuleSet { inner })
            .map_err(|e| core_err(py, e))
    }

    /// Parse the human DSL into a rule set. Parsing is bounded and
    /// linear, and holds the GIL. A `str` containing lone surrogates
    /// raises `DouilError` with code `invalid_dsl`.
    #[classmethod]
    fn from_dsl(_cls: &Bound<'_, PyType>, py: Python<'_>, text: &Bound<'_, PyAny>) -> PyResult<Self> {
        let Ok(text) = text.cast::<PyString>() else {
            return Err(type_err("from_dsl expects a str".into()));
        };
        let text = text.to_str().map_err(|_| {
            core_err(
                py,
                CoreError::InvalidDsl {
                    line: 1,
                    column: 1,
                    offset: 0,
                    message: "input is not valid Unicode (lone surrogate)".into(),
                },
            )
        })?;
        CoreRuleSet::from_dsl(text)
            .map(|inner| PyRuleSet { inner })
            .map_err(|e| core_err(py, e))
    }

    fn to_json(&self, py: Python<'_>) -> PyResult<String> {
        self.inner.to_json().map_err(|e| core_err(py, e))
    }

    #[getter]
    fn name(&self) -> &str {
        &self.inner.name
    }

    #[getter]
    fn version(&self) -> &str {
        &self.inner.version
    }

    fn __repr__(&self) -> String {
        format!(
            "RuleSet(name={:?}, version={:?})",
            self.inner.name, self.inner.version
        )
    }
}

// ---------------------------------------------------------------- Output ----

/// One term's contribution to a ranked item's score. Contributions
/// sum to the score bitwise when added in declared term order.
#[pyclass(name = "TermContribution", module = "douil", frozen)]
struct PyTermContribution {
    #[pyo3(get)]
    term: String,
    #[pyo3(get)]
    weight: f64,
    /// The term expression's raw value before weighting
    /// (`raw_value` in the Rust core).
    #[pyo3(get)]
    raw: f64,
    #[pyo3(get)]
    contribution: f64,
}

#[pymethods]
impl PyTermContribution {
    fn __repr__(&self) -> String {
        format!(
            "TermContribution(term={:?}, weight={}, raw={}, contribution={})",
            self.term, self.weight, self.raw, self.contribution
        )
    }
}

/// One ranked candidate. `explanation` is a list of
/// `TermContribution` when `explain=True`, otherwise `None`.
#[pyclass(name = "RankedItem", module = "douil", frozen)]
struct PyRankedItem {
    #[pyo3(get)]
    id: u64,
    #[pyo3(get)]
    score: f64,
    #[pyo3(get)]
    explanation: Option<Vec<Py<PyTermContribution>>>,
}

#[pymethods]
impl PyRankedItem {
    fn __repr__(&self) -> String {
        format!("RankedItem(id={}, score={})", self.id, self.score)
    }
}

/// One documented exclusion, with its reason as a string:
/// `filter failed: <name>`, `missing field: <name>`, or
/// `non-finite score`.
#[pyclass(name = "Rejection", module = "douil", frozen)]
struct PyRejection {
    #[pyo3(get)]
    id: u64,
    #[pyo3(get)]
    reason: String,
}

#[pymethods]
impl PyRejection {
    fn __repr__(&self) -> String {
        format!("Rejection(id={}, reason={:?})", self.id, self.reason)
    }
}

/// Request statistics. Data conditions (missing values, non-finite
/// inputs or scores) are counted here, never raised as errors.
#[pyclass(name = "RankStats", module = "douil", frozen)]
struct PyRankStats {
    #[pyo3(get)]
    candidates: u64,
    #[pyo3(get)]
    eligible: u64,
    #[pyo3(get)]
    excluded: u64,
    #[pyo3(get)]
    missing_values: u64,
    /// Named `nonfinite_scores` in the Rust core.
    #[pyo3(get)]
    non_finite_scores: u64,
}

#[pymethods]
impl PyRankStats {
    fn __repr__(&self) -> String {
        format!(
            "RankStats(candidates={}, eligible={}, excluded={}, \
             missing_values={}, non_finite_scores={})",
            self.candidates,
            self.eligible,
            self.excluded,
            self.missing_values,
            self.non_finite_scores
        )
    }
}

/// Ranked output. Always carries rule identity, schema fingerprint,
/// statistics, and the determinism mode actually used.
#[pyclass(name = "RankOutput", module = "douil", frozen)]
struct PyRankOutput {
    #[pyo3(get)]
    items: Vec<Py<PyRankedItem>>,
    #[pyo3(get)]
    rejections: Vec<Py<PyRejection>>,
    #[pyo3(get)]
    stats: Py<PyRankStats>,
    #[pyo3(get)]
    rule_name: String,
    #[pyo3(get)]
    rule_version: String,
    #[pyo3(get)]
    schema_fingerprint: String,
    #[pyo3(get)]
    fast_math: bool,
}

#[pymethods]
impl PyRankOutput {
    fn __repr__(&self) -> String {
        format!(
            "RankOutput(items={}, rejections={}, rule_name={:?}, \
             rule_version={:?}, fast_math={})",
            self.items.len(),
            self.rejections.len(),
            self.rule_name,
            self.rule_version,
            self.fast_math
        )
    }
}

fn convert_output(py: Python<'_>, out: CoreOutput) -> PyResult<PyRankOutput> {
    let mut items = Vec::with_capacity(out.items.len());
    for item in out.items {
        let explanation = match item.explanation {
            Some(contributions) => {
                let mut converted = Vec::with_capacity(contributions.len());
                for c in contributions {
                    converted.push(Py::new(
                        py,
                        PyTermContribution {
                            term: c.term,
                            weight: c.weight,
                            raw: c.raw_value,
                            contribution: c.contribution,
                        },
                    )?);
                }
                Some(converted)
            }
            None => None,
        };
        items.push(Py::new(
            py,
            PyRankedItem {
                id: item.id,
                score: item.score,
                explanation,
            },
        )?);
    }
    let mut rejections = Vec::with_capacity(out.rejections.len());
    for rejection in out.rejections {
        let reason = match rejection.reason {
            RejectionReason::Filter(name) => format!("filter failed: {name}"),
            RejectionReason::MissingField(name) => format!("missing field: {name}"),
            RejectionReason::NonFiniteScore => "non-finite score".to_string(),
        };
        rejections.push(Py::new(
            py,
            PyRejection {
                id: rejection.id,
                reason,
            },
        )?);
    }
    let stats = Py::new(
        py,
        PyRankStats {
            candidates: out.stats.candidates,
            eligible: out.stats.eligible,
            excluded: out.stats.excluded,
            missing_values: out.stats.missing_values,
            non_finite_scores: out.stats.nonfinite_scores,
        },
    )?;
    Ok(PyRankOutput {
        items,
        rejections,
        stats,
        rule_name: out.rule_name,
        rule_version: out.rule_version,
        schema_fingerprint: out.schema_fingerprint,
        fast_math: out.fast_math,
    })
}

// ------------------------------------------------------------------ Plan ----

struct PlanInner {
    plan: CorePlan,
    schema: CoreSchema,
    params: Vec<ParamDef>,
}

/// A compiled plan: one schema plus one rule version, validated and
/// lowered. Immutable and shareable across threads; all rule errors
/// surface at compile time, never mid-request.
#[pyclass(name = "Plan", module = "douil", frozen)]
struct PyPlan {
    inner: Arc<PlanInner>,
}

#[pymethods]
impl PyPlan {
    /// Compile `schema` and `rules` into a plan. `fast_math=True`
    /// permits libm transcendentals and voids the cross-platform
    /// bitwise determinism guarantee; it is recorded in the output.
    #[staticmethod]
    #[pyo3(signature = (schema, rules, fast_math=false))]
    fn compile(
        py: Python<'_>,
        schema: &PySchema,
        rules: &PyRuleSet,
        fast_math: bool,
    ) -> PyResult<Self> {
        let plan =
            CorePlan::compile_with_options(&schema.inner, &rules.inner, PlanOptions { fast_math })
                .map_err(|e| core_err(py, e))?;
        Ok(PyPlan {
            inner: Arc::new(PlanInner {
                plan,
                schema: schema.inner.clone(),
                params: rules.inner.params.clone(),
            }),
        })
    }

    #[getter]
    fn rule_name(&self) -> &str {
        self.inner.plan.rule_name()
    }

    #[getter]
    fn rule_version(&self) -> &str {
        self.inner.plan.rule_version()
    }

    #[getter]
    fn schema_fingerprint(&self) -> &str {
        self.inner.plan.schema_fingerprint()
    }

    #[getter]
    fn fast_math(&self) -> bool {
        self.inner.plan.fast_math()
    }

    #[getter]
    fn cost_estimate(&self) -> usize {
        self.inner.plan.cost_estimate()
    }

    fn __repr__(&self) -> String {
        format!(
            "Plan(rule_name={:?}, rule_version={:?}, fast_math={})",
            self.rule_name(),
            self.rule_version(),
            self.fast_math()
        )
    }
}

// ---------------------------------------------------------------- Params ----

fn is_bool(value: &Bound<'_, PyAny>) -> bool {
    value.is_instance_of::<pyo3::types::PyBool>()
}

/// Convert a params dict to core `ParamValues`, typed by the
/// declared parameter types. Unknown and missing parameters are
/// passed to the core contract, which rejects them with
/// `invalid_parameters`; wrong Python types raise `TypeError`.
fn convert_params(
    declared: &[ParamDef],
    params: Option<&Bound<'_, PyDict>>,
) -> PyResult<ParamValues> {
    let mut values = ParamValues::new();
    let Some(params) = params else {
        return Ok(values);
    };
    for (key, value) in params.iter() {
        let name: String = key
            .extract()
            .map_err(|_| type_err("parameter names must be strings".into()))?;
        let Some(def) = declared.iter().find(|d| d.name == name) else {
            // Unknown parameter: insert a placeholder so the core
            // contract rejects it by name with invalid_parameters.
            values = values.set_number(name, 0.0);
            continue;
        };
        values = match def.param_type {
            ParamType::Number => {
                if is_bool(&value) {
                    return Err(type_err(format!(
                        "parameter '{name}' must be a number, got bool"
                    )));
                }
                let number: f64 = value
                    .extract()
                    .map_err(|_| type_err(format!("parameter '{name}' must be a number")))?;
                values.set_number(name, number)
            }
            ParamType::Timestamp => {
                if is_bool(&value) {
                    return Err(type_err(format!(
                        "parameter '{name}' must be an int (epoch milliseconds), got bool"
                    )));
                }
                let timestamp: i64 = value.extract().map_err(|_| {
                    type_err(format!(
                        "parameter '{name}' must be an int (epoch milliseconds)"
                    ))
                })?;
                values.set_timestamp(name, timestamp)
            }
            ParamType::CategorySet => {
                let labels: Vec<String> = value.extract().map_err(|_| {
                    type_err(format!(
                        "parameter '{name}' must be a list of category label strings"
                    ))
                })?;
                let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                values.set_category_set(name, &refs)
            }
        };
    }
    Ok(values)
}

fn rank_options(k: usize, explain: bool, rejection_cap: usize) -> RankOptions {
    RankOptions {
        k,
        explain,
        rejection_cap,
    }
}

// ---------------------------------------------------------- Buffer input ----

/// A held buffer export. The export is released on drop, which must
/// happen with the GIL held; prepared chunks are therefore dropped
/// only after core execution returns and the GIL is reacquired.
///
/// Reading the memory while the GIL is released follows the contract
/// documented on `Context.rank_columns`: the caller must not mutate
/// a buffer from another thread while ranking reads it.
struct BufferGuard {
    // Boxed: the view must never move. CPython may point the
    // shape/strides arrays into the view's own storage, so moving
    // a Py_buffer by value invalidates them.
    view: Box<pyo3::ffi::Py_buffer>,
    format: u8,
    big_endian: bool,
    len: usize,
}

// The export pins the underlying object; the memory stays valid
// while the guard lives. Concurrent mutation by the caller is
// excluded by the documented contract.
unsafe impl Send for BufferGuard {}

impl Drop for BufferGuard {
    fn drop(&mut self) {
        unsafe {
            pyo3::ffi::PyBuffer_Release(&mut *self.view);
        }
    }
}

impl BufferGuard {
    /// Try to acquire a 1-D buffer export. Returns `Ok(None)` when
    /// the object does not expose the buffer protocol.
    fn acquire(obj: &Bound<'_, PyAny>) -> PyResult<Option<BufferGuard>> {
        let mut view: Box<pyo3::ffi::Py_buffer> = Box::new(unsafe { std::mem::zeroed() });
        let rc = unsafe {
            pyo3::ffi::PyObject_GetBuffer(obj.as_ptr(), &mut *view, pyo3::ffi::PyBUF_RECORDS_RO)
        };
        if rc != 0 {
            // Not a buffer: clear the error and let the caller
            // decide how to report it.
            unsafe {
                pyo3::ffi::PyErr_Clear();
            }
            return Ok(None);
        }
        let mut guard = BufferGuard {
            view,
            format: b'B',
            big_endian: false,
            len: 0,
        };
        if guard.view.ndim == 0 {
            return Err(type_err(
                "expected a 1-dimensional buffer, got a 0-dimensional buffer".into(),
            ));
        }
        if guard.view.ndim > 1 {
            return Err(type_err(format!(
                "expected a 1-dimensional buffer, got {} dimensions",
                guard.view.ndim
            )));
        }
        if !guard.view.suboffsets.is_null() {
            return Err(type_err(
                "buffers with suboffsets (indirect buffers) are not supported".into(),
            ));
        }
        let (format, big_endian) = parse_format(guard.view.format)?;
        guard.format = format;
        guard.big_endian = big_endian;
        guard.len = if guard.view.shape.is_null() {
            (guard.view.len / guard.view.itemsize.max(1)) as usize
        } else {
            let shape = unsafe { *guard.view.shape };
            if shape < 0 {
                return Err(value_err("buffer has a negative length".into()));
            }
            shape as usize
        };
        Ok(Some(guard))
    }

    fn itemsize(&self) -> usize {
        self.view.itemsize as usize
    }

    fn stride(&self) -> isize {
        if self.view.strides.is_null() {
            self.view.itemsize
        } else {
            unsafe { *self.view.strides }
        }
    }

    fn is_contiguous(&self) -> bool {
        self.stride() == self.view.itemsize
    }

    fn is_native_endian(&self) -> bool {
        self.big_endian == cfg!(target_endian = "big")
    }

    /// Raw element bytes at index `i`.
    fn element_bytes(&self, i: usize) -> &[u8] {
        let offset = (i as isize) * self.stride();
        unsafe {
            let ptr = (self.view.buf as *const u8).offset(offset);
            std::slice::from_raw_parts(ptr, self.itemsize())
        }
    }

    /// Zero-copy typed slice. Caller must have checked format,
    /// endianness, contiguity, and alignment.
    unsafe fn as_slice<T>(&self) -> &[T] {
        std::slice::from_raw_parts(self.view.buf as *const T, self.len)
    }

    fn is_aligned<T>(&self) -> bool {
        (self.view.buf as usize).is_multiple_of(std::mem::align_of::<T>())
    }
}

fn parse_format(format: *mut std::os::raw::c_char) -> PyResult<(u8, bool)> {
    if format.is_null() {
        return Ok((b'B', false));
    }
    let text = unsafe { std::ffi::CStr::from_ptr(format) }
        .to_str()
        .map_err(|_| type_err("buffer format is not valid text".into()))?;
    let mut chars = text.chars();
    let first = chars.next().unwrap_or('B');
    let (big_endian, code) = match first {
        '@' | '=' => (cfg!(target_endian = "big"), chars.next().unwrap_or('B')),
        '<' => (false, chars.next().unwrap_or('B')),
        '>' | '!' => (true, chars.next().unwrap_or('B')),
        other => (cfg!(target_endian = "big"), other),
    };
    if chars.next().is_some() {
        return Err(type_err(format!(
            "structured buffer format {text:?} is not supported; \
             pass one column per field"
        )));
    }
    Ok((code as u8, big_endian))
}

/// A decoded numeric buffer element, kept in exact integer form
/// where possible so range checks never lose precision.
#[derive(Clone, Copy)]
enum Num {
    Float(f64),
    Int(i128),
    UInt(u128),
    Bool(bool),
}

impl Num {
    fn to_f64(self) -> f64 {
        match self {
            Num::Float(v) => v,
            Num::Int(v) => v as f64,
            Num::UInt(v) => v as f64,
            Num::Bool(v) => {
                if v {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    fn to_i64(self, what: &str) -> PyResult<i64> {
        let out_of_range = || value_err(format!("{what} value out of i64 range"));
        match self {
            Num::Int(v) => i64::try_from(v).map_err(|_| out_of_range()),
            Num::UInt(v) => i64::try_from(v).map_err(|_| out_of_range()),
            Num::Bool(v) => Ok(i64::from(v)),
            Num::Float(v) => {
                if v.is_finite()
                    && v.fract() == 0.0
                    && v >= i64::MIN as f64
                    && v < 9.223_372_036_854_776e18
                {
                    Ok(v as i64)
                } else {
                    Err(value_err(format!(
                        "{what} value {v} is not an integer in i64 range"
                    )))
                }
            }
        }
    }

    fn to_u64(self, what: &str) -> PyResult<u64> {
        let out_of_range = || value_err(format!("{what} value out of u64 range"));
        match self {
            Num::UInt(v) => u64::try_from(v).map_err(|_| out_of_range()),
            Num::Int(v) => u64::try_from(v).map_err(|_| out_of_range()),
            Num::Bool(v) => Ok(u64::from(v)),
            Num::Float(v) => {
                if v.is_finite()
                    && v.fract() == 0.0
                    && (0.0..1.844_674_407_370_955_2e19).contains(&v)
                {
                    Ok(v as u64)
                } else {
                    Err(value_err(format!(
                        "{what} value {v} is not an integer in u64 range"
                    )))
                }
            }
        }
    }

    fn to_u32(self, what: &str) -> PyResult<u32> {
        let value = self.to_u64(what)?;
        u32::try_from(value).map_err(|_| value_err(format!("{what} value out of u32 range")))
    }

    fn to_bool(self, what: &str) -> PyResult<bool> {
        // Strict: only 0 and 1 convert. A stray 2 or 0.5 in a bool
        // column is a data bug, not a truthy value.
        match self {
            Num::Bool(v) => Ok(v),
            Num::Int(0) | Num::UInt(0) => Ok(false),
            Num::Int(1) | Num::UInt(1) => Ok(true),
            Num::Float(0.0) => Ok(false),
            Num::Float(1.0) => Ok(true),
            _ => Err(value_err(format!(
                "{what} value is not 0 or 1, cannot convert to bool"
            ))),
        }
    }
}

/// IEEE 754 half precision to f64, exact for every input.
fn f16_to_f64(bits: u16) -> f64 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = (bits >> 10) & 0x1f;
    let fraction = f64::from(bits & 0x3ff);
    match exponent {
        0 => sign * (fraction / 1024.0) * f64::powi(2.0, -14),
        31 => {
            if fraction == 0.0 {
                sign * f64::INFINITY
            } else {
                f64::NAN
            }
        }
        e => sign * (1.0 + fraction / 1024.0) * f64::powi(2.0, i32::from(e) - 15),
    }
}

fn decode_element(guard: &BufferGuard, i: usize) -> PyResult<Num> {
    let bytes = guard.element_bytes(i);
    let be = guard.big_endian;
    macro_rules! read_int {
        ($t:ty) => {{
            let mut buf = [0u8; std::mem::size_of::<$t>()];
            buf.copy_from_slice(&bytes[..std::mem::size_of::<$t>()]);
            if be {
                <$t>::from_be_bytes(buf)
            } else {
                <$t>::from_le_bytes(buf)
            }
        }};
    }
    let num = match guard.format {
        b'e' => Num::Float(f16_to_f64(read_int!(u16))),
        b'f' => Num::Float(read_int!(f32) as f64),
        b'd' => Num::Float(read_int!(f64)),
        b'b' => Num::Int(read_int!(i8) as i128),
        b'B' => Num::UInt(read_int!(u8) as u128),
        b'h' => Num::Int(read_int!(i16) as i128),
        b'H' => Num::UInt(read_int!(u16) as u128),
        b'i' | b'l' => {
            // 'l' is C long: 8 bytes on LP64, 4 on Windows. The
            // itemsize decides; never assume.
            if guard.itemsize() == 8 {
                Num::Int(read_int!(i64) as i128)
            } else {
                Num::Int(read_int!(i32) as i128)
            }
        }
        b'I' | b'L' => {
            if guard.itemsize() == 8 {
                Num::UInt(read_int!(u64) as u128)
            } else {
                Num::UInt(read_int!(u32) as u128)
            }
        }
        b'q' => Num::Int(read_int!(i64) as i128),
        b'Q' => Num::UInt(read_int!(u64) as u128),
        b'n' => Num::Int(read_int!(isize) as i128),
        b'N' => Num::UInt(read_int!(usize) as u128),
        b'?' => Num::Bool(bytes[0] != 0),
        other => {
            return Err(type_err(format!(
                "unsupported buffer format {:?}; expected a numeric format",
                other as char
            )))
        }
    };
    Ok(num)
}

// --------------------------------------------------------- Prepared input ----

enum ColumnDataOwned {
    Float(Vec<f64>),
    Int(Vec<i64>),
    Bool(Vec<bool>),
    Category(Vec<u32>),
    Timestamp(Vec<i64>),
    BufferFloat(BufferGuard),
    BufferInt(BufferGuard),
    BufferBool(BufferGuard),
    BufferCategory(BufferGuard),
    BufferTimestamp(BufferGuard),
}

struct PreparedColumn {
    data: ColumnDataOwned,
    valid: Option<Vec<bool>>,
}

impl PreparedColumn {
    fn as_column(&self) -> Column<'_> {
        let data = match &self.data {
            ColumnDataOwned::Float(v) => douil::ColumnData::Float64(v),
            ColumnDataOwned::Int(v) => douil::ColumnData::Int(v),
            ColumnDataOwned::Bool(v) => douil::ColumnData::Bool(v),
            ColumnDataOwned::Category(v) => douil::ColumnData::Category(v),
            ColumnDataOwned::Timestamp(v) => douil::ColumnData::Timestamp(v),
            // Safety: format, endianness, contiguity, and alignment
            // were checked at preparation; the export is held in
            // this struct until after execution; bool bytes were
            // validated to be 0 or 1.
            ColumnDataOwned::BufferFloat(g) => {
                douil::ColumnData::Float64(unsafe { g.as_slice::<f64>() })
            }
            ColumnDataOwned::BufferInt(g) => douil::ColumnData::Int(unsafe { g.as_slice::<i64>() }),
            ColumnDataOwned::BufferBool(g) => {
                douil::ColumnData::Bool(unsafe { g.as_slice::<bool>() })
            }
            ColumnDataOwned::BufferCategory(g) => {
                douil::ColumnData::Category(unsafe { g.as_slice::<u32>() })
            }
            ColumnDataOwned::BufferTimestamp(g) => {
                douil::ColumnData::Timestamp(unsafe { g.as_slice::<i64>() })
            }
        };
        Column {
            data,
            valid: self.valid.as_deref(),
        }
    }
}

enum IdsOwned {
    Vec(Vec<u64>),
    Buffer(BufferGuard),
}

impl IdsOwned {
    fn as_slice(&self) -> &[u64] {
        match self {
            IdsOwned::Vec(v) => v,
            // Safety: see PreparedColumn::as_column.
            IdsOwned::Buffer(g) => unsafe { g.as_slice::<u64>() },
        }
    }
}

struct PreparedChunk {
    ids: IdsOwned,
    columns: Vec<PreparedColumn>,
}

// Prepared chunks hold buffer exports and owned vectors only; they
// are read during GIL-released execution under the documented
// no-concurrent-mutation contract, and dropped with the GIL held.
unsafe impl Send for PreparedChunk {}

impl PreparedChunk {
    fn as_chunk(&self) -> Chunk<'_> {
        Chunk::new(
            self.ids.as_slice(),
            self.columns.iter().map(PreparedColumn::as_column).collect(),
        )
    }
}

fn extract_id(value: &Bound<'_, PyAny>, what: &str) -> PyResult<u64> {
    if is_bool(value) {
        return Err(type_err(format!("{what} must be an int, got bool")));
    }
    value
        .extract::<u64>()
        .map_err(|_| type_err(format!("{what} must be an int in u64 range")))
}

fn prepare_ids(obj: &Bound<'_, PyAny>) -> PyResult<IdsOwned> {
    if obj.is_instance_of::<pyo3::types::PyBytes>()
        || obj.is_instance_of::<pyo3::types::PyByteArray>()
    {
        return Err(type_err(
            "ids must be a list of ints or a buffer of u64, got bytes".into(),
        ));
    }
    if let Some(guard) = BufferGuard::acquire(obj)? {
        if guard.format == b'?' {
            return Err(type_err(
                "ids must be a list of ints or a buffer of u64, got a bool buffer".into(),
            ));
        }
        if guard.format == b'Q'
            && guard.itemsize() == 8
            && guard.is_contiguous()
            && guard.is_native_endian()
            && guard.is_aligned::<u64>()
        {
            return Ok(IdsOwned::Buffer(guard));
        }
        let mut ids = Vec::with_capacity(guard.len);
        for i in 0..guard.len {
            ids.push(decode_element(&guard, i)?.to_u64("id")?);
        }
        return Ok(IdsOwned::Vec(ids));
    }
    let items: Vec<Bound<'_, PyAny>> = obj
        .try_iter()
        .map_err(|_| type_err("ids must be a list of ints or a buffer of u64".into()))?
        .collect::<PyResult<Vec<_>>>()?;
    let mut ids = Vec::with_capacity(items.len());
    for item in &items {
        ids.push(extract_id(item, "id")?);
    }
    Ok(IdsOwned::Vec(ids))
}

/// Exact buffer format for zero-copy per field type, per design:
/// Float `d`, Int/Timestamp `q`, Category `I`, Bool `?`.
fn exact_format(field_type: &FieldType) -> (u8, usize) {
    match field_type {
        FieldType::Float => (b'd', 8),
        FieldType::Int | FieldType::Timestamp => (b'q', 8),
        FieldType::Category { .. } => (b'I', 4),
        FieldType::Bool => (b'?', 1),
    }
}

fn prepare_column_from_buffer(field: &FieldDef, guard: BufferGuard) -> PyResult<PreparedColumn> {
    if guard.format == b'?' && !matches!(field.field_type, FieldType::Bool) {
        return Err(type_err(format!(
            "column '{}' is not a bool field; a bool-format buffer              does not convert to numbers",
            field.name
        )));
    }
    let (format, itemsize) = exact_format(&field.field_type);
    let zero_copy = guard.format == format
        && guard.itemsize() == itemsize
        && guard.is_contiguous()
        && guard.is_native_endian();
    if zero_copy {
        let aligned = match field.field_type {
            FieldType::Float => guard.is_aligned::<f64>(),
            FieldType::Int | FieldType::Timestamp => guard.is_aligned::<i64>(),
            FieldType::Category { .. } => guard.is_aligned::<u32>(),
            FieldType::Bool => {
                // Rust bool must be 0 or 1; validate before casting.
                (0..guard.len).all(|i| guard.element_bytes(i)[0] <= 1)
            }
        };
        if aligned {
            let data = match field.field_type {
                FieldType::Float => ColumnDataOwned::BufferFloat(guard),
                FieldType::Int => ColumnDataOwned::BufferInt(guard),
                FieldType::Bool => ColumnDataOwned::BufferBool(guard),
                FieldType::Category { .. } => ColumnDataOwned::BufferCategory(guard),
                FieldType::Timestamp => ColumnDataOwned::BufferTimestamp(guard),
            };
            return Ok(PreparedColumn { data, valid: None });
        }
    }
    // Wrong format, endianness, stride, or alignment: convert once.
    let what = format!("column '{}'", field.name);
    let data = match field.field_type {
        FieldType::Float => {
            let mut values = Vec::with_capacity(guard.len);
            for i in 0..guard.len {
                values.push(decode_element(&guard, i)?.to_f64());
            }
            ColumnDataOwned::Float(values)
        }
        FieldType::Int => {
            let mut values = Vec::with_capacity(guard.len);
            for i in 0..guard.len {
                values.push(decode_element(&guard, i)?.to_i64(&what)?);
            }
            ColumnDataOwned::Int(values)
        }
        FieldType::Timestamp => {
            let mut values = Vec::with_capacity(guard.len);
            for i in 0..guard.len {
                values.push(decode_element(&guard, i)?.to_i64(&what)?);
            }
            ColumnDataOwned::Timestamp(values)
        }
        FieldType::Bool => {
            let mut values = Vec::with_capacity(guard.len);
            for i in 0..guard.len {
                values.push(decode_element(&guard, i)?.to_bool(&what)?);
            }
            ColumnDataOwned::Bool(values)
        }
        FieldType::Category { .. } => {
            let mut values = Vec::with_capacity(guard.len);
            for i in 0..guard.len {
                values.push(decode_element(&guard, i)?.to_u32(&what)?);
            }
            ColumnDataOwned::Category(values)
        }
    };
    Ok(PreparedColumn { data, valid: None })
}

fn list_items<'py>(field: &FieldDef, obj: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    if let Ok(list) = obj.cast::<PyList>() {
        return Ok(list.iter().collect());
    }
    if let Ok(tuple) = obj.cast::<PyTuple>() {
        return Ok(tuple.iter().collect());
    }
    Err(type_err(format!(
        "column '{}' must be a list, tuple, or buffer-protocol object",
        field.name
    )))
}

fn prepare_column_from_list(field: &FieldDef, obj: &Bound<'_, PyAny>) -> PyResult<PreparedColumn> {
    let items = list_items(field, obj)?;
    let mut valid = vec![true; items.len()];
    let mut any_missing = false;
    macro_rules! collect_typed {
        ($convert:expr) => {{
            let mut values = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                if item.is_none() {
                    valid[i] = false;
                    any_missing = true;
                    values.push(Default::default());
                } else {
                    values.push($convert(item)?);
                }
            }
            values
        }};
    }
    let name = field.name.as_str();
    let data = match &field.field_type {
        FieldType::Float => ColumnDataOwned::Float(collect_typed!(|item: &Bound<'_, PyAny>| {
            if is_bool(item) {
                Err(type_err(format!(
                    "column '{name}' must contain numbers or None, got bool"
                )))
            } else {
                item.extract::<f64>()
                    .map_err(|_| type_err(format!("column '{name}' must contain numbers or None")))
            }
        })),
        FieldType::Int => ColumnDataOwned::Int(collect_typed!(|item: &Bound<'_, PyAny>| {
            if is_bool(item) {
                Err(type_err(format!(
                    "column '{name}' must contain ints or None, got bool"
                )))
            } else {
                item.extract::<i64>()
                    .map_err(|_| type_err(format!("column '{name}' must contain ints or None")))
            }
        })),
        FieldType::Timestamp => {
            ColumnDataOwned::Timestamp(collect_typed!(|item: &Bound<'_, PyAny>| {
                if is_bool(item) {
                    Err(type_err(format!(
                        "column '{name}' must contain ints (epoch milliseconds) or None, got bool"
                    )))
                } else {
                    item.extract::<i64>().map_err(|_| {
                        type_err(format!(
                            "column '{name}' must contain ints (epoch milliseconds) or None"
                        ))
                    })
                }
            }))
        }
        FieldType::Bool => ColumnDataOwned::Bool(collect_typed!(|item: &Bound<'_, PyAny>| {
            item.extract::<bool>()
                .map_err(|_| type_err(format!("column '{name}' must contain bools or None")))
        })),
        FieldType::Category { labels } => {
            ColumnDataOwned::Category(collect_typed!(|item: &Bound<'_, PyAny>| {
                if let Ok(label) = item.extract::<String>() {
                    labels
                        .iter()
                        .position(|l| l == &label)
                        .map(|i| i as u32)
                        .ok_or_else(|| {
                            value_err(format!(
                                "unknown category label {label:?} for field '{name}'"
                            ))
                        })
                } else if is_bool(item) {
                    Err(type_err(format!(
                        "column '{name}' must contain category labels, codes, or None, got bool"
                    )))
                } else {
                    item.extract::<u32>().map_err(|_| {
                        type_err(format!(
                            "column '{name}' must contain category labels, codes, or None"
                        ))
                    })
                }
            }))
        }
    };
    Ok(PreparedColumn {
        data,
        valid: if any_missing { Some(valid) } else { None },
    })
}

fn prepare_column(field: &FieldDef, obj: &Bound<'_, PyAny>) -> PyResult<PreparedColumn> {
    // Strings are iterable but never a column; reject before the
    // buffer attempt so the error names the real problem.
    if obj.is_instance_of::<pyo3::types::PyString>() {
        return Err(type_err(format!(
            "column '{}' must be a list, tuple, or buffer-protocol object, got str",
            field.name
        )));
    }
    if (obj.is_instance_of::<pyo3::types::PyBytes>()
        || obj.is_instance_of::<pyo3::types::PyByteArray>())
        && !matches!(field.field_type, FieldType::Bool)
    {
        // Bytes are a natural 0/1 bool column, but as a numeric
        // column they silently become byte values; reject there.
        return Err(type_err(format!(
            "column '{}' must be a list, tuple, or buffer-protocol object, got bytes; \
             wrap numeric data in array or a memoryview cast instead",
            field.name
        )));
    }
    if let Some(guard) = BufferGuard::acquire(obj)? {
        return prepare_column_from_buffer(field, guard);
    }
    prepare_column_from_list(field, obj)
}

fn prepare_chunk(
    schema: &CoreSchema,
    ids: &Bound<'_, PyAny>,
    columns: &Bound<'_, PyDict>,
) -> PyResult<PreparedChunk> {
    for (key, _) in columns.iter() {
        let name: String = key
            .extract()
            .map_err(|_| type_err("column names must be strings".into()))?;
        if schema.field_id(&name).is_none() {
            return Err(value_err(format!(
                "unknown column '{name}': not a field in the schema"
            )));
        }
    }
    let mut prepared_columns = Vec::with_capacity(schema.fields.len());
    for field in &schema.fields {
        let column = columns.get_item(&field.name)?.ok_or_else(|| {
            value_err(format!(
                "missing column '{}': every schema field needs a column",
                field.name
            ))
        })?;
        prepared_columns.push(prepare_column(field, &column)?);
    }
    Ok(PreparedChunk {
        ids: prepare_ids(ids)?,
        columns: prepared_columns,
    })
}

fn row_value(field: &FieldDef, value: &Bound<'_, PyAny>) -> PyResult<Option<Value>> {
    if value.is_none() {
        return Ok(None);
    }
    let name = field.name.as_str();
    let converted = match &field.field_type {
        FieldType::Float => {
            if is_bool(value) {
                return Err(type_err(format!(
                    "field '{name}' must be a number, got bool"
                )));
            }
            Value::Float(
                value
                    .extract::<f64>()
                    .map_err(|_| type_err(format!("field '{name}' must be a number")))?,
            )
        }
        FieldType::Int => {
            if is_bool(value) {
                return Err(type_err(format!("field '{name}' must be an int, got bool")));
            }
            Value::Int(
                value
                    .extract::<i64>()
                    .map_err(|_| type_err(format!("field '{name}' must be an int")))?,
            )
        }
        FieldType::Timestamp => {
            if is_bool(value) {
                return Err(type_err(format!(
                    "field '{name}' must be an int (epoch milliseconds), got bool"
                )));
            }
            Value::Timestamp(value.extract::<i64>().map_err(|_| {
                type_err(format!(
                    "field '{name}' must be an int (epoch milliseconds)"
                ))
            })?)
        }
        FieldType::Bool => Value::Bool(
            value
                .extract::<bool>()
                .map_err(|_| type_err(format!("field '{name}' must be a bool")))?,
        ),
        FieldType::Category { labels } => {
            if let Ok(label) = value.extract::<String>() {
                let code = labels.iter().position(|l| l == &label).ok_or_else(|| {
                    value_err(format!(
                        "unknown category label {label:?} for field '{name}'"
                    ))
                })?;
                Value::Category(code as u32)
            } else if is_bool(value) {
                return Err(type_err(format!(
                    "field '{name}' must be a category label or code, got bool"
                )));
            } else {
                Value::Category(value.extract::<u32>().map_err(|_| {
                    type_err(format!("field '{name}' must be a category label or code"))
                })?)
            }
        }
    };
    Ok(Some(converted))
}

fn prepare_rows(schema: &CoreSchema, rows: &Bound<'_, PyAny>) -> PyResult<Vec<Row>> {
    let items: Vec<Bound<'_, PyAny>> = rows
        .try_iter()
        .map_err(|_| type_err("rows must be an iterable of dicts".into()))?
        .collect::<PyResult<Vec<_>>>()?;
    let mut prepared = Vec::with_capacity(items.len());
    for item in &items {
        let dict = item
            .cast::<PyDict>()
            .map_err(|_| type_err("each row must be a dict with 'id' plus field values".into()))?;
        let id_value = dict
            .get_item("id")?
            .ok_or_else(|| value_err("each row dict must contain an 'id'".into()))?;
        let id = extract_id(&id_value, "row id")?;
        for (key, _) in dict.iter() {
            let name: String = key
                .extract()
                .map_err(|_| type_err("row keys must be strings".into()))?;
            if name != "id" && schema.field_id(&name).is_none() {
                return Err(value_err(format!(
                    "unknown field '{name}' in row: not a field in the schema"
                )));
            }
        }
        let mut values = Vec::with_capacity(schema.fields.len());
        for field in &schema.fields {
            match dict.get_item(&field.name)? {
                Some(value) => values.push(row_value(field, &value)?),
                // An absent key is a missing value, like None.
                None => values.push(None),
            }
        }
        prepared.push(Row { id, values });
    }
    Ok(prepared)
}

// --------------------------------------------------------------- Context ----

/// Execution context: owns reusable buffers for one plan.
///
/// A `Context` is not thread-safe, mirroring the Rust core: calling
/// rank methods concurrently on one context raises instead of
/// corrupting state. Create one context per thread; the `Plan`
/// itself is immutable and shareable.
#[pyclass(name = "Context", module = "douil")]
struct PyContext {
    // Declared first so it drops before `inner`: the core context
    // borrows the plan inside `inner`.
    ctx: Option<CoreContext<'static>>,
    inner: Arc<PlanInner>,
}

#[pymethods]
impl PyContext {
    #[new]
    fn new(plan: &PyPlan) -> Self {
        let inner = Arc::clone(&plan.inner);
        // Safety: `inner` keeps the plan alive for the whole life
        // of this struct, and `ctx` is declared (and therefore
        // dropped) before `inner`. The plan is never mutated.
        let plan_ref: &'static CorePlan = unsafe { &*(&inner.plan as *const CorePlan) };
        PyContext {
            ctx: Some(CoreContext::new(plan_ref)),
            inner,
        }
    }

    /// Rank one columnar chunk.
    ///
    /// `ids` is a list of ints or a u64 buffer. `columns` maps every
    /// schema field name to a list/tuple (converted; `None` is a
    /// missing value; category fields accept labels or codes) or a
    /// buffer-protocol object. Exact buffer formats are read
    /// zero-copy: Float `d`, Int/Timestamp `q`, Category `I`,
    /// Bool `?`, ids `Q`. Other numeric formats (for example
    /// float32 `f` or int32 `i`) are converted once.
    ///
    /// The GIL is released during ranking. Do not mutate a buffer
    /// from another thread while ranking reads it.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (ids, columns, params=None, k=UsizeArg(20), explain=false, rejection_cap=UsizeArg(100)))]
    fn rank_columns(
        &mut self,
        py: Python<'_>,
        ids: &Bound<'_, PyAny>,
        columns: &Bound<'_, PyDict>,
        params: Option<&Bound<'_, PyDict>>,
        k: UsizeArg,
        explain: bool,
        rejection_cap: UsizeArg,
    ) -> PyResult<PyRankOutput> {
        let prepared = prepare_chunk(&self.inner.schema, ids, columns)?;
        let values = convert_params(&self.inner.params, params)?;
        let options = rank_options(k.0, explain, rejection_cap.0);
        self.run_prepared(py, vec![prepared], values, options)
    }

    /// Rank an iterable of `(ids, columns)` chunks. Chunks are
    /// pulled and prepared with the GIL held, then ranked in one
    /// GIL-released core call; results are identical to one big
    /// chunk. Buffer exports are held until ranking finishes.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (chunks, params=None, k=UsizeArg(20), explain=false, rejection_cap=UsizeArg(100)))]
    fn rank_chunks(
        &mut self,
        py: Python<'_>,
        chunks: &Bound<'_, PyAny>,
        params: Option<&Bound<'_, PyDict>>,
        k: UsizeArg,
        explain: bool,
        rejection_cap: UsizeArg,
    ) -> PyResult<PyRankOutput> {
        let mut prepared = Vec::new();
        let iterator = chunks
            .try_iter()
            .map_err(|_| type_err("chunks must be an iterable of (ids, columns) pairs".into()))?;
        for item in iterator {
            let item = item?;
            let pair = item
                .cast::<PyTuple>()
                .map_err(|_| type_err("each chunk must be an (ids, columns) tuple".into()))?;
            if pair.len() != 2 {
                return Err(type_err(
                    "each chunk must be an (ids, columns) tuple".into(),
                ));
            }
            let columns = pair.get_item(1)?;
            let columns = columns
                .cast::<PyDict>()
                .map_err(|_| type_err("chunk columns must be a dict".into()))?;
            prepared.push(prepare_chunk(
                &self.inner.schema,
                &pair.get_item(0)?,
                columns,
            )?);
        }
        let values = convert_params(&self.inner.params, params)?;
        let options = rank_options(k.0, explain, rejection_cap.0);
        self.run_prepared(py, prepared, values, options)
    }

    /// Rank rows: an iterable of dicts, each with `id` plus field
    /// values (absent key or `None` is a missing value; category
    /// fields accept labels or codes). This is the convenience
    /// path; conversion cost is part of the call.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (rows, params=None, k=UsizeArg(20), explain=false, rejection_cap=UsizeArg(100)))]
    fn rank_rows(
        &mut self,
        py: Python<'_>,
        rows: &Bound<'_, PyAny>,
        params: Option<&Bound<'_, PyDict>>,
        k: UsizeArg,
        explain: bool,
        rejection_cap: UsizeArg,
    ) -> PyResult<PyRankOutput> {
        let prepared_rows = prepare_rows(&self.inner.schema, rows)?;
        let values = convert_params(&self.inner.params, params)?;
        let options = rank_options(k.0, explain, rejection_cap.0);
        let mut ctx = self.ctx.take().expect("context present");
        let (ctx, result) = py.detach(move || {
            let result = ctx.rank_rows(&prepared_rows, &values, options);
            (ctx, result)
        });
        self.ctx = Some(ctx);
        convert_output(py, result.map_err(|e| core_err(py, e))?)
    }

    fn __repr__(&self) -> String {
        format!(
            "Context(plan=Plan(rule_name={:?}, rule_version={:?}))",
            self.inner.plan.rule_name(),
            self.inner.plan.rule_version()
        )
    }
}

impl PyContext {
    fn run_prepared(
        &mut self,
        py: Python<'_>,
        prepared: Vec<PreparedChunk>,
        values: ParamValues,
        options: RankOptions,
    ) -> PyResult<PyRankOutput> {
        let mut ctx = self.ctx.take().expect("context present");
        // `prepared` moves into the closure so buffer exports stay
        // held during execution, and it is dropped after `detach`
        // returns, with the GIL held again.
        let (ctx, prepared, result) = py.detach(move || {
            let chunks: Vec<Chunk<'_>> = prepared.iter().map(PreparedChunk::as_chunk).collect();
            let result = ctx.rank(chunks, &values, options);
            (ctx, prepared, result)
        });
        self.ctx = Some(ctx);
        drop(prepared);
        convert_output(py, result.map_err(|e| core_err(py, e))?)
    }
}

// ---------------------------------------------------------------- Module ----

#[pymodule]
#[pyo3(name = "_core")]
fn douil_module(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add("DouilError", py.get_type::<DouilError>())?;
    m.add_class::<PyExpr>()?;
    m.add_class::<PySchema>()?;
    m.add_class::<PySchemaBuilder>()?;
    m.add_class::<PyRuleSet>()?;
    m.add_class::<PyRuleSetBuilder>()?;
    m.add_class::<PyPlan>()?;
    m.add_class::<PyContext>()?;
    m.add_class::<PyRankOutput>()?;
    m.add_class::<PyRankedItem>()?;
    m.add_class::<PyTermContribution>()?;
    m.add_class::<PyRejection>()?;
    m.add_class::<PyRankStats>()?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;

    macro_rules! add_fn {
        ($name:ident) => {
            m.add_function(wrap_pyfunction!($name, m)?)?;
        };
    }
    add_fn!(field);
    add_fn!(param);
    add_fn!(constant);
    add_fn!(is_missing);
    add_fn!(add);
    add_fn!(sub);
    add_fn!(mul);
    add_fn!(neg);
    add_fn!(abs);
    add_fn!(min);
    add_fn!(max);
    add_fn!(clamp);
    add_fn!(saturate);
    add_fn!(log1p);
    add_fn!(decay);
    add_fn!(recency);
    add_fn!(category_match);
    add_fn!(category_eq);
    add_fn!(and_);
    add_fn!(or_);
    add_fn!(not_);
    add_fn!(eq);
    add_fn!(ne);
    add_fn!(lt);
    add_fn!(le);
    add_fn!(gt);
    add_fn!(ge);
    add_fn!(if_then_else);
    Ok(())
}

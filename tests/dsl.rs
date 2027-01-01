use douil::ast::*;
use douil::{Error, RuleSet};

fn parse_expr(text: &str) -> Expr {
    let doc = format!(
        "ruleset \"t\" version \"1\" {{ param p: number; param now: timestamp; \
         param kinds: category_set; term \"x\" weight 1: {text}; }}"
    );
    RuleSet::from_dsl(&doc).unwrap().terms[0].expr.clone()
}

fn parse_err(text: &str) -> Error {
    RuleSet::from_dsl(text).unwrap_err()
}

fn expr_err(text: &str) -> Error {
    let doc = format!("ruleset \"t\" version \"1\" {{ term \"x\" weight 1: {text}; }}");
    RuleSet::from_dsl(&doc).unwrap_err()
}

// ------------------------------------------------------------ golden ----

#[test]
fn golden_products() {
    let parsed = RuleSet::from_dsl(include_str!("fixtures/products.dsl")).unwrap();
    let built = RuleSet::builder("product-ranking", "2026-12-30.1")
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
        .build()
        .unwrap();
    assert_eq!(parsed, built);
    assert_eq!(parsed.to_json().unwrap(), built.to_json().unwrap());
}

#[test]
fn golden_agent_memory() {
    let parsed = RuleSet::from_dsl(include_str!("fixtures/agent_memory.dsl")).unwrap();
    let built = RuleSet::builder("memory-ranking", "1")
        .param_timestamp("now")
        .param_category_set("wanted_kinds")
        .term("similarity", 0.5, field("similarity"))
        .term("recency", 0.3, recency("created_at", "now", 168.0))
        .term("kind-match", 0.2, category_match("kind", "wanted_kinds"))
        .term("importance", 0.1, saturate(field("importance"), 5.0))
        .build()
        .unwrap();
    assert_eq!(parsed, built);
    assert_eq!(parsed.to_json().unwrap(), built.to_json().unwrap());
}

#[test]
fn golden_files() {
    let parsed = RuleSet::from_dsl(include_str!("fixtures/files.dsl")).unwrap();
    let built = RuleSet::builder("file-ranking", "1")
        .param_timestamp("now")
        .param_category_set("wanted_kinds")
        .term("name-match", 0.6, field("name_match"))
        .term("kind-match", 0.2, category_match("kind", "wanted_kinds"))
        .term("recency", 0.15, recency("modified_at", "now", 720.0))
        .term("size", -0.05, saturate(log1p(field("size_bytes")), 10.0))
        .build()
        .unwrap();
    assert_eq!(parsed, built);
    assert_eq!(parsed.to_json().unwrap(), built.to_json().unwrap());
}

#[test]
fn golden_illustration() {
    let parsed = RuleSet::from_dsl(include_str!("fixtures/illustration.dsl")).unwrap();
    let built = RuleSet::builder("illustration", "1")
        .param_timestamp("now")
        .param_number("floor")
        .filter("active", field("active"))
        .filter("known-price", not(is_missing("price")))
        .filter("not-archived", not(category_eq("kind", "archive")))
        .filter(
            "sane",
            and(
                ge(field("price"), param("floor")),
                or(ge(field("rating"), constant(3.0)), field("verified")),
            ),
        )
        .term(
            "value",
            0.4,
            mul(
                clamp(field("rating"), 0.0, 5.0),
                saturate(abs(field("delta")), 2.0),
            ),
        )
        .term("fresh", 0.3, decay(field("age_hours"), 48.0))
        .term(
            "capped",
            0.2,
            min(field("score_a"), max(field("score_b"), constant(0.25))),
        )
        .term(
            "boost",
            0.1,
            if_then_else(
                category_eq("kind", "document"),
                constant(1.0),
                constant(0.0),
            ),
        )
        .build()
        .unwrap();
    assert_eq!(parsed, built);
    assert_eq!(parsed.to_json().unwrap(), built.to_json().unwrap());
}

// ------------------------------------------------------- variant cover ----

#[test]
fn every_variant_reachable() {
    let cases: Vec<(&str, Expr)> = vec![
        ("a", field("a")),
        ("$p", param("p")),
        ("0.5", constant(0.5)),
        ("is_missing(a)", is_missing("a")),
        ("a + b", add(field("a"), field("b"))),
        ("a - b", sub(field("a"), field("b"))),
        ("a * b", mul(field("a"), field("b"))),
        ("-a", neg(field("a"))),
        ("abs(a)", abs(field("a"))),
        ("min(a, b)", min(field("a"), field("b"))),
        ("max(a, b)", max(field("a"), field("b"))),
        ("clamp(a, -1, 2)", clamp(field("a"), -1.0, 2.0)),
        ("saturate(a, 5)", saturate(field("a"), 5.0)),
        ("log1p(a)", log1p(field("a"))),
        ("decay(a, 48)", decay(field("a"), 48.0)),
        ("recency(ts, $now, 168)", recency("ts", "now", 168.0)),
        ("kind in $kinds", category_match("kind", "kinds")),
        ("kind == \"doc\"", category_eq("kind", "doc")),
        ("kind != \"doc\"", not(category_eq("kind", "doc"))),
        ("a and b", and(field("a"), field("b"))),
        ("a or b", or(field("a"), field("b"))),
        ("not a", not(field("a"))),
        ("a == b", eq(field("a"), field("b"))),
        ("a != b", ne(field("a"), field("b"))),
        ("a < b", lt(field("a"), field("b"))),
        ("a <= b", le(field("a"), field("b"))),
        ("a > b", gt(field("a"), field("b"))),
        ("a >= b", ge(field("a"), field("b"))),
        (
            "if a then b else c",
            if_then_else(field("a"), field("b"), field("c")),
        ),
        ("field(\"user-rating\")", field("user-rating")),
        ("field(\"in\")", field("in")),
        (
            "field(\"user-kind\") == \"doc\"",
            category_eq("user-kind", "doc"),
        ),
        (
            "field(\"user-kind\") in $kinds",
            category_match("user-kind", "kinds"),
        ),
        (
            "is_missing(field(\"user-rating\"))",
            is_missing("user-rating"),
        ),
        (
            "recency(field(\"modified-at\"), $now, 720)",
            recency("modified-at", "now", 720.0),
        ),
    ];
    for (text, want) in cases {
        assert_eq!(parse_expr(text), want, "DSL: {text}");
    }
}

// ----------------------------------------------------------- precedence ----

#[test]
fn precedence_and_associativity() {
    let a = || field("a");
    let b = || field("b");
    let c = || field("c");
    assert_eq!(parse_expr("a + b * c"), add(a(), mul(b(), c())));
    assert_eq!(parse_expr("a * b + c"), add(mul(a(), b()), c()));
    assert_eq!(parse_expr("a - b - c"), sub(sub(a(), b()), c()));
    assert_eq!(parse_expr("a * b * c"), mul(mul(a(), b()), c()));
    assert_eq!(parse_expr("-a * b"), mul(neg(a()), b()));
    assert_eq!(parse_expr("-(a * b)"), neg(mul(a(), b())));
    assert_eq!(parse_expr("--a"), neg(neg(a())));
    assert_eq!(parse_expr("not a == b"), not(eq(a(), b())));
    assert_eq!(parse_expr("not a and b"), and(not(a()), b()));
    assert_eq!(parse_expr("not not a"), not(not(a())));
    assert_eq!(parse_expr("a and b or c"), or(and(a(), b()), c()));
    assert_eq!(parse_expr("a or b and c"), or(a(), and(b(), c())));
    assert_eq!(parse_expr("a and b and c"), and(and(a(), b()), c()));
    assert_eq!(parse_expr("a or b or c"), or(or(a(), b()), c()));
    assert_eq!(parse_expr("a + b == c"), eq(add(a(), b()), c()));
    assert_eq!(
        parse_expr("not kind == \"x\""),
        not(category_eq("kind", "x"))
    );
    assert_eq!(
        parse_expr("if a then b else if c then a else b"),
        if_then_else(a(), b(), if_then_else(c(), a(), b()))
    );
    assert_eq!(
        parse_expr("(if a then 1 else 0) * b"),
        mul(if_then_else(a(), constant(1.0), constant(0.0)), b())
    );
    assert_eq!(parse_expr("min"), field("min"));
    assert_eq!(parse_expr("min (a, b)"), min(a(), b()));
}

// --------------------------------------------------------------- literals ----

#[test]
fn float_literals() {
    for (text, want) in [
        ("0.1", 0.1f64),
        ("1e-7", 1e-7),
        ("5e-324", 5e-324),
        ("1.7976931348623157e308", f64::MAX),
        (".5", 0.5),
        ("0e999", 0.0),
        ("1e-999", 0.0),
    ] {
        match parse_expr(text) {
            Expr::Const { value } => assert_eq!(value.to_bits(), want.to_bits(), "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
    // -0.5 in expression position is Neg(Const), per design.
    assert_eq!(parse_expr("-0.5"), neg(constant(0.5)));
    // Bare f64 positions keep -0 bitwise.
    let rules =
        RuleSet::from_dsl("ruleset \"t\" version \"1\" { term \"x\" weight -0: clamp(a, -0, 1); }")
            .unwrap();
    assert_eq!(rules.terms[0].weight.to_bits(), (-0.0f64).to_bits());
    match &rules.terms[0].expr {
        Expr::Clamp { lo, .. } => assert_eq!(lo.to_bits(), (-0.0f64).to_bits()),
        other => panic!("{other:?}"),
    }
    for bad in ["1e999", "0x10", "1_000", "1e", "inf", "nan"] {
        assert_eq!(expr_err(bad).code(), "invalid_dsl", "{bad}");
    }
    // Same value, different spelling -> byte-identical JSON.
    let one = RuleSet::from_dsl("ruleset \"t\" version \"1\" { term \"x\" weight 0.50: a; }")
        .unwrap()
        .to_json()
        .unwrap();
    let two = RuleSet::from_dsl("// c\nruleset \"t\" version \"1\"{term \"x\" weight 5e-1:a;}")
        .unwrap()
        .to_json()
        .unwrap();
    assert_eq!(one, two);
}

// ----------------------------------------------------------------- errors ----

#[test]
fn targeted_errors_with_positions() {
    let cases: Vec<(&str, usize, usize)> = vec![
        ("", 1, 1),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: a / b; }", 1, 48),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: true; }", 1, 46),
        ("ruleset \"t\" version \"1\" { filter \"f\": a < b < c; }", 1, 45),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: saturate(a, $s); }", 1, 58),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: is_missing($p); }", 1, 57),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: \"doc\" == kind; }", 1, 46),
        ("dsl_version 2; ruleset \"t\" version \"1\" {}", 1, 13),
        ("dsl_version 01; ruleset \"t\" version \"1\" {}", 1, 13),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: in; }", 1, 46),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: a }", 1, 48),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: 1 + if a then b else c; }", 1, 50),
        ("ruleset \"t\" version \"1\" { term \"x\" weight 1: if if a then b else c then b else c; }", 1, 49),
    ];
    for (text, line, column) in cases {
        match parse_err(text) {
            Error::InvalidDsl {
                line: l, column: c, ..
            } => assert_eq!((l, c), (line, column), "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
    // Unterminated string points at the opening quote; missing }
    // points at the opening brace.
    match parse_err("ruleset \"t") {
        Error::InvalidDsl { line, column, .. } => assert_eq!((line, column), (1, 9)),
        other => panic!("{other:?}"),
    }
    match parse_err("ruleset \"t\" version \"1\" {\n term \"x\" weight 1: a;\n") {
        Error::InvalidDsl { line, column, .. } => assert_eq!((line, column), (1, 25)),
        other => panic!("{other:?}"),
    }
    // Columns count scalars, not bytes (é in a comment).
    match parse_err("// café\nruleset \"t\" version \"1\" { term \"x\" weight 1: ; }") {
        Error::InvalidDsl { line, column, .. } => assert_eq!((line, column), (2, 46)),
        other => panic!("{other:?}"),
    }
    for bad in [
        "ruleset t version \"1\" {}",
        "ruleset \"t\" {}",
        "ruleset \"t\" version \"1\" {} garbage",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: $; }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: kind == \"x\" + 1; }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: kind == \"x\" == other; }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: a in $p == b; }",
        "dsl_version 1; dsl_version 1; ruleset \"t\" version \"1\" {}",
        "ruleset \"t\" version \"1\" { dsl_version 1; }",
        "ruleset \"t\" version \"1\" { param in: number; }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: unknown_fn(a); }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: recency(a, now, 5); }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: clamp(a, b, 1); }",
    ] {
        assert_eq!(parse_err(bad).code(), "invalid_dsl", "{bad}");
    }
}

#[test]
fn structural_errors_stay_invalid_rules() {
    for text in [
        // duplicate param / term
        "ruleset \"t\" version \"1\" { param p: number; param p: number; term \"x\" weight 1: a; }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: a; term \"x\" weight 1: b; }",
        // bad scale / half-life / clamp order
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: saturate(a, -5); }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: decay(a, 0); }",
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: clamp(a, 5, 1); }",
        // empty name
        "ruleset \"\" version \"1\" { term \"x\" weight 1: a; }",
    ] {
        assert_eq!(parse_err(text).code(), "invalid_rules", "{text}");
    }
    // 17-deep and-chain: parses, validation rejects (depth 16).
    let chain = format!(
        "ruleset \"t\" version \"1\" {{ filter \"f\": {}; term \"x\" weight 1: a; }}",
        vec!["a"; 18].join(" and ")
    );
    assert_eq!(parse_err(&chain).code(), "invalid_rules");
    // 65 terms.
    let mut doc = String::from("ruleset \"t\" version \"1\" {");
    for i in 0..65 {
        doc.push_str(&format!(" term \"t{i}\" weight 1: a;"));
    }
    doc.push('}');
    assert_eq!(parse_err(&doc).code(), "invalid_rules");
}

// ------------------------------------------------------- hostile inputs ----

#[test]
fn resource_limits() {
    let wrap = |body: String| format!("ruleset \"t\" version \"1\" {{ {body} }}");
    let cases: Vec<String> = vec![
        // input size
        format!(
            "//{}\nruleset \"t\" version \"1\" {{}}",
            "x".repeat(300_000)
        ),
        // members
        wrap((0..1025).map(|i| format!("param p{i}: number;")).collect()),
        // identifier length
        wrap(format!("term \"x\" weight 1: {};", "a".repeat(129))),
        // string length
        wrap(format!("term \"{}\" weight 1: a;", "x".repeat(1025))),
        // number literal length
        wrap(format!("term \"x\" weight 1: {};", "1".repeat(65))),
        // paren nesting
        wrap(format!(
            "term \"x\" weight 1: {}a{};",
            "(".repeat(10_000),
            ")".repeat(10_000)
        )),
        // not chain
        wrap(format!("filter \"f\": {}a;", "not ".repeat(10_000))),
        // minus chain
        wrap(format!("term \"x\" weight 1: {}a;", "-".repeat(10_000))),
        // and chain (built depth cap)
        wrap(format!(
            "filter \"f\": {};",
            vec!["a"; 100_000].join(" and ")
        )),
        // node cap: many terms each with nodes, within member cap
        wrap(
            (0..1024)
                .map(|i| format!("term \"t{i}\" weight 1: a + b + c + d;"))
                .collect(),
        ),
        // bidi / control / zero-width, raw and escaped
        "ruleset \"t\u{202e}x\" version \"1\" {}".into(),
        "ruleset \"t\" version \"1\" { term \"x\\u{0}\" weight 1: a; }".into(),
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: kind == \"a\u{200b}b\"; }".into(),
        "// \u{202e}\nruleset \"t\" version \"1\" {}".into(),
        "ruleset \"t\" version \"1\" { term \"x\" weight 1: a\u{0}; }".into(),
    ];
    for text in &cases {
        assert_eq!(parse_err(text).code(), "invalid_dsl", "len {}", text.len());
    }
    // Error messages never echo raw control/bidi bytes.
    let err = parse_err("ruleset \"t\" version \"1\" { term \"x\" weight 1: \u{202e}; }");
    assert!(!err.to_string().contains('\u{202e}'));
}

#[test]
fn hostile_inputs_on_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            for text in [
                format!(
                    "ruleset \"t\" version \"1\" {{ term \"x\" weight 1: {}a{}; }}",
                    "(".repeat(10_000),
                    ")".repeat(10_000)
                ),
                format!(
                    "ruleset \"t\" version \"1\" {{ filter \"f\": {}a; }}",
                    "not ".repeat(10_000)
                ),
                format!(
                    "ruleset \"t\" version \"1\" {{ filter \"f\": {}; }}",
                    vec!["a"; 100_000].join(" and ")
                ),
            ] {
                assert_eq!(RuleSet::from_dsl(&text).unwrap_err().code(), "invalid_dsl");
            }
        })
        .unwrap();
    handle.join().unwrap();
}

// ------------------------------------------------------------- property ----

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn gen_expr(rng: &mut Rng, depth: usize) -> Expr {
    let fields = ["a", "b", "kind", "price"];
    if depth == 0 || rng.below(4) == 0 {
        return match rng.below(6) {
            0 => field(fields[rng.below(fields.len())]),
            1 => param("p"),
            2 => constant([0.0, 0.25, 0.5, 1.0, 2.5][rng.below(5)]),
            3 => is_missing("a"),
            4 => category_match("kind", "kinds"),
            _ => category_eq("kind", "doc"),
        };
    }
    let sub = |rng: &mut Rng| gen_expr(rng, depth - 1);
    match rng.below(18) {
        0 => add(sub(rng), sub(rng)),
        1 => sub_expr(sub(rng), sub(rng)),
        2 => mul(sub(rng), sub(rng)),
        3 => neg(sub(rng)),
        4 => abs(sub(rng)),
        5 => min(sub(rng), sub(rng)),
        6 => max(sub(rng), sub(rng)),
        7 => clamp(sub(rng), -1.0, 2.0),
        8 => saturate(sub(rng), 5.0),
        9 => log1p(sub(rng)),
        10 => decay(sub(rng), 48.0),
        11 => and(sub(rng), sub(rng)),
        12 => or(sub(rng), sub(rng)),
        13 => not(sub(rng)),
        14 => eq(sub(rng), sub(rng)),
        15 => lt(sub(rng), sub(rng)),
        16 => ge(sub(rng), sub(rng)),
        _ => if_then_else(sub(rng), sub(rng), sub(rng)),
    }
}

fn sub_expr(l: Expr, r: Expr) -> Expr {
    sub(l, r)
}

/// Binding power per the precedence table (higher binds tighter).
fn bp(expr: &Expr) -> u8 {
    match expr {
        Expr::If { .. } => 1,
        Expr::Or { .. } => 2,
        Expr::And { .. } => 3,
        Expr::Not { .. } => 4,
        Expr::Eq { .. }
        | Expr::Ne { .. }
        | Expr::Lt { .. }
        | Expr::Le { .. }
        | Expr::Gt { .. }
        | Expr::Ge { .. }
        | Expr::CategoryMatch { .. }
        | Expr::CategoryEq { .. } => 5,
        Expr::Add { .. } | Expr::Sub { .. } => 6,
        Expr::Mul { .. } => 7,
        Expr::Neg { .. } => 8,
        _ => 9,
    }
}

fn render(expr: &Expr, min_bp: u8, full: bool) -> String {
    let body = match expr {
        Expr::Field { name } => name.clone(),
        Expr::Param { name } => format!("${name}"),
        Expr::Const { value } => format!("{value}"),
        Expr::IsMissing { field } => format!("is_missing({field})"),
        Expr::Add { left, right } => bin(left, "+", right, 6, full),
        Expr::Sub { left, right } => bin(left, "-", right, 6, full),
        Expr::Mul { left, right } => bin(left, "*", right, 7, full),
        Expr::Neg { expr } => format!("-{}", render(expr, 8, full)),
        Expr::Abs { expr } => format!("abs({})", render(expr, 0, full)),
        Expr::Min { left, right } => {
            format!("min({}, {})", render(left, 0, full), render(right, 0, full))
        }
        Expr::Max { left, right } => {
            format!("max({}, {})", render(left, 0, full), render(right, 0, full))
        }
        Expr::Clamp { expr, lo, hi } => {
            format!("clamp({}, {lo}, {hi})", render(expr, 0, full))
        }
        Expr::Saturate { expr, scale } => {
            format!("saturate({}, {scale})", render(expr, 0, full))
        }
        Expr::Log1p { expr } => format!("log1p({})", render(expr, 0, full)),
        Expr::Decay {
            expr,
            half_life_hours,
        } => format!("decay({}, {half_life_hours})", render(expr, 0, full)),
        Expr::Recency {
            field,
            now_param,
            half_life_hours,
        } => format!("recency({field}, ${now_param}, {half_life_hours})"),
        Expr::CategoryMatch { field, param } => format!("{field} in ${param}"),
        Expr::CategoryEq { field, label } => format!("{field} == \"{label}\""),
        Expr::And { left, right } => bin(left, "and", right, 3, full),
        Expr::Or { left, right } => bin(left, "or", right, 2, full),
        Expr::Not { expr } => format!("not {}", render(expr, 4, full)),
        Expr::Eq { left, right } => bin(left, "==", right, 5, full),
        Expr::Ne { left, right } => bin(left, "!=", right, 5, full),
        Expr::Lt { left, right } => bin(left, "<", right, 5, full),
        Expr::Le { left, right } => bin(left, "<=", right, 5, full),
        Expr::Gt { left, right } => bin(left, ">", right, 5, full),
        Expr::Ge { left, right } => bin(left, ">=", right, 5, full),
        Expr::If { cond, then, else_ } => format!(
            "if {} then {} else {}",
            render(cond, 2, full),
            render(then, 0, full),
            render(else_, 0, full)
        ),
    };
    if full && bp(expr) < 9 || bp(expr) < min_bp {
        format!("({body})")
    } else {
        body
    }
}

fn bin(left: &Expr, op: &str, right: &Expr, level: u8, full: bool) -> String {
    // Comparison operands are additive-level; arithmetic/logic are
    // left-associative.
    let (lmin, rmin) = if level == 5 {
        (6, 6)
    } else {
        (level, level + 1)
    };
    format!(
        "{} {op} {}",
        render(left, lmin, full),
        render(right, rmin, full)
    )
}

#[test]
fn property_dsl_equals_builder() {
    let mut rng = Rng(0x5eed);
    for case in 0..500 {
        let expr = gen_expr(&mut rng, 4);
        for full in [true, false] {
            let text = format!(
                "ruleset \"t\" version \"1\" {{ param p: number; param kinds: category_set; \
                 term \"x\" weight 1: {}; }}",
                render(&expr, 0, full)
            );
            let parsed = RuleSet::from_dsl(&text)
                .unwrap_or_else(|e| panic!("case {case} full={full}: {text}\n{e}"));
            assert_eq!(
                parsed.terms[0].expr, expr,
                "case {case} full={full}: {text}"
            );
        }
    }
}

// ------------------------------------------------------------------ fuzz ----

#[test]
fn fuzz_mutations_never_panic() {
    let seeds = [
        include_str!("fixtures/products.dsl"),
        include_str!("fixtures/illustration.dsl"),
    ];
    let mut rng = Rng(0xf022);
    for _ in 0..4000 {
        let seed = seeds[rng.below(seeds.len())];
        let mut bytes = seed.as_bytes().to_vec();
        for _ in 0..1 + rng.below(8) {
            if bytes.is_empty() {
                break;
            }
            let i = rng.below(bytes.len());
            match rng.below(3) {
                0 => bytes[i] = (rng.next() % 128) as u8,
                1 => {
                    bytes.remove(i);
                }
                _ => bytes.insert(i, b"(){};:$\"+-*/=<>!ab \n"[rng.below(19)]),
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        if let Ok(rules) = RuleSet::from_dsl(&text) {
            rules.validate_structure().unwrap();
        }
    }
    for _ in 0..1000 {
        let len = rng.below(200);
        let bytes: Vec<u8> = (0..len).map(|_| (rng.next() % 256) as u8).collect();
        let text = String::from_utf8_lossy(&bytes);
        let _ = RuleSet::from_dsl(&text);
    }
}

#[test]
fn bom_counts_toward_byte_offset() {
    // The leading BOM is ignored for line/column, but byte offset is
    // into the original input, BOM included.
    let text = "\u{feff}ruleset \"t\" version \"1\" { term \"x\" weight 1: ; }";
    match parse_err(text) {
        Error::InvalidDsl {
            line,
            column,
            offset,
            ..
        } => {
            assert_eq!((line, column), (1, 46));
            assert_eq!(offset, text.find(';').unwrap());
        }
        other => panic!("{other:?}"),
    }
}

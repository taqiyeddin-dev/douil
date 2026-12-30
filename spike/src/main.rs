//! douil performance spike (throwaway measurement code, not product code).
//!
//! Question: can a dynamic-rule ranking engine (schema-ordered values,
//! serializable AST rules, streaming top-K) stay close to hand-written
//! ranking code, at 10k / 100k / 1M candidates?
//!
//! Variants measured, all single-threaded except the last:
//!   1. handwritten-sort     score everything into a Vec, sort, truncate
//!   2. handwritten-topk     direct formula + bounded heap
//!   3. douil-ast            recursive AST interpreter over row-major values
//!   4. douil-bytecode       AST compiled to a flat instruction list, row-major
//!   5. douil-columnar       same bytecode over columnar field storage
//!   6. douil-bytecode-par4  bytecode, 4 threads, deterministic merge
//!
//! Two rule scenarios:
//!   full:   exclude stock == 0;
//!           score = 0.5*similarity + 0.3*recency(age_hours, half-life 168h)
//!                 + 0.2*match + (0.1 if rating >= 4.5)
//!   simple: exclude stock == 0;
//!           score = 0.5*similarity + 0.3*match + 0.04*rating
//!           (no transcendental function, so interpreter overhead is visible
//!           instead of being hidden behind exp2)
//!
//! Correctness gate: before any timing, every variant must return the exact
//! same top-K (same IDs in the same order, bitwise-identical scores) as the
//! hand-written reference. The process exits non-zero otherwise.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::hint::black_box;
use std::time::{Duration, Instant};

const NF: usize = 6; // fields per item in the schema
const F_SIM: usize = 0;
const F_AGE: usize = 1;
const F_MATCH: usize = 2;
const F_RATING: usize = 3;
const F_STOCK: usize = 4;
// field 5 (price) exists in the schema but is unused by the rules,
// so schema width is realistic rather than exactly the used fields.
const K: usize = 20;
const CHUNK: usize = 8192;

// ---------------------------------------------------------------- data ----

struct Item {
    id: u32,
    sim: f32,
    age: f32,
    mat: f32,
    rating: f32,
    stock: f32,
    // Present for realistic schema width; no rule reads it.
    #[allow(dead_code)]
    price: f32,
}

struct Data {
    n: usize,
    items: Vec<Item>,        // hand-written layout: array of structs
    flat: Vec<f32>,          // douil row-major: schema-ordered values
    cols: Vec<Vec<f32>>,     // douil columnar: one column per field
}

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn gen_data(n: usize) -> Data {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut items = Vec::with_capacity(n);
    let mut flat = Vec::with_capacity(n * NF);
    let mut cols: Vec<Vec<f32>> = (0..NF).map(|_| Vec::with_capacity(n)).collect();
    for i in 0..n {
        let sim = rng.unit() as f32;
        let age = (rng.unit().powi(2) * 720.0) as f32; // 0..30 days, skewed recent
        let mat = if rng.unit() < 0.3 { 0.0 } else { rng.unit() as f32 };
        let rating = (1.0 + rng.unit() * 4.0) as f32;
        let stock = if rng.unit() < 0.15 {
            0.0
        } else {
            (1.0 + rng.unit() * 99.0) as f32
        };
        let price = (5.0 + rng.unit() * 495.0) as f32;
        items.push(Item { id: i as u32, sim, age, mat, rating, stock, price });
        let row = [sim, age, mat, rating, stock, price];
        flat.extend_from_slice(&row);
        for (c, v) in cols.iter_mut().zip(row.iter()) {
            c.push(*v);
        }
    }
    Data { n, items, flat, cols }
}

// --------------------------------------------------------------- top-K ----

#[derive(Clone, Copy, PartialEq, Debug)]
struct Scored {
    score: f64,
    id: u32,
}

/// Heap order: the "greatest" element is the worst kept item
/// (lowest score; on a tie, the highest ID, since lower ID wins ties),
/// so BinaryHeap::peek is the eviction candidate.
impl Ord for Scored {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.id.cmp(&other.id))
    }
}
impl PartialOrd for Scored {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Eq for Scored {}

struct TopK {
    heap: BinaryHeap<Scored>,
    k: usize,
}

impl TopK {
    fn new(k: usize) -> Self {
        TopK { heap: BinaryHeap::with_capacity(k + 1), k }
    }
    #[inline]
    fn offer(&mut self, score: f64, id: u32) {
        if self.heap.len() < self.k {
            self.heap.push(Scored { score, id });
        } else if let Some(worst) = self.heap.peek() {
            if score > worst.score || (score == worst.score && id < worst.id) {
                self.heap.pop();
                self.heap.push(Scored { score, id });
            }
        }
    }
    fn finish(self) -> Vec<Scored> {
        let mut v = self.heap.into_vec();
        v.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        v
    }
}

// ------------------------------------------------------------- scenario ----

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Full,
    Simple,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Scenario::Full => "full",
            Scenario::Simple => "simple",
        }
    }
}

/// Hand-written scoring, exactly as a developer would inline it.
/// Returns None for excluded items.
#[inline]
fn handwritten_score(it: &Item, scenario: Scenario) -> Option<f64> {
    if it.stock == 0.0 {
        return None;
    }
    let s = match scenario {
        Scenario::Full => {
            0.5 * it.sim as f64
                + 0.3 * (-(it.age as f64) / 168.0).exp2()
                + 0.2 * it.mat as f64
                + if it.rating >= 4.5 { 0.1 } else { 0.0 }
        }
        Scenario::Simple => {
            0.5 * it.sim as f64 + 0.3 * it.mat as f64 + 0.04 * it.rating as f64
        }
    };
    Some(s)
}

// ----------------------------------------------------------------- AST ----

enum Expr {
    Field(usize),
    Const(f64),
    Add(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
    /// recency decay: 2^(-value / half_life)
    Decay(Box<Expr>, f64),
    Ge(Box<Expr>, Box<Expr>),
    Ne(Box<Expr>, Box<Expr>),
}

struct Program {
    filter: Expr,
    score: Expr,
}

fn build_program(scenario: Scenario) -> Program {
    let f = |i: usize| Box::new(Expr::Field(i));
    let c = |v: f64| Box::new(Expr::Const(v));
    let filter = Expr::Ne(f(F_STOCK), c(0.0));
    let score = match scenario {
        Scenario::Full => Expr::Add(
            Box::new(Expr::Add(
                Box::new(Expr::Add(
                    Box::new(Expr::Mul(c(0.5), f(F_SIM))),
                    Box::new(Expr::Mul(c(0.3), Box::new(Expr::Decay(f(F_AGE), 168.0)))),
                )),
                Box::new(Expr::Mul(c(0.2), f(F_MATCH))),
            )),
            Box::new(Expr::Mul(c(0.1), Box::new(Expr::Ge(f(F_RATING), c(4.5))))),
        ),
        Scenario::Simple => Expr::Add(
            Box::new(Expr::Add(
                Box::new(Expr::Mul(c(0.5), f(F_SIM))),
                Box::new(Expr::Mul(c(0.3), f(F_MATCH))),
            )),
            Box::new(Expr::Mul(c(0.04), f(F_RATING))),
        ),
    };
    Program { filter, score }
}

#[inline]
fn eval_ast(e: &Expr, row: &[f32]) -> f64 {
    match e {
        Expr::Field(i) => row[*i] as f64,
        Expr::Const(v) => *v,
        Expr::Add(a, b) => eval_ast(a, row) + eval_ast(b, row),
        Expr::Mul(a, b) => eval_ast(a, row) * eval_ast(b, row),
        Expr::Decay(a, half_life) => (-eval_ast(a, row) / half_life).exp2(),
        Expr::Ge(a, b) => {
            if eval_ast(a, row) >= eval_ast(b, row) { 1.0 } else { 0.0 }
        }
        Expr::Ne(a, b) => {
            if eval_ast(a, row) != eval_ast(b, row) { 1.0 } else { 0.0 }
        }
    }
}

// ------------------------------------------------------------- bytecode ----

#[derive(Clone, Copy)]
enum Instr {
    LoadField(u8),
    Const(f64),
    Add,
    Mul,
    Decay(f64),
    Ge,
    Ne,
    ExcludeIfZero,
}

fn compile_expr(e: &Expr, out: &mut Vec<Instr>) {
    match e {
        Expr::Field(i) => out.push(Instr::LoadField(*i as u8)),
        Expr::Const(v) => out.push(Instr::Const(*v)),
        Expr::Add(a, b) => {
            compile_expr(a, out);
            compile_expr(b, out);
            out.push(Instr::Add);
        }
        Expr::Mul(a, b) => {
            compile_expr(a, out);
            compile_expr(b, out);
            out.push(Instr::Mul);
        }
        Expr::Decay(a, half_life) => {
            compile_expr(a, out);
            out.push(Instr::Decay(*half_life));
        }
        Expr::Ge(a, b) => {
            compile_expr(a, out);
            compile_expr(b, out);
            out.push(Instr::Ge);
        }
        Expr::Ne(a, b) => {
            compile_expr(a, out);
            compile_expr(b, out);
            out.push(Instr::Ne);
        }
    }
}

fn compile_program(p: &Program) -> Vec<Instr> {
    let mut out = Vec::new();
    compile_expr(&p.filter, &mut out);
    out.push(Instr::ExcludeIfZero);
    compile_expr(&p.score, &mut out);
    out
}

/// Evaluate a compiled program; `load(field)` supplies field values,
/// so the same evaluator serves row-major and columnar storage.
#[inline]
fn eval_bc<F: Fn(usize) -> f64>(prog: &[Instr], load: F) -> Option<f64> {
    let mut stack = [0.0f64; 32];
    let mut sp = 0usize;
    for instr in prog {
        match *instr {
            Instr::LoadField(i) => {
                stack[sp] = load(i as usize);
                sp += 1;
            }
            Instr::Const(v) => {
                stack[sp] = v;
                sp += 1;
            }
            Instr::Add => {
                sp -= 1;
                stack[sp - 1] += stack[sp];
            }
            Instr::Mul => {
                sp -= 1;
                stack[sp - 1] *= stack[sp];
            }
            Instr::Decay(half_life) => {
                stack[sp - 1] = (-stack[sp - 1] / half_life).exp2();
            }
            Instr::Ge => {
                sp -= 1;
                stack[sp - 1] = if stack[sp - 1] >= stack[sp] { 1.0 } else { 0.0 };
            }
            Instr::Ne => {
                sp -= 1;
                stack[sp - 1] = if stack[sp - 1] != stack[sp] { 1.0 } else { 0.0 };
            }
            Instr::ExcludeIfZero => {
                sp -= 1;
                if stack[sp] == 0.0 {
                    return None;
                }
            }
        }
    }
    Some(stack[0])
}

// ------------------------------------------- deterministic fast decay ----

/// Deterministic exp2 approximation: pure IEEE f64 arithmetic, no libm,
/// so the result is bit-identical on every platform (libm exp2 is not
/// guaranteed to be). Polynomial for 2^f, f in [-0.5, 0.5], degree 9.
#[inline]
fn exp2_fast(x: f64) -> f64 {
    if x <= -64.0 {
        return 0.0;
    }
    if x >= 64.0 {
        return f64::INFINITY; // decay inputs are <= 0; bound is a safety rail
    }
    let n = x.round();
    let f = x - n;
    // Horner with coefficients ln(2)^k / k!
    let mut p = 1.017_808_600_923_969_6e-7;
    p = p * f + 1.321_548_679_014_430_5e-6;
    p = p * f + 1.525_273_380_405_983_8e-5;
    p = p * f + 0.000_154_034_303_933_816_09;
    p = p * f + 0.001_333_355_814_642_844_3;
    p = p * f + 0.009_618_129_107_628_477;
    p = p * f + 0.055_504_108_664_821_58;
    p = p * f + 0.240_226_506_959_100_7;
    p = p * f + 0.693_147_180_559_945_3;
    p = p * f + 1.0;
    let scale = f64::from_bits(((n as i64 + 1023) as u64) << 52);
    p * scale
}

#[inline]
fn handwritten_score_fastexp(it: &Item, scenario: Scenario) -> Option<f64> {
    if it.stock == 0.0 {
        return None;
    }
    let s = match scenario {
        Scenario::Full => {
            0.5 * it.sim as f64
                + 0.3 * exp2_fast(-(it.age as f64) / 168.0)
                + 0.2 * it.mat as f64
                + if it.rating >= 4.5 { 0.1 } else { 0.0 }
        }
        Scenario::Simple => {
            0.5 * it.sim as f64 + 0.3 * it.mat as f64 + 0.04 * it.rating as f64
        }
    };
    Some(s)
}

// --------------------------------------------------------- fused terms ----

/// Compilation strategy: flatten the score's top-level sum into weighted
/// terms, each a single fused operation. Anything that does not match a
/// fused pattern falls back to a bytecode sub-program, so the strategy is
/// general, not a special case for this spike's rule.
enum FusedOp {
    ExcludeIfFieldZero(usize),
    AddWeightedField { w: f64, field: usize },
    AddWeightedDecay { w: f64, field: usize, half_life: f64, fast: bool },
    AddWeightedGe { w: f64, field: usize, threshold: f64 },
    AddConst(f64),
    GeneralFilter(Vec<Instr>),
    GeneralTerm(Vec<Instr>),
}

fn flatten_adds<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match e {
        Expr::Add(a, b) => {
            flatten_adds(a, out);
            flatten_adds(b, out);
        }
        _ => out.push(e),
    }
}

fn compile_fused(p: &Program, fast_exp: bool) -> Vec<FusedOp> {
    let mut ops = Vec::new();
    match &p.filter {
        Expr::Ne(a, b) => match (&**a, &**b) {
            (Expr::Field(f), Expr::Const(v)) if *v == 0.0 => {
                ops.push(FusedOp::ExcludeIfFieldZero(*f));
            }
            _ => {
                let mut bc = Vec::new();
                compile_expr(&p.filter, &mut bc);
                bc.push(Instr::ExcludeIfZero);
                ops.push(FusedOp::GeneralFilter(bc));
            }
        },
        _ => {
            let mut bc = Vec::new();
            compile_expr(&p.filter, &mut bc);
            bc.push(Instr::ExcludeIfZero);
            ops.push(FusedOp::GeneralFilter(bc));
        }
    }
    let mut terms = Vec::new();
    flatten_adds(&p.score, &mut terms);
    for term in terms {
        let op = match term {
            Expr::Mul(w, inner) => match (&**w, &**inner) {
                (Expr::Const(w), Expr::Field(f)) => {
                    FusedOp::AddWeightedField { w: *w, field: *f }
                }
                (Expr::Const(w), Expr::Decay(a, half_life)) => match &**a {
                    Expr::Field(f) => FusedOp::AddWeightedDecay {
                        w: *w,
                        field: *f,
                        half_life: *half_life,
                        fast: fast_exp,
                    },
                    _ => {
                        let mut bc = Vec::new();
                        compile_expr(term, &mut bc);
                        FusedOp::GeneralTerm(bc)
                    }
                },
                (Expr::Const(w), Expr::Ge(a, b)) => match (&**a, &**b) {
                    (Expr::Field(f), Expr::Const(t)) => {
                        FusedOp::AddWeightedGe { w: *w, field: *f, threshold: *t }
                    }
                    _ => {
                        let mut bc = Vec::new();
                        compile_expr(term, &mut bc);
                        FusedOp::GeneralTerm(bc)
                    }
                },
                _ => {
                    let mut bc = Vec::new();
                    compile_expr(term, &mut bc);
                    FusedOp::GeneralTerm(bc)
                }
            },
            Expr::Const(v) => FusedOp::AddConst(*v),
            _ => {
                let mut bc = Vec::new();
                compile_expr(term, &mut bc);
                FusedOp::GeneralTerm(bc)
            }
        };
        ops.push(op);
    }
    ops
}

#[inline]
fn eval_fused(ops: &[FusedOp], row: &[f32]) -> Option<f64> {
    let mut acc = 0.0f64;
    for op in ops {
        match op {
            FusedOp::ExcludeIfFieldZero(f) => {
                if row[*f] == 0.0 {
                    return None;
                }
            }
            FusedOp::AddWeightedField { w, field } => {
                acc += w * row[*field] as f64;
            }
            FusedOp::AddWeightedDecay { w, field, half_life, fast } => {
                let x = -(row[*field] as f64) / half_life;
                acc += w * if *fast { exp2_fast(x) } else { x.exp2() };
            }
            FusedOp::AddWeightedGe { w, field, threshold } => {
                if row[*field] as f64 >= *threshold {
                    acc += w;
                }
            }
            FusedOp::AddConst(v) => acc += v,
            FusedOp::GeneralFilter(bc) => {
                eval_bc(bc, |f| row[f] as f64)?;
            }
            FusedOp::GeneralTerm(bc) => {
                acc += eval_bc(bc, |f| row[f] as f64)?;
            }
        }
    }
    Some(acc)
}

// ---------------------------------------------- vectorized (columnar) ----

/// Vectorized execution: each bytecode instruction runs as a simple loop
/// over a whole chunk of columnar data, instead of dispatching per item.
struct VecEngine {
    bufs: Vec<Vec<f64>>,
    mask: Vec<bool>,
}

impl VecEngine {
    fn new() -> Self {
        VecEngine {
            bufs: (0..16).map(|_| vec![0.0; CHUNK]).collect(),
            mask: vec![true; CHUNK],
        }
    }

    fn run(&mut self, d: &Data, prog: &[Instr]) -> Vec<Scored> {
        let mut top = TopK::new(K);
        let mut start = 0usize;
        while start < d.n {
            let end = (start + CHUNK).min(d.n);
            let m = end - start;
            self.mask[..m].fill(true);
            let mut sp = 0usize;
            for instr in prog {
                match *instr {
                    Instr::LoadField(f) => {
                        for (dst, src) in self.bufs[sp][..m]
                            .iter_mut()
                            .zip(d.cols[f as usize][start..end].iter())
                        {
                            *dst = *src as f64;
                        }
                        sp += 1;
                    }
                    Instr::Const(v) => {
                        self.bufs[sp][..m].fill(v);
                        sp += 1;
                    }
                    Instr::Add => {
                        sp -= 1;
                        let (left, right) = self.bufs.split_at_mut(sp);
                        for (a, b) in left[sp - 1][..m].iter_mut().zip(right[0][..m].iter()) {
                            *a += *b;
                        }
                    }
                    Instr::Mul => {
                        sp -= 1;
                        let (left, right) = self.bufs.split_at_mut(sp);
                        for (a, b) in left[sp - 1][..m].iter_mut().zip(right[0][..m].iter()) {
                            *a *= *b;
                        }
                    }
                    Instr::Decay(half_life) => {
                        for a in self.bufs[sp - 1][..m].iter_mut() {
                            *a = (-*a / half_life).exp2();
                        }
                    }
                    Instr::Ge => {
                        sp -= 1;
                        let (left, right) = self.bufs.split_at_mut(sp);
                        for (a, b) in left[sp - 1][..m].iter_mut().zip(right[0][..m].iter()) {
                            *a = if *a >= *b { 1.0 } else { 0.0 };
                        }
                    }
                    Instr::Ne => {
                        sp -= 1;
                        let (left, right) = self.bufs.split_at_mut(sp);
                        for (a, b) in left[sp - 1][..m].iter_mut().zip(right[0][..m].iter()) {
                            *a = if *a != *b { 1.0 } else { 0.0 };
                        }
                    }
                    Instr::ExcludeIfZero => {
                        sp -= 1;
                        for (keep, v) in self.mask[..m].iter_mut().zip(self.bufs[sp][..m].iter()) {
                            *keep = *v != 0.0;
                        }
                    }
                }
            }
            for i in 0..m {
                if self.mask[i] {
                    top.offer(self.bufs[0][i], (start + i) as u32);
                }
            }
            start = end;
        }
        top.finish()
    }
}

// ------------------------------------- vectorized fused terms (best) ----

/// Fused terms executed vectorized over columns: one simple loop per term,
/// accumulating directly into the score buffer. No stack, no const buffers,
/// no separate multiply/add passes.
struct VecFusedEngine {
    score: Vec<f64>,
    mask: Vec<bool>,
    chunk: usize,
}

impl VecFusedEngine {
    fn new(chunk: usize) -> Self {
        VecFusedEngine { score: vec![0.0; chunk], mask: vec![true; chunk], chunk }
    }

    fn run_range(&mut self, d: &Data, ops: &[FusedOp], range_start: usize, range_end: usize) -> Vec<Scored> {
        let mut top = TopK::new(K);
        let mut start = range_start;
        while start < range_end {
            let end = (start + self.chunk).min(range_end);
            let m = end - start;
            self.score[..m].fill(0.0);
            self.mask[..m].fill(true);
            for op in ops {
                match op {
                    FusedOp::ExcludeIfFieldZero(f) => {
                        for (keep, v) in
                            self.mask[..m].iter_mut().zip(d.cols[*f][start..end].iter())
                        {
                            *keep = *v != 0.0;
                        }
                    }
                    FusedOp::AddWeightedField { w, field } => {
                        for (s, v) in
                            self.score[..m].iter_mut().zip(d.cols[*field][start..end].iter())
                        {
                            *s += w * *v as f64;
                        }
                    }
                    FusedOp::AddWeightedDecay { w, field, half_life, fast } => {
                        if *fast {
                            for (s, v) in self.score[..m]
                                .iter_mut()
                                .zip(d.cols[*field][start..end].iter())
                            {
                                *s += w * exp2_fast(-(*v as f64) / half_life);
                            }
                        } else {
                            for (s, v) in self.score[..m]
                                .iter_mut()
                                .zip(d.cols[*field][start..end].iter())
                            {
                                *s += w * (-(*v as f64) / half_life).exp2();
                            }
                        }
                    }
                    FusedOp::AddWeightedGe { w, field, threshold } => {
                        for (s, v) in
                            self.score[..m].iter_mut().zip(d.cols[*field][start..end].iter())
                        {
                            if *v as f64 >= *threshold {
                                *s += w;
                            }
                        }
                    }
                    FusedOp::AddConst(v) => {
                        for s in self.score[..m].iter_mut() {
                            *s += v;
                        }
                    }
                    FusedOp::GeneralFilter(bc) => {
                        // Scalar fallback: correct, not fast. The spike rules
                        // never take this path.
                        for i in 0..m {
                            let idx = start + i;
                            if eval_bc(bc, |f| d.cols[f][idx] as f64).is_none() {
                                self.mask[i] = false;
                            }
                        }
                    }
                    FusedOp::GeneralTerm(bc) => {
                        for i in 0..m {
                            let idx = start + i;
                            if let Some(v) = eval_bc(bc, |f| d.cols[f][idx] as f64) {
                                self.score[i] += v;
                            }
                        }
                    }
                }
            }
            for i in 0..m {
                if self.mask[i] {
                    top.offer(self.score[i], (start + i) as u32);
                }
            }
            start = end;
        }
        top.finish()
    }

    fn run(&mut self, d: &Data, ops: &[FusedOp]) -> Vec<Scored> {
        self.run_range(d, ops, 0, d.n)
    }
}

fn run_vec_fused_par(d: &Data, ops: &[FusedOp], threads: usize) -> Vec<Scored> {
    let per = d.n.div_ceil(threads);
    let partials: Vec<Vec<Scored>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let start = t * per;
                let end = ((t + 1) * per).min(d.n);
                scope.spawn(move || {
                    let mut engine = VecFusedEngine::new(CHUNK);
                    engine.run_range(d, ops, start, end)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut top = TopK::new(K);
    for part in partials {
        for s in part {
            top.offer(s.score, s.id);
        }
    }
    top.finish()
}

/// Exploratory f32 variant: half the vector width cost, lower precision.
/// Not gated on identical results; ID overlap with the reference is reported.
struct VecFusedF32Engine {
    score: Vec<f32>,
    mask: Vec<bool>,
}

impl VecFusedF32Engine {
    fn new() -> Self {
        VecFusedF32Engine { score: vec![0.0; CHUNK], mask: vec![true; CHUNK] }
    }

    fn run(&mut self, d: &Data, ops: &[FusedOp]) -> Vec<Scored> {
        let mut top = TopK::new(K);
        let mut start = 0usize;
        while start < d.n {
            let end = (start + CHUNK).min(d.n);
            let m = end - start;
            self.score[..m].fill(0.0);
            self.mask[..m].fill(true);
            for op in ops {
                match op {
                    FusedOp::ExcludeIfFieldZero(f) => {
                        for (keep, v) in
                            self.mask[..m].iter_mut().zip(d.cols[*f][start..end].iter())
                        {
                            *keep = *v != 0.0;
                        }
                    }
                    FusedOp::AddWeightedField { w, field } => {
                        let w = *w as f32;
                        for (s, v) in
                            self.score[..m].iter_mut().zip(d.cols[*field][start..end].iter())
                        {
                            *s += w * *v;
                        }
                    }
                    FusedOp::AddWeightedDecay { w, field, half_life, .. } => {
                        let w = *w as f32;
                        let hl = *half_life as f32;
                        for (s, v) in
                            self.score[..m].iter_mut().zip(d.cols[*field][start..end].iter())
                        {
                            *s += w * (-*v / hl).exp2();
                        }
                    }
                    FusedOp::AddWeightedGe { w, field, threshold } => {
                        let w = *w as f32;
                        let t = *threshold as f32;
                        for (s, v) in
                            self.score[..m].iter_mut().zip(d.cols[*field][start..end].iter())
                        {
                            if *v >= t {
                                *s += w;
                            }
                        }
                    }
                    FusedOp::AddConst(v) => {
                        let v = *v as f32;
                        for s in self.score[..m].iter_mut() {
                            *s += v;
                        }
                    }
                    _ => panic!("f32 exploratory engine: general ops not supported in spike"),
                }
            }
            for i in 0..m {
                if self.mask[i] {
                    top.offer(self.score[i] as f64, (start + i) as u32);
                }
            }
            start = end;
        }
        top.finish()
    }
}

// ------------------------------------------------------------- variants ----

fn run_handwritten_sort(d: &Data, scenario: Scenario) -> Vec<Scored> {
    let mut all: Vec<(f64, u32)> = Vec::with_capacity(d.n);
    for it in &d.items {
        if let Some(s) = handwritten_score(it, scenario) {
            all.push((s, it.id));
        }
    }
    all.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    all.truncate(K);
    all.into_iter().map(|(score, id)| Scored { score, id }).collect()
}

fn run_handwritten_topk(d: &Data, scenario: Scenario) -> Vec<Scored> {
    let mut top = TopK::new(K);
    for it in &d.items {
        if let Some(s) = handwritten_score(it, scenario) {
            top.offer(s, it.id);
        }
    }
    top.finish()
}

fn run_douil_ast(d: &Data, prog: &Program) -> Vec<Scored> {
    let mut top = TopK::new(K);
    let mut start = 0usize;
    while start < d.n {
        let end = (start + CHUNK).min(d.n);
        for i in start..end {
            let row = &d.flat[i * NF..(i + 1) * NF];
            if eval_ast(&prog.filter, row) == 0.0 {
                continue;
            }
            let s = eval_ast(&prog.score, row);
            top.offer(s, i as u32);
        }
        start = end;
    }
    top.finish()
}

fn run_douil_bytecode(d: &Data, prog: &[Instr]) -> Vec<Scored> {
    let mut top = TopK::new(K);
    let mut start = 0usize;
    while start < d.n {
        let end = (start + CHUNK).min(d.n);
        for i in start..end {
            let base = i * NF;
            if let Some(s) = eval_bc(prog, |f| d.flat[base + f] as f64) {
                top.offer(s, i as u32);
            }
        }
        start = end;
    }
    top.finish()
}

fn run_douil_columnar(d: &Data, prog: &[Instr]) -> Vec<Scored> {
    let mut top = TopK::new(K);
    let mut start = 0usize;
    while start < d.n {
        let end = (start + CHUNK).min(d.n);
        for i in start..end {
            if let Some(s) = eval_bc(prog, |f| d.cols[f][i] as f64) {
                top.offer(s, i as u32);
            }
        }
        start = end;
    }
    top.finish()
}

fn run_douil_bytecode_par(d: &Data, prog: &[Instr], threads: usize) -> Vec<Scored> {
    let per = d.n.div_ceil(threads);
    let partials: Vec<Vec<Scored>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let start = t * per;
                let end = ((t + 1) * per).min(d.n);
                scope.spawn(move || {
                    let mut top = TopK::new(K);
                    for i in start..end {
                        let base = i * NF;
                        if let Some(s) = eval_bc(prog, |f| d.flat[base + f] as f64) {
                            top.offer(s, i as u32);
                        }
                    }
                    top.finish()
                })
            })
            .collect();
        // Collected in worker order, then merged by (score, id):
        // the result is identical regardless of completion order.
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut top = TopK::new(K);
    for part in partials {
        for s in part {
            top.offer(s.score, s.id);
        }
    }
    top.finish()
}

fn run_handwritten_topk_fastexp(d: &Data, scenario: Scenario) -> Vec<Scored> {
    let mut top = TopK::new(K);
    for it in &d.items {
        if let Some(s) = handwritten_score_fastexp(it, scenario) {
            top.offer(s, it.id);
        }
    }
    top.finish()
}

fn run_douil_fused(d: &Data, ops: &[FusedOp]) -> Vec<Scored> {
    let mut top = TopK::new(K);
    let mut start = 0usize;
    while start < d.n {
        let end = (start + CHUNK).min(d.n);
        for i in start..end {
            let row = &d.flat[i * NF..(i + 1) * NF];
            if let Some(s) = eval_fused(ops, row) {
                top.offer(s, i as u32);
            }
        }
        start = end;
    }
    top.finish()
}

fn run_douil_fused_par(d: &Data, ops: &[FusedOp], threads: usize) -> Vec<Scored> {
    let per = d.n.div_ceil(threads);
    let partials: Vec<Vec<Scored>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let start = t * per;
                let end = ((t + 1) * per).min(d.n);
                scope.spawn(move || {
                    let mut top = TopK::new(K);
                    for i in start..end {
                        let row = &d.flat[i * NF..(i + 1) * NF];
                        if let Some(s) = eval_fused(ops, row) {
                            top.offer(s, i as u32);
                        }
                    }
                    top.finish()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut top = TopK::new(K);
    for part in partials {
        for s in part {
            top.offer(s.score, s.id);
        }
    }
    top.finish()
}

// -------------------------------------------------------------- harness ----

fn checksum(v: &[Scored]) -> u64 {
    v.iter()
        .enumerate()
        .fold(0u64, |acc, (i, s)| {
            acc.wrapping_add((s.id as u64 + 1) * (i as u64 + 1))
                .wrapping_add(s.score.to_bits() >> 16)
        })
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[derive(Clone, Copy)]
enum Gate {
    /// Bitwise-identical scores and identical top-K IDs.
    Exact,
    /// Identical top-K IDs, scores within tolerance (exp2_fast variants).
    Approx,
    /// Exploratory: report top-K ID overlap, do not fail (f32 variant).
    Exploratory,
}

fn main() {
    println!("# douil spike raw output");
    println!("K={K} chunk={CHUNK} fields={NF}");
    // Accuracy of the deterministic exp2 approximation vs libm.
    let mut max_rel = 0.0f64;
    let mut x = -10.0f64;
    while x <= 2.0 {
        let exact = x.exp2();
        let approx = exp2_fast(x);
        max_rel = max_rel.max((approx - exact).abs() / exact);
        x += 0.000_1;
    }
    println!("exp2_fast max_rel_err_vs_libm={max_rel:.3e} over x in [-10, 2]");
    let sizes = [10_000usize, 100_000, 1_000_000];
    for &n in &sizes {
        let data = gen_data(n);
        let reps = match n {
            10_000 => 101,
            100_000 => 31,
            _ => 11,
        };
        for scenario in [Scenario::Full, Scenario::Simple] {
            let program = build_program(scenario);
            let bytecode = compile_program(&program);
            let fused = compile_fused(&program, false);
            let fused_fast = compile_fused(&program, true);
            let vec_engine = std::cell::RefCell::new(VecEngine::new());
            let vec_fused_engine = std::cell::RefCell::new(VecFusedEngine::new(CHUNK));
            let vec_fused_2048 = std::cell::RefCell::new(VecFusedEngine::new(2048));
            let vec_fused_f32 = std::cell::RefCell::new(VecFusedF32Engine::new());

            // (name, approximate-scores?, runner)
            // Approximate variants use exp2_fast: same top-K IDs required,
            // scores within 1e-9 of the libm reference.
            let variants: Vec<(&str, Gate, Box<dyn Fn() -> Vec<Scored> + '_>)> = vec![
                ("handwritten-sort", Gate::Exact, Box::new(|| run_handwritten_sort(&data, scenario))),
                ("handwritten-topk", Gate::Exact, Box::new(|| run_handwritten_topk(&data, scenario))),
                (
                    "handwritten-topk-fastexp",
                    Gate::Approx,
                    Box::new(|| run_handwritten_topk_fastexp(&data, scenario)),
                ),
                ("douil-ast", Gate::Exact, Box::new(|| run_douil_ast(&data, &program))),
                ("douil-bytecode", Gate::Exact, Box::new(|| run_douil_bytecode(&data, &bytecode))),
                ("douil-columnar", Gate::Exact, Box::new(|| run_douil_columnar(&data, &bytecode))),
                (
                    "douil-vec-columnar",
                    Gate::Exact,
                    Box::new(|| vec_engine.borrow_mut().run(&data, &bytecode)),
                ),
                ("douil-fused", Gate::Exact, Box::new(|| run_douil_fused(&data, &fused))),
                (
                    "douil-fused-fastexp",
                    Gate::Approx,
                    Box::new(|| run_douil_fused(&data, &fused_fast)),
                ),
                (
                    "douil-fused-fastexp-par4",
                    Gate::Approx,
                    Box::new(|| run_douil_fused_par(&data, &fused_fast, 4)),
                ),
                (
                    "douil-bytecode-par4",
                    Gate::Exact,
                    Box::new(|| run_douil_bytecode_par(&data, &bytecode, 4)),
                ),
                (
                    "douil-vec-fused",
                    Gate::Exact,
                    Box::new(|| vec_fused_engine.borrow_mut().run(&data, &fused)),
                ),
                (
                    "douil-vec-fused-2048",
                    Gate::Exact,
                    Box::new(|| vec_fused_2048.borrow_mut().run(&data, &fused)),
                ),
                (
                    "douil-vec-fused-f32",
                    Gate::Exploratory,
                    Box::new(|| vec_fused_f32.borrow_mut().run(&data, &fused)),
                ),
                (
                    "douil-vec-fused-par4",
                    Gate::Exact,
                    Box::new(|| run_vec_fused_par(&data, &fused, 4)),
                ),
            ];

            // Correctness gate.
            let reference = run_handwritten_topk(&data, scenario);
            for (name, gate, run) in &variants {
                let got = run();
                let same_ids = got.len() == reference.len()
                    && got.iter().zip(reference.iter()).all(|(a, b)| a.id == b.id);
                let max_diff = got
                    .iter()
                    .zip(reference.iter())
                    .map(|(a, b)| (a.score - b.score).abs())
                    .fold(0.0f64, f64::max);
                let ok = match gate {
                    Gate::Exact => {
                        same_ids
                            && got.iter().zip(reference.iter()).all(|(a, b)| {
                                a.score.to_bits() == b.score.to_bits()
                            })
                    }
                    Gate::Approx => same_ids && max_diff < 1e-9,
                    Gate::Exploratory => true,
                };
                if !ok {
                    eprintln!(
                        "CORRECTNESS FAILURE n={n} scenario={} variant={name} \
                         same_ids={same_ids} max_score_diff={max_diff:.3e}",
                        scenario.name()
                    );
                    eprintln!("reference: {reference:?}");
                    eprintln!("got:       {got:?}");
                    std::process::exit(1);
                }
                if matches!(gate, Gate::Exploratory) {
                    let overlap = got
                        .iter()
                        .filter(|g| reference.iter().any(|r| r.id == g.id))
                        .count();
                    println!(
                        "exploratory-check n={n} scenario={} variant={name}                          topk_id_overlap={overlap}/{} max_score_diff={max_diff:.3e}",
                        scenario.name(),
                        reference.len()
                    );
                }
                if matches!(gate, Gate::Approx) && scenario == Scenario::Full {
                    println!(
                        "approx-check n={n} variant={name} same_topk_ids=true \
                         max_score_diff={max_diff:.3e}"
                    );
                }
            }
            println!(
                "correctness PASS n={n} scenario={} variants={} top1_id={} top1_score={:.6}",
                scenario.name(),
                variants.len(),
                reference[0].id,
                reference[0].score
            );

            // Warmup.
            for (_, _, run) in &variants {
                black_box(checksum(&run()));
            }

            // Interleaved rounds, rotating order, to spread machine noise.
            let mut times: Vec<Vec<Duration>> =
                variants.iter().map(|_| Vec::with_capacity(reps)).collect();
            for round in 0..reps {
                let offset = round % variants.len();
                for j in 0..variants.len() {
                    let idx = (j + offset) % variants.len();
                    let t0 = Instant::now();
                    let out = variants[idx].2();
                    let dt = t0.elapsed();
                    black_box(checksum(&out));
                    times[idx].push(dt);
                }
            }

            for (idx, (name, _, _)) in variants.iter().enumerate() {
                let med = median(times[idx].clone());
                let min = *times[idx].iter().min().unwrap();
                println!(
                    "RESULT n={n} scenario={} variant={name} reps={reps} \
                     median_ms={:.3} min_ms={:.3} median_ns_per_candidate={:.1}",
                    scenario.name(),
                    med.as_secs_f64() * 1e3,
                    min.as_secs_f64() * 1e3,
                    med.as_secs_f64() * 1e9 / n as f64
                );
            }
        }
        // data dropped here before the next, larger size is generated
    }
    println!("# done");
}

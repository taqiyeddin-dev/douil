use crate::data::{Chunk, ColumnData, ParamValues, Row, Value};
use crate::error::{Error, Result};
use crate::math;
use crate::plan::{
    bind_params, eval_scalar, oracle_score, value_is_missing, BoundParams, Instr, Plan,
};
use crate::schema::{FieldType, MissingPolicy};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

pub const MAX_K: usize = 10_000;
const BLOCK: usize = 8192;

#[derive(Debug, Clone, Copy)]
pub struct RankOptions {
    pub k: usize,
    pub explain: bool,
    /// Maximum documented rejections when `explain` is on.
    pub rejection_cap: usize,
}

impl Default for RankOptions {
    fn default() -> Self {
        RankOptions {
            k: 20,
            explain: false,
            rejection_cap: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TermContribution {
    pub term: String,
    pub weight: f64,
    pub raw_value: f64,
    pub contribution: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RankedItem {
    pub id: u64,
    pub score: f64,
    /// Present only when `explain` was requested. Contributions sum
    /// to `score` bitwise when added in order.
    pub explanation: Option<Vec<TermContribution>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RejectionReason {
    /// First failing filter, in declared order.
    Filter(String),
    /// A field with an Exclude missing policy was missing.
    MissingField(String),
    /// The computed score was not finite.
    NonFiniteScore,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rejection {
    pub id: u64,
    pub reason: RejectionReason,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RankStats {
    pub candidates: u64,
    pub eligible: u64,
    pub excluded: u64,
    /// Missing or non-finite values seen in referenced fields.
    pub missing_values: u64,
    pub nonfinite_scores: u64,
}

/// Ranked output. Always carries rule identity, schema fingerprint,
/// statistics, and the determinism mode actually used — an output
/// that cannot say which rules produced it fails the explanation
/// contract even with `explain` off.
#[derive(Debug, Clone, PartialEq)]
pub struct RankOutput {
    pub items: Vec<RankedItem>,
    pub rejections: Vec<Rejection>,
    pub stats: RankStats,
    pub rule_name: String,
    pub rule_version: String,
    pub schema_fingerprint: String,
    pub fast_math: bool,
}

struct HeapEntry {
    score: f64,
    id: u64,
    seq: u64,
    snapshot: Option<Vec<Option<Value>>>,
}

/// Heap order: greatest = worst kept item (lowest score, then
/// highest ID, then latest input position), so peek is the
/// eviction candidate.
impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.id.cmp(&other.id))
            .then_with(|| self.seq.cmp(&other.seq))
    }
}
impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Eq for HeapEntry {}
impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits()
            && self.id == other.id
            && self.seq == other.seq
    }
}

struct RejectionSnapshot {
    id: u64,
    row: Vec<Option<Value>>,
}

/// Execution context: owns reusable buffers so steady-state ranking
/// allocates nothing per chunk beyond the output.
pub struct Context<'p> {
    plan: &'p Plan,
    buffers: Vec<Vec<f64>>,
    score: Vec<f64>,
    mask: Vec<bool>,
}

impl<'p> Context<'p> {
    pub fn new(plan: &'p Plan) -> Self {
        Context {
            plan,
            buffers: (0..plan.max_stack_depth)
                .map(|_| vec![0.0; BLOCK])
                .collect(),
            score: vec![0.0; BLOCK],
            mask: vec![true; BLOCK],
        }
    }

    pub fn rank<'a>(
        &mut self,
        chunks: impl IntoIterator<Item = Chunk<'a>>,
        params: &ParamValues,
        options: RankOptions,
    ) -> Result<RankOutput> {
        if options.k == 0 || options.k > MAX_K {
            return Err(Error::InvalidOptions(format!(
                "k must be between 1 and {MAX_K}, got {}",
                options.k
            )));
        }
        if options.rejection_cap > MAX_K {
            return Err(Error::InvalidOptions(format!(
                "rejection_cap must be at most {MAX_K}, got {}",
                options.rejection_cap
            )));
        }
        let bound = bind_params(self.plan, params)?;
        // Category-match bitmaps per (field, parameter), built once
        // per request from the bound label sets.
        let mut cat_bitmaps: HashMap<(usize, usize), Vec<bool>> = HashMap::new();
        for term in &self.plan.terms {
            collect_category_matches(&term.prog, self.plan, &bound, &mut cat_bitmaps);
        }
        for filter in &self.plan.filters {
            collect_category_matches(&filter.prog, self.plan, &bound, &mut cat_bitmaps);
        }

        let mut heap: BinaryHeap<HeapEntry> = BinaryHeap::with_capacity(options.k + 1);
        // Cached eviction threshold, so the per-candidate scan does
        // not peek the heap for every eligible item.
        let mut worst: Option<(f64, u64, u64)> = None;
        let mut rejection_snapshots: Vec<RejectionSnapshot> = Vec::new();
        let mut stats = RankStats::default();
        let mut seq: u64 = 0;

        for chunk in chunks {
            self.validate_chunk(&chunk)?;
            let n = chunk.ids.len();
            stats.candidates += n as u64;
            let mut start = 0usize;
            while start < n {
                let end = (start + BLOCK).min(n);
                let m = end - start;
                self.process_block(&chunk, start, m, &bound, &cat_bitmaps, &mut stats);
                for i in 0..m {
                    let id = chunk.ids[start + i];
                    let score = self.score[i];
                    let eligible = self.mask[i] && score.is_finite();
                    if self.mask[i] && !score.is_finite() {
                        stats.nonfinite_scores += 1;
                    }
                    if eligible {
                        stats.eligible += 1;
                        let enters = match worst {
                            None => true,
                            Some((w_score, w_id, w_seq)) => {
                                score > w_score
                                    || (score == w_score
                                        && (id < w_id || (id == w_id && seq < w_seq)))
                            }
                        };
                        if enters {
                            if heap.len() >= options.k {
                                heap.pop();
                            }
                            let snapshot = if options.explain {
                                Some(snapshot_row(&chunk, start + i))
                            } else {
                                None
                            };
                            heap.push(HeapEntry {
                                score,
                                id,
                                seq,
                                snapshot,
                            });
                            if heap.len() >= options.k {
                                worst = heap.peek().map(|w| (w.score, w.id, w.seq));
                            }
                        }
                    } else if options.explain && rejection_snapshots.len() < options.rejection_cap {
                        rejection_snapshots.push(RejectionSnapshot {
                            id,
                            row: snapshot_row(&chunk, start + i),
                        });
                    }
                    seq += 1;
                }
                start = end;
            }
        }
        stats.excluded = stats.candidates - stats.eligible;

        let mut entries = heap.into_vec();
        entries.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.seq.cmp(&b.seq))
        });

        let mut items = Vec::with_capacity(entries.len());
        for entry in entries {
            let explanation = if options.explain {
                let row = entry.snapshot.as_deref().unwrap_or(&[]);
                let (_, raw_values) = oracle_score(self.plan, row, &bound);
                Some(
                    self.plan
                        .terms
                        .iter()
                        .zip(raw_values.iter())
                        .map(|(term, raw)| TermContribution {
                            term: term.name.clone(),
                            weight: term.weight,
                            raw_value: *raw,
                            contribution: term.weight * raw,
                        })
                        .collect(),
                )
            } else {
                None
            };
            items.push(RankedItem {
                id: entry.id,
                score: entry.score,
                explanation,
            });
        }

        let rejections = rejection_snapshots
            .iter()
            .map(|snap| Rejection {
                id: snap.id,
                reason: self.rejection_reason(&snap.row, &bound),
            })
            .collect();

        Ok(RankOutput {
            items,
            rejections,
            stats,
            rule_name: self.plan.rule_name.clone(),
            rule_version: self.plan.rule_version.clone(),
            schema_fingerprint: self.plan.fingerprint.clone(),
            fast_math: self.plan.fast_math,
        })
    }

    /// Convenience adapter: rank rows by converting to columnar
    /// chunks first. Conversion is part of the measured cost.
    pub fn rank_rows(
        &mut self,
        rows: &[Row],
        params: &ParamValues,
        options: RankOptions,
    ) -> Result<RankOutput> {
        let owned = crate::data::OwnedChunk::from_rows(&self.plan.schema, rows)?;
        self.rank([owned.as_chunk()], params, options)
    }

    fn rejection_reason(&self, row: &[Option<Value>], bound: &BoundParams) -> RejectionReason {
        for &field in &self.plan.exclude_fields {
            if value_is_missing(&row[field]) {
                return RejectionReason::MissingField(self.plan.schema.fields[field].name.clone());
            }
        }
        for filter in &self.plan.filters {
            if eval_scalar(self.plan, &filter.resolved, row, bound) == 0.0 {
                return RejectionReason::Filter(filter.name.clone());
            }
        }
        RejectionReason::NonFiniteScore
    }

    fn validate_chunk(&self, chunk: &Chunk<'_>) -> Result<()> {
        let schema = &self.plan.schema;
        if chunk.columns.len() != schema.fields.len() {
            return Err(Error::ChunkMismatch(format!(
                "chunk has {} columns, schema has {} fields",
                chunk.columns.len(),
                schema.fields.len()
            )));
        }
        for (field, column) in schema.fields.iter().zip(chunk.columns.iter()) {
            if column.data.len() != chunk.ids.len() {
                return Err(Error::ChunkMismatch(format!(
                    "column '{}' has length {}, chunk has {} ids",
                    field.name,
                    column.data.len(),
                    chunk.ids.len()
                )));
            }
            if let Some(valid) = column.valid {
                if valid.len() != chunk.ids.len() {
                    return Err(Error::ChunkMismatch(format!(
                        "validity bitmap for '{}' has length {}, chunk has {} ids",
                        field.name,
                        valid.len(),
                        chunk.ids.len()
                    )));
                }
            }
            if !column.data.matches(&field.field_type) {
                return Err(Error::ChunkMismatch(format!(
                    "column '{}' type does not match the schema",
                    field.name
                )));
            }
            if let (FieldType::Category { labels }, ColumnData::Category(codes)) =
                (&field.field_type, &column.data)
            {
                for (i, code) in codes.iter().enumerate() {
                    let present = column.valid.is_none_or(|v| v[i]);
                    if present && (*code as usize) >= labels.len() {
                        return Err(Error::ChunkMismatch(format!(
                            "category code {code} out of dictionary range for field '{}'",
                            field.name
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    // Index loops are intentional: they are the vectorized
    // execution form measured in the spike.
    #[allow(clippy::needless_range_loop)]
    fn process_block(
        &mut self,
        chunk: &Chunk<'_>,
        start: usize,
        m: usize,
        bound: &BoundParams,
        cat_bitmaps: &HashMap<(usize, usize), Vec<bool>>,
        stats: &mut RankStats,
    ) {
        // Count missing/non-finite values in referenced fields, and
        // build the initial mask from Exclude-policy fields.
        self.mask[..m].fill(true);
        for (field, referenced) in self.plan.referenced_fields.iter().enumerate() {
            if *referenced {
                stats.missing_values += count_missing(&chunk.columns[field], start, m);
            }
        }
        for &field in &self.plan.exclude_fields {
            apply_exclude_mask(&chunk.columns[field], start, &mut self.mask[..m]);
        }
        // Filters narrow the mask. The common field-vs-constant
        // shape runs fused; everything else uses bytecode.
        for filter in &self.plan.filters {
            let fused = match filter.prog.as_slice() {
                [Instr::LoadField(field), Instr::Const(threshold), cmp] => {
                    Cmp::from_instr(*cmp).map(|cmp| (*field, cmp, *threshold))
                }
                [Instr::Const(threshold), Instr::LoadField(field), cmp] => {
                    Cmp::from_instr(*cmp).map(|cmp| (*field, cmp.flipped(), *threshold))
                }
                _ => None,
            };
            match fused {
                Some((field, cmp, threshold)) => {
                    apply_field_filter(
                        &chunk.columns[field],
                        &self.plan.effective_policies[field],
                        cmp,
                        threshold,
                        start,
                        &mut self.mask[..m],
                    );
                }
                None => {
                    self.eval_block(&filter.prog, chunk, start, m, bound, cat_bitmaps);
                    for (mask, value) in self.mask[..m].iter_mut().zip(self.buffers[0][..m].iter())
                    {
                        if *value == 0.0 {
                            *mask = false;
                        }
                    }
                }
            }
        }
        // Score: sum of weighted term contributions in declared
        // order. Single-load terms and conditional boosts run fused
        // into the accumulation; general terms use bytecode.
        self.score[..m].fill(0.0);
        for term in &self.plan.terms {
            let weight = term.weight;
            match term.prog.as_slice() {
                [Instr::LoadField(field)] => {
                    accumulate_field(
                        &chunk.columns[*field],
                        &self.plan.effective_policies[*field],
                        weight,
                        start,
                        &mut self.score[..m],
                    );
                }
                [Instr::CategoryMatch { field, param }] => {
                    let column = &chunk.columns[*field];
                    if let (ColumnData::Category(codes), Some(bitmap)) =
                        (column.data, cat_bitmaps.get(&(*field, *param)))
                    {
                        match column.valid {
                            None => {
                                for (score, code) in self.score[..m]
                                    .iter_mut()
                                    .zip(codes[start..start + m].iter())
                                {
                                    // Always add, even on no-match:
                                    // skipping would change -0.0 bits
                                    // versus the oracle accumulation.
                                    let matched = matches!(bitmap.get(*code as usize), Some(true));
                                    *score += weight * (matched as u8 as f64);
                                }
                            }
                            Some(valid) => {
                                for ((score, code), present) in self.score[..m]
                                    .iter_mut()
                                    .zip(codes[start..start + m].iter())
                                    .zip(valid[start..start + m].iter())
                                {
                                    let matched = *present
                                        && matches!(bitmap.get(*code as usize), Some(true));
                                    *score += weight * (matched as u8 as f64);
                                }
                            }
                        }
                    }
                }
                [Instr::Recency {
                    field,
                    now_param,
                    half_life_hours,
                }] => {
                    let column = &chunk.columns[*field];
                    let now = bound.timestamps[*now_param];
                    let inv_half_life = 1.0 / half_life_hours;
                    let fast = self.plan.fast_math;
                    if let ColumnData::Timestamp(ts) = column.data {
                        match column.valid {
                            None => {
                                for (score, t) in
                                    self.score[..m].iter_mut().zip(ts[start..start + m].iter())
                                {
                                    let age_hours =
                                        now.saturating_sub(*t) as f64 * (1.0 / 3_600_000.0);
                                    *score += weight
                                        * math::exp2(-age_hours.max(0.0) * inv_half_life, fast);
                                }
                            }
                            Some(valid) => {
                                for ((score, t), present) in self.score[..m]
                                    .iter_mut()
                                    .zip(ts[start..start + m].iter())
                                    .zip(valid[start..start + m].iter())
                                {
                                    if *present {
                                        let age_hours =
                                            now.saturating_sub(*t) as f64 * (1.0 / 3_600_000.0);
                                        *score += weight
                                            * math::exp2(-age_hours.max(0.0) * inv_half_life, fast);
                                    }
                                }
                            }
                        }
                    }
                }
                [Instr::LoadField(field), Instr::Const(threshold), cmp, Instr::Const(then_v), Instr::Const(else_v), Instr::Select]
                    if Cmp::from_instr(*cmp).is_some() =>
                {
                    accumulate_conditional_field(
                        &chunk.columns[*field],
                        &self.plan.effective_policies[*field],
                        Cmp::from_instr(*cmp).unwrap(),
                        *threshold,
                        *then_v,
                        *else_v,
                        weight,
                        start,
                        &mut self.score[..m],
                    );
                }
                [Instr::Const(value)] => {
                    let add = weight * value;
                    for score in self.score[..m].iter_mut() {
                        *score += add;
                    }
                }
                _ => {
                    self.eval_block(&term.prog, chunk, start, m, bound, cat_bitmaps);
                    for (score, value) in
                        self.score[..m].iter_mut().zip(self.buffers[0][..m].iter())
                    {
                        *score += weight * value;
                    }
                }
            }
        }
    }

    /// Execute bytecode over one block; result lands in buffers[0].
    #[allow(clippy::needless_range_loop)]
    fn eval_block(
        &mut self,
        prog: &[Instr],
        chunk: &Chunk<'_>,
        start: usize,
        m: usize,
        bound: &BoundParams,
        cat_bitmaps: &HashMap<(usize, usize), Vec<bool>>,
    ) {
        let plan = self.plan;
        let mut sp = 0usize;
        for instr in prog {
            match *instr {
                Instr::LoadField(field) => {
                    load_column(
                        &chunk.columns[field],
                        &plan.effective_policies[field],
                        start,
                        &mut self.buffers[sp][..m],
                    );
                    sp += 1;
                }
                Instr::LoadParam(p) => {
                    self.buffers[sp][..m].fill(bound.numbers[p]);
                    sp += 1;
                }
                Instr::Const(v) => {
                    self.buffers[sp][..m].fill(v);
                    sp += 1;
                }
                Instr::IsMissing(field) => {
                    let column = &chunk.columns[field];
                    let dst = &mut self.buffers[sp][..m];
                    match (column.data, column.valid) {
                        (ColumnData::Float64(s), None) => {
                            for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                                *d = if v.is_finite() { 0.0 } else { 1.0 };
                            }
                        }
                        (ColumnData::Float32(s), None) => {
                            for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                                *d = if v.is_finite() { 0.0 } else { 1.0 };
                            }
                        }
                        (_, Some(valid)) => {
                            for (d, present) in dst.iter_mut().zip(valid[start..start + m].iter()) {
                                *d = if *present { 0.0 } else { 1.0 };
                            }
                            match column.data {
                                ColumnData::Float64(s) => {
                                    for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                                        if !v.is_finite() {
                                            *d = 1.0;
                                        }
                                    }
                                }
                                ColumnData::Float32(s) => {
                                    for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                                        if !v.is_finite() {
                                            *d = 1.0;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        (_, None) => dst.fill(0.0),
                    }
                    sp += 1;
                }
                Instr::Recency {
                    field,
                    now_param,
                    half_life_hours,
                } => {
                    let column = &chunk.columns[field];
                    let now = bound.timestamps[now_param];
                    let inv_half_life = 1.0 / half_life_hours;
                    let fast = plan.fast_math;
                    let dst = &mut self.buffers[sp][..m];
                    if let ColumnData::Timestamp(ts) = column.data {
                        match column.valid {
                            None => {
                                for (d, t) in dst.iter_mut().zip(ts[start..start + m].iter()) {
                                    let age_hours =
                                        now.saturating_sub(*t) as f64 * (1.0 / 3_600_000.0);
                                    *d = math::exp2(-age_hours.max(0.0) * inv_half_life, fast);
                                }
                            }
                            Some(valid) => {
                                for ((d, t), present) in dst
                                    .iter_mut()
                                    .zip(ts[start..start + m].iter())
                                    .zip(valid[start..start + m].iter())
                                {
                                    *d = if *present {
                                        let age_hours =
                                            now.saturating_sub(*t) as f64 * (1.0 / 3_600_000.0);
                                        math::exp2(-age_hours.max(0.0) * inv_half_life, fast)
                                    } else {
                                        0.0
                                    };
                                }
                            }
                        }
                    } else {
                        dst.fill(0.0);
                    }
                    sp += 1;
                }
                Instr::CategoryMatch { field, param } => {
                    let column = &chunk.columns[field];
                    let bitmap = cat_bitmaps.get(&(field, param));
                    let dst = &mut self.buffers[sp][..m];
                    if let (ColumnData::Category(codes), Some(bitmap)) = (column.data, bitmap) {
                        match column.valid {
                            None => {
                                for (d, code) in dst.iter_mut().zip(codes[start..start + m].iter())
                                {
                                    *d = match bitmap.get(*code as usize) {
                                        Some(true) => 1.0,
                                        _ => 0.0,
                                    };
                                }
                            }
                            Some(valid) => {
                                for ((d, code), present) in dst
                                    .iter_mut()
                                    .zip(codes[start..start + m].iter())
                                    .zip(valid[start..start + m].iter())
                                {
                                    *d = if *present {
                                        match bitmap.get(*code as usize) {
                                            Some(true) => 1.0,
                                            _ => 0.0,
                                        }
                                    } else {
                                        0.0
                                    };
                                }
                            }
                        }
                    } else {
                        dst.fill(0.0);
                    }
                    sp += 1;
                }
                Instr::CategoryEq { field, code } => {
                    let column = &chunk.columns[field];
                    let dst = &mut self.buffers[sp][..m];
                    if let ColumnData::Category(codes) = column.data {
                        match column.valid {
                            None => {
                                for (d, c) in dst.iter_mut().zip(codes[start..start + m].iter()) {
                                    *d = if *c == code { 1.0 } else { 0.0 };
                                }
                            }
                            Some(valid) => {
                                for ((d, c), present) in dst
                                    .iter_mut()
                                    .zip(codes[start..start + m].iter())
                                    .zip(valid[start..start + m].iter())
                                {
                                    *d = if *present && *c == code { 1.0 } else { 0.0 };
                                }
                            }
                        }
                    } else {
                        dst.fill(0.0);
                    }
                    sp += 1;
                }
                Instr::Neg => unary(&mut self.buffers, sp, m, |a| -a),
                Instr::Abs => unary(&mut self.buffers, sp, m, |a| a.abs()),
                Instr::Not => unary(
                    &mut self.buffers,
                    sp,
                    m,
                    |a| {
                        if a == 0.0 {
                            1.0
                        } else {
                            0.0
                        }
                    },
                ),
                Instr::Clamp { lo, hi } => unary(&mut self.buffers, sp, m, |a| a.clamp(lo, hi)),
                Instr::Saturate { scale } => unary(&mut self.buffers, sp, m, |a| {
                    let x = a.max(0.0);
                    if x.is_infinite() {
                        1.0
                    } else {
                        x / (x + scale)
                    }
                }),
                Instr::Log1p => {
                    let fast = plan.fast_math;
                    unary(&mut self.buffers, sp, m, |a| math::log1p(a.max(0.0), fast))
                }
                Instr::Decay { half_life_hours } => {
                    let fast = plan.fast_math;
                    unary(&mut self.buffers, sp, m, |a| {
                        math::exp2(-a.max(0.0) * (1.0 / half_life_hours), fast)
                    })
                }
                Instr::Add => sp = binary(&mut self.buffers, sp, m, |a, b| a + b),
                Instr::Sub => sp = binary(&mut self.buffers, sp, m, |a, b| a - b),
                Instr::Mul => sp = binary(&mut self.buffers, sp, m, |a, b| a * b),
                Instr::Min => sp = binary(&mut self.buffers, sp, m, |a, b| a.min(b)),
                Instr::Max => sp = binary(&mut self.buffers, sp, m, |a, b| a.max(b)),
                Instr::And => {
                    sp = binary(&mut self.buffers, sp, m, |a, b| {
                        if a != 0.0 && b != 0.0 {
                            1.0
                        } else {
                            0.0
                        }
                    })
                }
                Instr::Or => {
                    sp = binary(&mut self.buffers, sp, m, |a, b| {
                        if a != 0.0 || b != 0.0 {
                            1.0
                        } else {
                            0.0
                        }
                    })
                }
                Instr::Eq => {
                    sp = binary(
                        &mut self.buffers,
                        sp,
                        m,
                        |a, b| {
                            if a == b {
                                1.0
                            } else {
                                0.0
                            }
                        },
                    )
                }
                Instr::Ne => {
                    sp = binary(
                        &mut self.buffers,
                        sp,
                        m,
                        |a, b| {
                            if a != b {
                                1.0
                            } else {
                                0.0
                            }
                        },
                    )
                }
                Instr::Lt => {
                    sp = binary(
                        &mut self.buffers,
                        sp,
                        m,
                        |a, b| {
                            if a < b {
                                1.0
                            } else {
                                0.0
                            }
                        },
                    )
                }
                Instr::Le => {
                    sp = binary(
                        &mut self.buffers,
                        sp,
                        m,
                        |a, b| {
                            if a <= b {
                                1.0
                            } else {
                                0.0
                            }
                        },
                    )
                }
                Instr::Gt => {
                    sp = binary(
                        &mut self.buffers,
                        sp,
                        m,
                        |a, b| {
                            if a > b {
                                1.0
                            } else {
                                0.0
                            }
                        },
                    )
                }
                Instr::Ge => {
                    sp = binary(
                        &mut self.buffers,
                        sp,
                        m,
                        |a, b| {
                            if a >= b {
                                1.0
                            } else {
                                0.0
                            }
                        },
                    )
                }
                Instr::Select => {
                    // Stack: [cond, then, else] -> selected, in place
                    // into the cond buffer. No allocation.
                    sp -= 2;
                    let (left, right) = self.buffers.split_at_mut(sp);
                    let cond = &mut left[sp - 1][..m];
                    let then = &right[0][..m];
                    let else_ = &right[1][..m];
                    for i in 0..m {
                        cond[i] = if cond[i] != 0.0 { then[i] } else { else_[i] };
                    }
                }
            }
        }
        debug_assert_eq!(sp, 1);
    }
}

/// Count missing/non-finite values in one column block. Specialized
/// by column type so the common no-validity float case is a simple
/// vectorizable scan; non-float columns without validity cannot be
/// missing and cost nothing.
fn count_missing(column: &crate::data::Column<'_>, start: usize, m: usize) -> u64 {
    match (column.data, column.valid) {
        (ColumnData::Float64(s), None) => s[start..start + m]
            .iter()
            .filter(|v| !v.is_finite())
            .count() as u64,
        (ColumnData::Float32(s), None) => s[start..start + m]
            .iter()
            .filter(|v| !v.is_finite())
            .count() as u64,
        (ColumnData::Float64(s), Some(valid)) => s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .filter(|(v, present)| !**present || !v.is_finite())
            .count() as u64,
        (ColumnData::Float32(s), Some(valid)) => s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .filter(|(v, present)| !**present || !v.is_finite())
            .count() as u64,
        (_, Some(valid)) => valid[start..start + m].iter().filter(|p| !**p).count() as u64,
        (_, None) => 0,
    }
}

fn apply_exclude_mask(column: &crate::data::Column<'_>, start: usize, mask: &mut [bool]) {
    let m = mask.len();
    match (column.data, column.valid) {
        (ColumnData::Float64(s), None) => {
            for (mask, v) in mask.iter_mut().zip(s[start..start + m].iter()) {
                if !v.is_finite() {
                    *mask = false;
                }
            }
        }
        (ColumnData::Float32(s), None) => {
            for (mask, v) in mask.iter_mut().zip(s[start..start + m].iter()) {
                if !v.is_finite() {
                    *mask = false;
                }
            }
        }
        (_, Some(valid)) => {
            for (mask, present) in mask.iter_mut().zip(valid[start..start + m].iter()) {
                if !present {
                    *mask = false;
                }
            }
            // Float columns with validity also exclude non-finite.
            match column.data {
                ColumnData::Float64(s) => {
                    for (mask, v) in mask.iter_mut().zip(s[start..start + m].iter()) {
                        if !v.is_finite() {
                            *mask = false;
                        }
                    }
                }
                ColumnData::Float32(s) => {
                    for (mask, v) in mask.iter_mut().zip(s[start..start + m].iter()) {
                        if !v.is_finite() {
                            *mask = false;
                        }
                    }
                }
                _ => {}
            }
        }
        (_, None) => {}
    }
}

/// Load one column block into a numeric buffer, applying the field's
/// missing policy. Match is hoisted out of the loop so each column
/// type gets its own simple vectorizable loop.
fn load_column(
    column: &crate::data::Column<'_>,
    policy: &MissingPolicy,
    start: usize,
    dst: &mut [f64],
) {
    let missing_value = match policy {
        MissingPolicy::Zero | MissingPolicy::Exclude => 0.0,
        MissingPolicy::Default { value } => *value,
    };
    let m = dst.len();
    match (column.data, column.valid) {
        (ColumnData::Float64(s), None) => {
            for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                *d = if v.is_finite() { *v } else { missing_value };
            }
        }
        (ColumnData::Float64(s), Some(valid)) => {
            for ((d, v), present) in dst
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *d = if *present && v.is_finite() {
                    *v
                } else {
                    missing_value
                };
            }
        }
        (ColumnData::Float32(s), None) => {
            for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                *d = if v.is_finite() {
                    *v as f64
                } else {
                    missing_value
                };
            }
        }
        (ColumnData::Float32(s), Some(valid)) => {
            for ((d, v), present) in dst
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *d = if *present && v.is_finite() {
                    *v as f64
                } else {
                    missing_value
                };
            }
        }
        (ColumnData::Int(s), None) => {
            for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                *d = *v as f64;
            }
        }
        (ColumnData::Int(s), Some(valid)) => {
            for ((d, v), present) in dst
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *d = if *present { *v as f64 } else { missing_value };
            }
        }
        (ColumnData::Bool(s), None) => {
            for (d, v) in dst.iter_mut().zip(s[start..start + m].iter()) {
                *d = *v as u8 as f64;
            }
        }
        (ColumnData::Bool(s), Some(valid)) => {
            for ((d, v), present) in dst
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *d = if *present {
                    *v as u8 as f64
                } else {
                    missing_value
                };
            }
        }
        // The compiler rejects numeric use of category/timestamp
        // fields, so these arms are unreachable in valid plans.
        _ => dst.fill(0.0),
    }
}

/// Fused term/filter execution: the common shapes (a term that is a
/// single field/category/recency load, a conditional boost on a
/// field threshold, a filter comparing a field to a constant) run as
/// one loop directly into the score/mask, instead of materializing
/// intermediate buffers pass by pass. Semantics are identical to the
/// bytecode path; oracle property tests verify bitwise agreement.
#[derive(Clone, Copy)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Cmp {
    fn from_instr(instr: Instr) -> Option<Cmp> {
        Some(match instr {
            Instr::Eq => Cmp::Eq,
            Instr::Ne => Cmp::Ne,
            Instr::Lt => Cmp::Lt,
            Instr::Le => Cmp::Le,
            Instr::Gt => Cmp::Gt,
            Instr::Ge => Cmp::Ge,
            _ => return None,
        })
    }
    fn flipped(self) -> Cmp {
        match self {
            Cmp::Eq => Cmp::Eq,
            Cmp::Ne => Cmp::Ne,
            Cmp::Lt => Cmp::Gt,
            Cmp::Le => Cmp::Ge,
            Cmp::Gt => Cmp::Lt,
            Cmp::Ge => Cmp::Le,
        }
    }
    #[inline]
    fn apply(self, a: f64, b: f64) -> bool {
        match self {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
        }
    }
}

fn policy_value(policy: &MissingPolicy) -> f64 {
    match policy {
        MissingPolicy::Zero | MissingPolicy::Exclude => 0.0,
        MissingPolicy::Default { value } => *value,
    }
}

/// score[i] += weight * field_value[i], one fused loop.
fn accumulate_field(
    column: &crate::data::Column<'_>,
    policy: &MissingPolicy,
    weight: f64,
    start: usize,
    score: &mut [f64],
) {
    let missing = policy_value(policy);
    let m = score.len();
    match (column.data, column.valid) {
        (ColumnData::Float64(s), None) => {
            for (score, v) in score.iter_mut().zip(s[start..start + m].iter()) {
                *score += weight * if v.is_finite() { *v } else { missing };
            }
        }
        (ColumnData::Float64(s), Some(valid)) => {
            for ((score, v), present) in score
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *score += weight
                    * if *present && v.is_finite() {
                        *v
                    } else {
                        missing
                    };
            }
        }
        (ColumnData::Float32(s), None) => {
            for (score, v) in score.iter_mut().zip(s[start..start + m].iter()) {
                *score += weight * if v.is_finite() { *v as f64 } else { missing };
            }
        }
        (ColumnData::Float32(s), Some(valid)) => {
            for ((score, v), present) in score
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *score += weight
                    * if *present && v.is_finite() {
                        *v as f64
                    } else {
                        missing
                    };
            }
        }
        (ColumnData::Int(s), None) => {
            for (score, v) in score.iter_mut().zip(s[start..start + m].iter()) {
                *score += weight * (*v as f64);
            }
        }
        (ColumnData::Int(s), Some(valid)) => {
            for ((score, v), present) in score
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *score += weight * if *present { *v as f64 } else { missing };
            }
        }
        (ColumnData::Bool(s), None) => {
            for (score, v) in score.iter_mut().zip(s[start..start + m].iter()) {
                *score += weight * (*v as u8 as f64);
            }
        }
        (ColumnData::Bool(s), Some(valid)) => {
            for ((score, v), present) in score
                .iter_mut()
                .zip(s[start..start + m].iter())
                .zip(valid[start..start + m].iter())
            {
                *score += weight * if *present { *v as u8 as f64 } else { missing };
            }
        }
        _ => {}
    }
}

/// score[i] += weight * (then_v if field cmp threshold else else_v).
#[allow(clippy::too_many_arguments)]
fn accumulate_conditional_field(
    column: &crate::data::Column<'_>,
    policy: &MissingPolicy,
    cmp: Cmp,
    threshold: f64,
    then_v: f64,
    else_v: f64,
    weight: f64,
    start: usize,
    score: &mut [f64],
) {
    // Load into the score accumulation via a value-extraction loop
    // per column type, mirroring accumulate_field.
    let missing = policy_value(policy);
    let m = score.len();
    macro_rules! run {
        ($iter:expr) => {
            for (score, value) in score.iter_mut().zip($iter) {
                *score += weight
                    * if cmp.apply(value, threshold) {
                        then_v
                    } else {
                        else_v
                    };
            }
        };
    }
    match (column.data, column.valid) {
        (ColumnData::Float64(s), None) => {
            run!(s[start..start + m]
                .iter()
                .map(|v| if v.is_finite() { *v } else { missing }))
        }
        (ColumnData::Float64(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present && v.is_finite() {
                *v
            } else {
                missing
            })),
        (ColumnData::Float32(s), None) => {
            run!(s[start..start + m].iter().map(|v| if v.is_finite() {
                *v as f64
            } else {
                missing
            }))
        }
        (ColumnData::Float32(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present && v.is_finite() {
                *v as f64
            } else {
                missing
            })),
        (ColumnData::Int(s), None) => run!(s[start..start + m].iter().map(|v| *v as f64)),
        (ColumnData::Int(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present { *v as f64 } else { missing })),
        (ColumnData::Bool(s), None) => {
            run!(s[start..start + m].iter().map(|v| *v as u8 as f64))
        }
        (ColumnData::Bool(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present { *v as u8 as f64 } else { missing })),
        _ => {}
    }
}

/// mask[i] &= field_value[i] cmp threshold, one fused loop.
fn apply_field_filter(
    column: &crate::data::Column<'_>,
    policy: &MissingPolicy,
    cmp: Cmp,
    threshold: f64,
    start: usize,
    mask: &mut [bool],
) {
    let missing = policy_value(policy);
    let m = mask.len();
    macro_rules! run {
        ($iter:expr) => {
            for (mask, value) in mask.iter_mut().zip($iter) {
                if !cmp.apply(value, threshold) {
                    *mask = false;
                }
            }
        };
    }
    match (column.data, column.valid) {
        (ColumnData::Float64(s), None) => {
            run!(s[start..start + m]
                .iter()
                .map(|v| if v.is_finite() { *v } else { missing }))
        }
        (ColumnData::Float64(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present && v.is_finite() {
                *v
            } else {
                missing
            })),
        (ColumnData::Float32(s), None) => {
            run!(s[start..start + m].iter().map(|v| if v.is_finite() {
                *v as f64
            } else {
                missing
            }))
        }
        (ColumnData::Float32(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present && v.is_finite() {
                *v as f64
            } else {
                missing
            })),
        (ColumnData::Int(s), None) => run!(s[start..start + m].iter().map(|v| *v as f64)),
        (ColumnData::Int(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present { *v as f64 } else { missing })),
        (ColumnData::Bool(s), None) => {
            run!(s[start..start + m].iter().map(|v| *v as u8 as f64))
        }
        (ColumnData::Bool(s), Some(valid)) => run!(s[start..start + m]
            .iter()
            .zip(valid[start..start + m].iter())
            .map(|(v, present)| if *present { *v as u8 as f64 } else { missing })),
        _ => {}
    }
}

fn unary(buffers: &mut [Vec<f64>], sp: usize, m: usize, f: impl Fn(f64) -> f64) {
    for v in buffers[sp - 1][..m].iter_mut() {
        *v = f(*v);
    }
}

fn binary(buffers: &mut [Vec<f64>], sp: usize, m: usize, f: impl Fn(f64, f64) -> f64) -> usize {
    let sp = sp - 1;
    let (left, right) = buffers.split_at_mut(sp);
    for (a, b) in left[sp - 1][..m].iter_mut().zip(right[0][..m].iter()) {
        *a = f(*a, *b);
    }
    sp
}

fn collect_category_matches(
    prog: &[Instr],
    plan: &Plan,
    bound: &BoundParams,
    out: &mut HashMap<(usize, usize), Vec<bool>>,
) {
    for instr in prog {
        if let Instr::CategoryMatch { field, param } = *instr {
            out.entry((field, param)).or_insert_with(|| {
                if let FieldType::Category { labels } = &plan.schema.fields[field].field_type {
                    labels
                        .iter()
                        .map(|label| bound.category_sets[param].iter().any(|l| l == label))
                        .collect()
                } else {
                    Vec::new()
                }
            });
        }
    }
}

fn snapshot_row(chunk: &Chunk<'_>, index: usize) -> Vec<Option<Value>> {
    chunk
        .columns
        .iter()
        .map(|column| {
            if column.valid.is_some_and(|v| !v[index]) {
                None
            } else {
                Some(column.data.value_at(index))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::*;
    use crate::data::OwnedChunk;
    use crate::plan::{bind_params, eval_scalar, oracle_score};
    use crate::schema::Schema;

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

    /// The vectorized engine must match the scalar oracle bitwise:
    /// same eligible set, same order, same score bits, for any
    /// chunking. Randomized data includes missing values and NaNs.
    #[test]
    fn engine_matches_oracle_bitwise() {
        let schema = Schema::builder()
            .float("sim")
            .timestamp("created")
            .category("kind", &["a", "b", "c"])
            .float("rating")
            .int("stock")
            .float("price")
            .build()
            .unwrap();
        let rules = RuleSet::builder("prop", "1")
            .param_timestamp("now")
            .param_category_set("interests")
            .param_number("min_rating")
            .filter(
                "eligible",
                and(
                    gt(field("stock"), constant(0.0)),
                    or(
                        ge(field("rating"), param("min_rating")),
                        is_missing("rating"),
                    ),
                ),
            )
            .term("sim", 0.5, clamp(field("sim"), 0.0, 1.0))
            .term("recency", 0.3, recency("created", "now", 168.0))
            .term("match", 0.2, category_match("kind", "interests"))
            .term("value", 0.15, saturate(log1p(field("price")), 2.0))
            .term(
                "boost",
                0.1,
                if_then_else(
                    and(category_eq("kind", "a"), ge(field("rating"), constant(4.5))),
                    constant(1.0),
                    mul(constant(0.5), decay(field("price"), 100.0)),
                ),
            )
            .term(
                "mix",
                -0.05,
                min(
                    abs(sub(field("sim"), constant(0.5))),
                    max(field("rating"), constant(0.0)),
                ),
            )
            .build()
            .unwrap();
        let plan = Plan::compile(&schema, &rules).unwrap();
        let now = 1_767_225_600_000i64;
        let params = ParamValues::new()
            .set_timestamp("now", now)
            .set_category_set("interests", &["a", "c"])
            .set_number("min_rating", 2.0);
        let bound = bind_params(&plan, &params).unwrap();

        for seed in [1u64, 42, 777, 2026] {
            let mut rng = Rng(seed);
            let n = 2000usize;
            let mut rows: Vec<Row> = Vec::with_capacity(n);
            for i in 0..n {
                let sim = if rng.unit() < 0.05 {
                    f64::NAN
                } else {
                    rng.unit()
                };
                let created = now - (rng.unit() * 720.0 * 3_600_000.0) as i64;
                let kind = (rng.next() % 3) as u32;
                let rating = 1.0 + rng.unit() * 4.0;
                let stock = (rng.next() % 5) as i64;
                let price = rng.unit() * 500.0;
                let mut maybe = |v: Value| {
                    if rng.unit() < 0.1 {
                        None
                    } else {
                        Some(v)
                    }
                };
                rows.push(Row {
                    id: (n - i) as u64,
                    values: vec![
                        maybe(Value::Float(sim)),
                        maybe(Value::Timestamp(created)),
                        maybe(Value::Category(kind)),
                        maybe(Value::Float(rating)),
                        maybe(Value::Int(stock)),
                        maybe(Value::Float(price)),
                    ],
                });
            }

            // Oracle expected ranking.
            let mut expected: Vec<(f64, u64, u64)> = Vec::new();
            for (seq, row) in rows.iter().enumerate() {
                let excluded_missing = plan
                    .exclude_fields
                    .iter()
                    .any(|&f| value_is_missing(&row.values[f]));
                let passes = plan
                    .filters
                    .iter()
                    .all(|f| eval_scalar(&plan, &f.resolved, &row.values, &bound) != 0.0);
                let (score, _) = oracle_score(&plan, &row.values, &bound);
                if !excluded_missing && passes && score.is_finite() {
                    expected.push((score, row.id, seq as u64));
                }
            }
            expected.sort_by(|a, b| {
                b.0.total_cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            expected.truncate(50);

            // Engine over several chunkings.
            for chunk_size in [1usize, 7, 333, 2000] {
                let parts: Vec<OwnedChunk> = rows
                    .chunks(chunk_size)
                    .map(|part| OwnedChunk::from_rows(&schema, part).unwrap())
                    .collect();
                let chunks: Vec<Chunk<'_>> = parts.iter().map(|p| p.as_chunk()).collect();
                let mut ctx = Context::new(&plan);
                let out = ctx
                    .rank(
                        chunks,
                        &params,
                        RankOptions {
                            k: 50,
                            explain: true,
                            rejection_cap: 20,
                        },
                    )
                    .unwrap();
                assert_eq!(
                    out.items.len(),
                    expected.len(),
                    "seed {seed} chunk {chunk_size}"
                );
                for (item, (score, id, _)) in out.items.iter().zip(expected.iter()) {
                    assert_eq!(item.id, *id, "seed {seed} chunk {chunk_size}");
                    assert_eq!(
                        item.score.to_bits(),
                        score.to_bits(),
                        "seed {seed} chunk {chunk_size} id {id}"
                    );
                    let sum: f64 = item
                        .explanation
                        .as_ref()
                        .unwrap()
                        .iter()
                        .map(|c| c.contribution)
                        .sum();
                    assert_eq!(sum.to_bits(), item.score.to_bits());
                }
            }
        }
    }
}

#[cfg(test)]
mod random_ast_tests {
    use super::*;
    use crate::ast::*;
    use crate::data::OwnedChunk;
    use crate::plan::{bind_params, eval_scalar, oracle_score};
    use crate::schema::Schema;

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
        fn pick(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn numeric(rng: &mut Rng, depth: usize) -> Expr {
        if depth == 0 {
            return match rng.pick(6) {
                0 => field("sim"),
                1 => field("rating"),
                2 => field("stock"),
                3 => param("w"),
                4 => category_match("kind", "interests"),
                _ => recency("created", "now", 24.0 + rng.unit() * 500.0),
            };
        }
        match rng.pick(10) {
            0 => add(numeric(rng, depth - 1), numeric(rng, depth - 1)),
            1 => sub(numeric(rng, depth - 1), numeric(rng, depth - 1)),
            2 => mul(numeric(rng, depth - 1), constant(rng.unit() * 2.0 - 0.5)),
            3 => saturate(numeric(rng, depth - 1), 0.5 + rng.unit() * 10.0),
            4 => log1p(numeric(rng, depth - 1)),
            5 => decay(numeric(rng, depth - 1), 10.0 + rng.unit() * 200.0),
            6 => clamp(numeric(rng, depth - 1), -1.0, 2.0),
            7 => min(numeric(rng, depth - 1), numeric(rng, depth - 1)),
            8 => if_then_else(
                boolean(rng, depth - 1),
                numeric(rng, depth - 1),
                numeric(rng, depth - 1),
            ),
            _ => abs(neg(numeric(rng, depth - 1))),
        }
    }

    fn boolean(rng: &mut Rng, depth: usize) -> Expr {
        if depth == 0 {
            return match rng.pick(4) {
                0 => gt(field("stock"), constant(0.0)),
                1 => ge(field("rating"), constant(3.0)),
                2 => category_eq("kind", "a"),
                _ => is_missing("sim"),
            };
        }
        match rng.pick(5) {
            0 => and(boolean(rng, depth - 1), boolean(rng, depth - 1)),
            1 => or(boolean(rng, depth - 1), boolean(rng, depth - 1)),
            2 => not(boolean(rng, depth - 1)),
            3 => lt(numeric(rng, depth - 1), numeric(rng, depth - 1)),
            _ => eq(numeric(rng, depth - 1), numeric(rng, depth - 1)),
        }
    }

    /// Random rule ASTs over random data: engine must match the
    /// scalar oracle bitwise, whatever expression shapes appear.
    #[test]
    fn random_asts_match_oracle_bitwise() {
        let schema = Schema::builder()
            .float("sim")
            .timestamp("created")
            .category("kind", &["a", "b", "c"])
            .float("rating")
            .int("stock")
            .build()
            .unwrap();
        let now = 1_767_225_600_000i64;
        let params = ParamValues::new()
            .set_timestamp("now", now)
            .set_category_set("interests", &["a", "c"])
            .set_number("w", 0.37);

        for seed in 0..40u64 {
            let mut rng = Rng(0xABCD_0000 + seed * 7919);
            let rules = RuleSet::builder("rand", "1")
                .param_timestamp("now")
                .param_category_set("interests")
                .param_number("w")
                .filter("f", boolean(&mut rng, 3))
                .term("t0", rng.unit() - 0.25, numeric(&mut rng, 3))
                .term("t1", rng.unit(), numeric(&mut rng, 2))
                .term("t2", -rng.unit() * 0.5, numeric(&mut rng, 2))
                .build()
                .unwrap();
            let plan = Plan::compile(&schema, &rules).unwrap();
            let bound = bind_params(&plan, &params).unwrap();

            let n = 500usize;
            let mut rows = Vec::with_capacity(n);
            for i in 0..n {
                let sim = if rng.unit() < 0.08 {
                    f64::NAN
                } else {
                    rng.unit() * 2.0 - 0.5
                };
                let created = now - (rng.unit() * 1000.0 * 3_600_000.0) as i64;
                let kind = (rng.next() % 3) as u32;
                let rating = rng.unit() * 5.0;
                let stock = (rng.next() % 4) as i64;
                let mut maybe = |v: Value| if rng.unit() < 0.1 { None } else { Some(v) };
                rows.push(Row {
                    id: i as u64,
                    values: vec![
                        maybe(Value::Float(sim)),
                        maybe(Value::Timestamp(created)),
                        maybe(Value::Category(kind)),
                        maybe(Value::Float(rating)),
                        maybe(Value::Int(stock)),
                    ],
                });
            }

            let mut expected: Vec<(f64, u64)> = Vec::new();
            for row in &rows {
                let excluded = plan
                    .exclude_fields
                    .iter()
                    .any(|&f| value_is_missing(&row.values[f]));
                let passes = plan
                    .filters
                    .iter()
                    .all(|f| eval_scalar(&plan, &f.resolved, &row.values, &bound) != 0.0);
                let (score, _) = oracle_score(&plan, &row.values, &bound);
                if !excluded && passes && score.is_finite() {
                    expected.push((score, row.id));
                }
            }
            expected.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            expected.truncate(30);

            let owned = OwnedChunk::from_rows(&schema, &rows).unwrap();
            let mut ctx = Context::new(&plan);
            let out = ctx
                .rank(
                    [owned.as_chunk()],
                    &params,
                    RankOptions {
                        k: 30,
                        explain: true,
                        rejection_cap: 10,
                    },
                )
                .unwrap();
            assert_eq!(out.items.len(), expected.len(), "seed {seed}");
            for (item, (score, id)) in out.items.iter().zip(expected.iter()) {
                assert_eq!(item.id, *id, "seed {seed}");
                assert_eq!(item.score.to_bits(), score.to_bits(), "seed {seed} id {id}");
            }
        }
    }
}

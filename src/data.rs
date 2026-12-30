use crate::error::{Error, Result};
use crate::schema::{FieldType, Schema};
use std::collections::HashMap;

/// A single field value, used by the row adapter and explanation
/// snapshots. Category values are dictionary codes, never strings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Float(f64),
    Int(i64),
    Bool(bool),
    Category(u32),
    Timestamp(i64),
}

/// One candidate as a row. Convenience input; the core contract is
/// columnar chunks, and conversion cost is measured in benchmarks.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: u64,
    pub values: Vec<Option<Value>>,
}

#[derive(Debug, Clone, Copy)]
pub enum ColumnData<'a> {
    Float32(&'a [f32]),
    Float64(&'a [f64]),
    Int(&'a [i64]),
    Bool(&'a [bool]),
    Category(&'a [u32]),
    Timestamp(&'a [i64]),
}

impl<'a> ColumnData<'a> {
    pub fn len(&self) -> usize {
        match self {
            ColumnData::Float32(s) => s.len(),
            ColumnData::Float64(s) => s.len(),
            ColumnData::Int(s) => s.len(),
            ColumnData::Bool(s) => s.len(),
            ColumnData::Category(s) => s.len(),
            ColumnData::Timestamp(s) => s.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(crate) fn matches(&self, field_type: &FieldType) -> bool {
        matches!(
            (self, field_type),
            (ColumnData::Float32(_), FieldType::Float)
                | (ColumnData::Float64(_), FieldType::Float)
                | (ColumnData::Int(_), FieldType::Int)
                | (ColumnData::Bool(_), FieldType::Bool)
                | (ColumnData::Category(_), FieldType::Category { .. })
                | (ColumnData::Timestamp(_), FieldType::Timestamp)
        )
    }
    pub(crate) fn value_at(&self, i: usize) -> Value {
        match self {
            ColumnData::Float32(s) => Value::Float(s[i] as f64),
            ColumnData::Float64(s) => Value::Float(s[i]),
            ColumnData::Int(s) => Value::Int(s[i]),
            ColumnData::Bool(s) => Value::Bool(s[i]),
            ColumnData::Category(s) => Value::Category(s[i]),
            ColumnData::Timestamp(s) => Value::Timestamp(s[i]),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Column<'a> {
    pub data: ColumnData<'a>,
    pub valid: Option<&'a [bool]>,
}

impl<'a> Column<'a> {
    pub fn new(data: ColumnData<'a>) -> Self {
        Column { data, valid: None }
    }
    pub fn with_validity(data: ColumnData<'a>, valid: &'a [bool]) -> Self {
        Column {
            data,
            valid: Some(valid),
        }
    }
    pub fn float32(s: &'a [f32]) -> Self {
        Column::new(ColumnData::Float32(s))
    }
    pub fn float64(s: &'a [f64]) -> Self {
        Column::new(ColumnData::Float64(s))
    }
    pub fn int(s: &'a [i64]) -> Self {
        Column::new(ColumnData::Int(s))
    }
    pub fn bool(s: &'a [bool]) -> Self {
        Column::new(ColumnData::Bool(s))
    }
    pub fn category(s: &'a [u32]) -> Self {
        Column::new(ColumnData::Category(s))
    }
    pub fn timestamp(s: &'a [i64]) -> Self {
        Column::new(ColumnData::Timestamp(s))
    }
}

/// A columnar chunk of candidates: stable u64 IDs plus one column
/// per schema field, in schema order. Results do not depend on how
/// input is chunked.
#[derive(Debug, Clone)]
pub struct Chunk<'a> {
    pub ids: &'a [u64],
    pub columns: Vec<Column<'a>>,
}

impl<'a> Chunk<'a> {
    pub fn new(ids: &'a [u64], columns: Vec<Column<'a>>) -> Self {
        Chunk { ids, columns }
    }
}

#[derive(Debug, Clone)]
pub enum OwnedColumnData {
    Float64(Vec<f64>),
    Int(Vec<i64>),
    Bool(Vec<bool>),
    Category(Vec<u32>),
    Timestamp(Vec<i64>),
}

#[derive(Debug, Clone)]
pub struct OwnedColumn {
    pub data: OwnedColumnData,
    pub valid: Option<Vec<bool>>,
}

/// Owned columnar data, produced by the row adapter.
#[derive(Debug, Clone)]
pub struct OwnedChunk {
    pub ids: Vec<u64>,
    pub columns: Vec<OwnedColumn>,
}

impl OwnedChunk {
    pub fn as_chunk(&self) -> Chunk<'_> {
        Chunk {
            ids: &self.ids,
            columns: self
                .columns
                .iter()
                .map(|c| Column {
                    data: match &c.data {
                        OwnedColumnData::Float64(v) => ColumnData::Float64(v),
                        OwnedColumnData::Int(v) => ColumnData::Int(v),
                        OwnedColumnData::Bool(v) => ColumnData::Bool(v),
                        OwnedColumnData::Category(v) => ColumnData::Category(v),
                        OwnedColumnData::Timestamp(v) => ColumnData::Timestamp(v),
                    },
                    valid: c.valid.as_deref(),
                })
                .collect(),
        }
    }

    /// Convert rows to columnar form, validating value types against
    /// the schema. This is the measured convenience adapter.
    pub fn from_rows(schema: &Schema, rows: &[Row]) -> Result<OwnedChunk> {
        let n = rows.len();
        let mut columns: Vec<OwnedColumn> = schema
            .fields
            .iter()
            .map(|f| OwnedColumn {
                data: match &f.field_type {
                    FieldType::Float => OwnedColumnData::Float64(vec![0.0; n]),
                    FieldType::Int => OwnedColumnData::Int(vec![0; n]),
                    FieldType::Bool => OwnedColumnData::Bool(vec![false; n]),
                    FieldType::Category { .. } => OwnedColumnData::Category(vec![0; n]),
                    FieldType::Timestamp => OwnedColumnData::Timestamp(vec![0; n]),
                },
                valid: Some(vec![true; n]),
            })
            .collect();
        let mut ids = Vec::with_capacity(n);
        for (i, row) in rows.iter().enumerate() {
            if row.values.len() != schema.fields.len() {
                return Err(Error::ChunkMismatch(format!(
                    "row {} has {} values, schema has {} fields",
                    row.id,
                    row.values.len(),
                    schema.fields.len()
                )));
            }
            ids.push(row.id);
            for (j, (field, value)) in schema.fields.iter().zip(row.values.iter()).enumerate() {
                let column = &mut columns[j];
                match value {
                    None => {
                        if let Some(valid) = &mut column.valid {
                            valid[i] = false;
                        }
                    }
                    Some(v) => {
                        let ok = match (&mut column.data, v) {
                            (OwnedColumnData::Float64(col), Value::Float(x)) => {
                                col[i] = *x;
                                true
                            }
                            (OwnedColumnData::Int(col), Value::Int(x)) => {
                                col[i] = *x;
                                true
                            }
                            (OwnedColumnData::Bool(col), Value::Bool(x)) => {
                                col[i] = *x;
                                true
                            }
                            (OwnedColumnData::Category(col), Value::Category(x)) => {
                                if let FieldType::Category { labels } = &field.field_type {
                                    if (*x as usize) >= labels.len() {
                                        return Err(Error::ChunkMismatch(format!(
                                            "category code {x} out of dictionary range for field '{}'",
                                            field.name
                                        )));
                                    }
                                }
                                col[i] = *x;
                                true
                            }
                            (OwnedColumnData::Timestamp(col), Value::Timestamp(x)) => {
                                col[i] = *x;
                                true
                            }
                            _ => false,
                        };
                        if !ok {
                            return Err(Error::ChunkMismatch(format!(
                                "value type does not match field '{}'",
                                field.name
                            )));
                        }
                    }
                }
            }
        }
        Ok(OwnedChunk { ids, columns })
    }
}

/// A per-request parameter value. Per-user context enters only here.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamValue {
    Number(f64),
    Timestamp(i64),
    CategorySet(Vec<String>),
}

#[derive(Debug, Clone, Default)]
pub struct ParamValues {
    pub(crate) values: HashMap<String, ParamValue>,
}

impl ParamValues {
    pub fn new() -> Self {
        ParamValues {
            values: HashMap::new(),
        }
    }
    pub fn set_number(mut self, name: impl Into<String>, value: f64) -> Self {
        self.values.insert(name.into(), ParamValue::Number(value));
        self
    }
    pub fn set_timestamp(mut self, name: impl Into<String>, epoch_ms: i64) -> Self {
        self.values
            .insert(name.into(), ParamValue::Timestamp(epoch_ms));
        self
    }
    pub fn set_category_set(mut self, name: impl Into<String>, labels: &[&str]) -> Self {
        self.values.insert(
            name.into(),
            ParamValue::CategorySet(labels.iter().map(|s| s.to_string()).collect()),
        );
        self
    }
}

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};

pub const MAX_FIELDS: usize = 256;

/// The declared type of a schema field. Strings never enter the core:
/// categories are dictionary-coded in the schema, in declaration order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldType {
    Float,
    Int,
    Bool,
    Category { labels: Vec<String> },
    Timestamp,
}

impl FieldType {
    pub fn category_code(&self, label: &str) -> Option<u32> {
        match self {
            FieldType::Category { labels } => {
                labels.iter().position(|l| l == label).map(|i| i as u32)
            }
            _ => None,
        }
    }
}

/// What a missing value means for a field. Declared in the schema, so
/// it is versioned and explained rather than improvised per request.
/// Non-finite float inputs (NaN, infinities) are treated as missing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "policy", rename_all = "snake_case")]
pub enum MissingPolicy {
    /// Score expressions see 0. The default.
    #[default]
    Zero,
    /// An item missing this field is excluded.
    Exclude,
    /// Score expressions see this value instead.
    Default { value: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    #[serde(flatten)]
    pub field_type: FieldType,
    /// Explicit missing-value policy. `None` means the design
    /// default, resolved at plan compilation: `Exclude` when the
    /// field is used in a filter, `Zero` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<MissingPolicy>,
}

impl FieldDef {
    pub fn new(name: impl Into<String>, field_type: FieldType) -> Self {
        FieldDef {
            name: name.into(),
            field_type,
            missing: None,
        }
    }
    pub fn missing(mut self, policy: MissingPolicy) -> Self {
        self.missing = Some(policy);
        self
    }
}

/// A declared schema: field names interned to numeric IDs in
/// declaration order, with a fingerprint identifying this exact
/// declaration. Rules compile against one schema fingerprint and
/// cannot run against another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    pub fields: Vec<FieldDef>,
}

impl Schema {
    pub fn builder() -> SchemaBuilder {
        SchemaBuilder { fields: Vec::new() }
    }

    pub fn new(fields: Vec<FieldDef>) -> Result<Schema> {
        let schema = Schema { fields };
        schema.validate()?;
        Ok(schema)
    }

    pub fn validate(&self) -> Result<()> {
        if self.fields.len() > MAX_FIELDS {
            return Err(Error::InvalidSchema(format!(
                "schema has {} fields, maximum is {MAX_FIELDS}",
                self.fields.len()
            )));
        }
        for (i, f) in self.fields.iter().enumerate() {
            if f.name.is_empty() {
                return Err(Error::InvalidSchema(format!("field {i} has an empty name")));
            }
            if self.fields[..i].iter().any(|g| g.name == f.name) {
                return Err(Error::InvalidSchema(format!(
                    "duplicate field name '{}'",
                    f.name
                )));
            }
            if let FieldType::Category { labels } = &f.field_type {
                if labels.is_empty() {
                    return Err(Error::InvalidSchema(format!(
                        "category field '{}' has an empty dictionary",
                        f.name
                    )));
                }
                for (j, label) in labels.iter().enumerate() {
                    if label.is_empty() || labels[..j].contains(label) {
                        return Err(Error::InvalidSchema(format!(
                            "category field '{}' has an empty or duplicate label '{label}'",
                            f.name
                        )));
                    }
                }
            }
            if let Some(MissingPolicy::Default { value }) = f.missing {
                if !value.is_finite() {
                    return Err(Error::InvalidSchema(format!(
                        "field '{}' has a non-finite missing default",
                        f.name
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn field_id(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// FNV-1a 64-bit hash of the canonical JSON serialization,
    /// hex-encoded. Identifies the declaration; it is not a
    /// cryptographic hash and is not used for security.
    pub fn fingerprint(&self) -> String {
        let canonical = serde_json::to_string(self).unwrap_or_default();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in canonical.bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| Error::InvalidJson(e.to_string()))
    }

    pub fn from_json(json: &str) -> Result<Schema> {
        let schema: Schema =
            serde_json::from_str(json).map_err(|e| Error::InvalidJson(e.to_string()))?;
        schema.validate()?;
        Ok(schema)
    }
}

#[derive(Debug, Default)]
pub struct SchemaBuilder {
    fields: Vec<FieldDef>,
}

impl SchemaBuilder {
    pub fn field(mut self, def: FieldDef) -> Self {
        self.fields.push(def);
        self
    }
    pub fn float(self, name: impl Into<String>) -> Self {
        self.field(FieldDef::new(name, FieldType::Float))
    }
    pub fn int(self, name: impl Into<String>) -> Self {
        self.field(FieldDef::new(name, FieldType::Int))
    }
    pub fn bool(self, name: impl Into<String>) -> Self {
        self.field(FieldDef::new(name, FieldType::Bool))
    }
    pub fn timestamp(self, name: impl Into<String>) -> Self {
        self.field(FieldDef::new(name, FieldType::Timestamp))
    }
    pub fn category(self, name: impl Into<String>, labels: &[&str]) -> Self {
        self.field(FieldDef::new(
            name,
            FieldType::Category {
                labels: labels.iter().map(|s| s.to_string()).collect(),
            },
        ))
    }
    pub fn build(self) -> Result<Schema> {
        Schema::new(self.fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_validation_and_json() {
        let schema = Schema::builder()
            .float("similarity")
            .category("kind", &["memory", "note"])
            .field(FieldDef::new("stock", FieldType::Int).missing(MissingPolicy::Exclude))
            .build()
            .unwrap();
        let json = schema.to_json().unwrap();
        let back = Schema::from_json(&json).unwrap();
        assert_eq!(schema, back);
        assert_eq!(schema.fingerprint(), back.fingerprint());
        assert_eq!(schema.field_id("kind"), Some(1));

        assert!(Schema::builder().float("a").float("a").build().is_err());
        assert!(Schema::builder().float("").build().is_err());
        assert!(Schema::builder().category("c", &[]).build().is_err());
        assert!(Schema::builder()
            .category("c", &["x", "x"])
            .build()
            .is_err());
    }
}

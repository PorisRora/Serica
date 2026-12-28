// SPDX-License-Identifier: GPL-3.0-or-later
use std::{collections::BTreeMap, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Unsupported(&'static str),
    Limit(&'static str),
}
impl std::error::Error for Error {}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, detail) = match self {
            Self::Invalid(s) => ("invalid", s),
            Self::Unsupported(s) => ("unsupported", s),
            Self::Limit(s) => ("limit exceeded", s),
        };
        write!(f, "{kind} {detail}")
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub type Object = BTreeMap<String, Value>;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    String(String),
    Chunk(u32),
    ExtraChunk(u32),
    Array(Vec<Value>),
    Object(Object),
}
// Optional legacy control fields allow Boolean switches and missing values.
// Keep the ordinary numeric reader strict for every other field.
pub(crate) fn control_scalar(v: &Value) -> Result<f32> {
    match v {
        Value::Null => Ok(0.),
        Value::Bool(b) => Ok(u8::from(*b) as f32),
        _ => v.finite(),
    }
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Self> {
        if let Self::Object(v) = self {
            v.get(key)
        } else {
            None
        }
    }
    pub fn field(&self, key: &str) -> &Self {
        self.get(key).unwrap_or(&Self::Null)
    }
    pub fn at(&self, index: usize) -> Option<&Self> {
        self.array().get(index)
    }
    pub fn array(&self) -> &[Self] {
        if let Self::Array(v) = self {
            v
        } else {
            &[]
        }
    }
    pub fn object(&self) -> &Object {
        static EMPTY: Object = Object::new();
        if let Self::Object(v) = self {
            v
        } else {
            &EMPTY
        }
    }
    pub fn text(&self) -> &str {
        if let Self::String(s) = self {
            s
        } else {
            ""
        }
    }
    pub fn number(&self, fallback: f64) -> f64 {
        match self {
            Self::Int(v) => *v as f64,
            Self::Real(v) if v.is_finite() => *v,
            _ => fallback,
        }
    }
    pub fn flag(&self) -> bool {
        if let Self::Bool(v) = self {
            *v
        } else {
            self.number(0.) != 0.
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
    pub fn required(&self, key: &str) -> Result<&Self> {
        self.get(key).ok_or(Error::Invalid("missing PSB field"))
    }
    pub fn as_array(&self) -> Result<&[Self]> {
        if let Self::Array(v) = self {
            Ok(v)
        } else {
            Err(Error::Invalid("expected PSB list"))
        }
    }
    pub fn as_object(&self) -> Result<&Object> {
        if let Self::Object(v) = self {
            Ok(v)
        } else {
            Err(Error::Invalid("expected PSB dictionary"))
        }
    }
    pub fn as_str(&self) -> Result<&str> {
        if let Self::String(v) = self {
            Ok(v)
        } else {
            Err(Error::Invalid("expected PSB string"))
        }
    }
    pub fn scalar(&self) -> Result<f64> {
        let n = self.number(f64::NAN);
        if n.is_finite() {
            Ok(n)
        } else {
            Err(Error::Invalid("expected finite PSB number"))
        }
    }
    pub fn number_or(&self, default: f64) -> Result<f64> {
        if self.is_null() {
            Ok(default)
        } else {
            self.scalar()
        }
    }
    pub fn flag_or(&self, default: bool) -> Result<bool> {
        match self {
            Self::Null => Ok(default),
            Self::Bool(v) => Ok(*v),
            _ => Ok(self.scalar()? != 0.),
        }
    }
    pub(crate) fn finite(&self) -> Result<f32> {
        finite(self.scalar()? as f32)
    }
    pub(crate) fn uint(&self, max: u32) -> Result<u32> {
        let v = self.scalar()?;
        if v < 0. || v > max as f64 || v.trunc() != v {
            return Err(Error::Invalid("PSB unsigned integer"));
        }
        Ok(v as u32)
    }
    pub(crate) fn signed(&self) -> Result<i32> {
        let v = self.scalar()?;
        if v < i32::MIN as f64 || v > i32::MAX as f64 || v.trunc() != v {
            return Err(Error::Invalid("PSB signed integer"));
        }
        Ok(v as i32)
    }
    pub(crate) fn bit(&self) -> Result<bool> {
        Ok(self.uint(1)? != 0)
    }
    pub(crate) fn num(n: impl Into<f64>) -> Self {
        Self::Real(n.into())
    }
    pub(crate) fn boolean(b: bool) -> Self {
        Self::num(u8::from(b))
    }
    pub(crate) fn dict<const N: usize>(items: [(&str, Self); N]) -> Self {
        Self::Object(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }
    pub(crate) fn nums<const N: usize>(v: [f32; N]) -> Self {
        Self::Array(v.into_iter().map(Self::num).collect())
    }
    pub(crate) fn floats<const N: usize>(&self) -> Result<[f32; N]> {
        let a = self.as_array()?;
        if a.len() != N {
            return Err(Error::Invalid("PSB vector length"));
        }
        let mut out = [0.; N];
        for (item, dst) in a.iter().zip(&mut out) {
            *dst = item.finite()?;
        }
        Ok(out)
    }
}
pub(crate) fn finite(n: f32) -> Result<f32> {
    if !n.is_finite() {
        Err(Error::Invalid("non-finite motion scalar"))
    } else {
        Ok(n)
    }
}
pub(crate) fn valid_name(s: &str) -> Result<&str> {
    if s.len() > 4096 || s.as_bytes().contains(&0) {
        Err(Error::Invalid("motion name"))
    } else {
        Ok(s)
    }
}

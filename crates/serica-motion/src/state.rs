// SPDX-License-Identifier: GPL-3.0-or-later
//! Version-one save stream used by the original Serica runtime. Tags are
//! independent of Rust enum layout and object keys are emitted in byte order.
use crate::{Error, Object, Result, Value};

const HEADER: &[u8] = b"SERICAP1";
const MAX_BYTES: usize = 8 << 20;
const NODES: usize = 262144;
const ITEMS: usize = 65536;
const DEPTH: usize = 64;
const INVALID: Error = Error::Invalid("Serica motion state");
const LIMIT: Error = Error::Limit("Serica motion state");

struct Writer {
    out: Vec<u8>,
    nodes: usize,
}
impl Writer {
    fn push(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_BYTES - self.out.len() {
            return Err(LIMIT);
        }
        self.out.extend_from_slice(bytes);
        Ok(())
    }
    fn count(&mut self, n: usize) -> Result<()> {
        self.push(&u32::try_from(n).map_err(|_| LIMIT)?.to_le_bytes())
    }
    fn text(&mut self, v: &str) -> Result<()> {
        self.count(v.len())?;
        self.push(v.as_bytes())
    }
    fn write(&mut self, v: &Value, depth: usize) -> Result<()> {
        if depth > DEPTH || self.nodes == 0 {
            return Err(LIMIT);
        }
        self.nodes -= 1;
        match v {
            Value::Null => self.push(&[0]),
            Value::Bool(b) => self.push(&[1, u8::from(*b)]),
            Value::Int(i) => {
                self.push(&[2])?;
                self.push(&i.to_le_bytes())
            }
            Value::Real(n) if n.is_finite() => {
                self.push(&[3])?;
                self.push(&n.to_le_bytes())
            }
            Value::String(s) => {
                self.push(&[4])?;
                self.text(s)
            }
            Value::Array(a) => {
                if a.len() > ITEMS {
                    return Err(LIMIT);
                }
                self.push(&[7])?;
                self.count(a.len())?;
                for v in a {
                    self.write(v, depth + 1)?;
                }
                Ok(())
            }
            Value::Object(o) => {
                if o.len() > ITEMS {
                    return Err(LIMIT);
                }
                self.push(&[8])?;
                self.count(o.len())?;
                for (name, v) in o {
                    self.text(name)?;
                    self.write(v, depth + 1)?;
                }
                Ok(())
            }
            _ => Err(INVALID),
        }
    }
}
pub fn encode_state(value: &Value) -> Result<Vec<u8>> {
    let mut w = Writer {
        out: HEADER.to_owned(),
        nodes: NODES,
    };
    w.write(value, 0)?;
    Ok(w.out)
}
struct Reader<'a> {
    bytes: &'a [u8],
    /// Charge all declared children before reserving any nested container.
    nodes: usize,
    required: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.bytes.len().checked_sub(self.required).ok_or(INVALID)? {
            return Err(INVALID);
        }
        let (result, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(result)
    }
    fn read<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| INVALID)
    }
    fn count(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.read()?) as usize)
    }
    fn text(&mut self) -> Result<String> {
        let n = self.count()?;
        Ok(std::str::from_utf8(self.take(n)?)
            .map_err(|_| INVALID)?
            .to_owned())
    }
    fn children(&mut self, min: usize) -> Result<usize> {
        let n = self.count()?;
        if n > ITEMS || n > self.nodes {
            return Err(LIMIT);
        }
        self.nodes -= n;
        self.required += n * min;
        if self.required > self.bytes.len() {
            return Err(INVALID);
        }
        Ok(n)
    }
    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > DEPTH {
            return Err(LIMIT);
        }
        self.required = self.required.checked_sub(1).ok_or(INVALID)?;
        match self.take(1)?[0] {
            0 => Ok(Value::Null),
            1 => match self.take(1)?[0] {
                0 => Ok(Value::Bool(false)),
                1 => Ok(Value::Bool(true)),
                _ => Err(INVALID),
            },
            2 => Ok(Value::Int(i64::from_le_bytes(self.read()?))),
            3 => {
                let n = f64::from_le_bytes(self.read()?);
                if !n.is_finite() {
                    return Err(INVALID);
                }
                Ok(Value::Real(n))
            }
            4 => Ok(Value::String(self.text()?)),
            7 => {
                let n = self.children(1)?;
                let mut a = Vec::with_capacity(n);
                for _ in 0..n {
                    a.push(self.value(depth + 1)?);
                }
                Ok(Value::Array(a))
            }
            8 => {
                let n = self.children(5)?;
                let mut o = Object::new();
                for _ in 0..n {
                    self.required -= 4;
                    let key = self.text()?;
                    if o.contains_key(&key) {
                        return Err(INVALID);
                    }
                    o.insert(key, self.value(depth + 1)?);
                }
                Ok(Value::Object(o))
            }
            _ => Err(INVALID),
        }
    }
}
pub fn decode_state(bytes: &[u8]) -> Result<Value> {
    if bytes.len() > MAX_BYTES {
        return Err(LIMIT);
    }
    let mut r = Reader {
        bytes: bytes.strip_prefix(HEADER).ok_or(INVALID)?,
        nodes: NODES - 1,
        required: 1,
    };
    let v = r.value(0)?;
    if !r.bytes.is_empty() || r.required != 0 {
        return Err(INVALID);
    }
    Ok(v)
}

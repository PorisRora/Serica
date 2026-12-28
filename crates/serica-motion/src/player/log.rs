// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    Idle,
    Record,
    Replay(usize),
}
#[derive(Clone, Debug, Default)]
pub(super) struct ApiLog {
    mode: Mode,
    records: Arc<Vec<Arc<str>>>,
    bytes: usize,
}
const LIMIT: Error = Error::Limit("PSB API log");
impl ApiLog {
    pub fn recording(&self) -> bool {
        self.mode == Mode::Record
    }
    pub fn replaying(&self) -> bool {
        matches!(self.mode, Mode::Replay(_))
    }
    pub fn start_record(&mut self) {
        self.mode = Mode::Record;
    }
    pub fn start_replay(&mut self) {
        self.mode = Mode::Replay(0);
    }
    pub fn stop(&mut self) {
        self.mode = Mode::Idle;
    }
    fn append(&mut self, s: &str) -> Result<()> {
        if self.records.len() >= 4096 || self.bytes + s.len() > (1 << 20) {
            return Err(LIMIT);
        }
        Arc::make_mut(&mut self.records).push(Arc::from(s));
        self.bytes += s.len();
        Ok(())
    }
    pub fn push(&mut self, s: String) -> Result<()> {
        self.append(if s.len() >= 1024 {
            "BufferOverflow"
        } else {
            &s
        })
    }
    pub fn set(&mut self, data: &str) -> Result<()> {
        let source = data.split_once('\0').map_or(data, |v| v.0);
        if source.len() > 1 << 20 {
            return Err(LIMIT);
        }
        let mut next = Self::default();
        // The first empty record is significant. Consecutive separators
        // beyond it collapse, and trailing separators add no extra record.
        for (i, s) in source.split(['\r', '\n']).enumerate() {
            if i == 0 || !s.is_empty() {
                next.append(s)?;
            }
        }
        *self = next;
        Ok(())
    }
    pub fn get(&self) -> Result<String> {
        let n = self.bytes + self.records.len() * 2;
        if n > 2 << 20 {
            return Err(LIMIT);
        }
        let mut s = String::with_capacity(n);
        for row in self.records.iter() {
            s.push_str(row);
            s.push_str("\r\n");
        }
        Ok(s)
    }
    pub(super) fn checkpoint(&self) -> V {
        let cursor = match self.mode {
            Mode::Idle => -1,
            Mode::Record => -2,
            Mode::Replay(i) => i as i64,
        };
        let rows = self
            .records
            .iter()
            .map(|s| V::String(s.to_string()))
            .collect();
        V::Array(vec![V::Int(cursor), V::Array(rows)])
    }
    pub(super) fn from_checkpoint(data: &V) -> Result<Self> {
        let [V::Int(cursor), V::Array(rows)] = data.as_array()? else {
            return Err(Error::Invalid("API log checkpoint"));
        };
        let mut log = Self::default();
        for row in rows {
            log.append(row.as_str()?)?;
        }
        log.mode = match *cursor {
            -1 => Mode::Idle,
            -2 => Mode::Record,
            n if (0..=rows.len() as i64).contains(&n) => Mode::Replay(n as usize),
            _ => return Err(Error::Invalid("API log checkpoint cursor")),
        };
        Ok(log)
    }
    fn next(&mut self) -> Option<Arc<str>> {
        let Mode::Replay(i) = self.mode else {
            return None;
        };
        let item = self.records.get(i).cloned();
        self.mode = if item.is_some() {
            Mode::Replay(i + 1)
        } else {
            Mode::Idle
        };
        item
    }
}

struct Args<'a>(&'a str);
impl<'a> Args<'a> {
    fn trim(&mut self) {
        self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_whitespace());
    }
    fn take(&mut self, n: usize) -> Option<&'a str> {
        let s = self.0.get(..n)?;
        self.0 = self.0.get(n..)?;
        Some(s)
    }
    fn word(&mut self) -> Option<&'a str> {
        self.trim();
        let n = self
            .0
            .bytes()
            .take(255)
            .take_while(|c| !c.is_ascii_whitespace())
            .count();
        if n == 0 {
            return None;
        }
        self.take(n)
    }
    fn signed(&mut self) -> Option<i32> {
        self.trim();
        let b = self.0.as_bytes();
        let sign = usize::from(matches!(b.first(), Some(b'+') | Some(b'-')));
        let digits = b[sign..].iter().take_while(|c| c.is_ascii_digit()).count();
        self.take(sign + digits)?.parse().ok()
    }
    fn number(&mut self) -> Option<f32> {
        self.trim();
        let b = self.0.as_bytes();
        let sign = usize::from(matches!(b.first(), Some(b'+') | Some(b'-')));
        let hex = b[sign..].starts_with(b"0x") || b[sign..].starts_with(b"0X");
        let mut end = sign + usize::from(hex) * 2;
        let mut point = false;
        let mut digits = 0;
        while let Some(&c) = b.get(end) {
            if c == b'.' && !point {
                point = true;
            } else if c.is_ascii_digit() || (hex && c.is_ascii_hexdigit()) {
                digits += 1;
            } else {
                break;
            }
            end += 1;
        }
        if digits == 0 {
            return None;
        }
        let exp_mark = end;
        if b.get(end)
            .is_some_and(|c| c.to_ascii_lowercase() == if hex { b'p' } else { b'e' })
        {
            end += 1;
            if matches!(b.get(end), Some(b'+') | Some(b'-')) {
                end += 1;
            }
            let begin = end;
            while b.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
            if end == begin {
                end = exp_mark;
            }
        }
        let s = self.take(end)?;
        let v = if hex {
            let mut value = 0f64;
            let mut scale = 1.;
            let mut decimal = false;
            for c in s[sign + 2..exp_mark].chars() {
                if c == '.' {
                    decimal = true;
                    continue;
                }
                let digit = c.to_digit(16)? as f64;
                if decimal {
                    scale /= 16.;
                    value += digit * scale;
                } else {
                    value = value * 16. + digit;
                }
            }
            let power = if end > exp_mark {
                s[exp_mark + 1..].parse::<i32>().ok()?
            } else {
                0
            };
            value *= 2f64.powi(power);
            if s.starts_with('-') {
                value = -value;
            }
            value as f32
        } else {
            s.parse::<f32>().ok()?
        };
        v.is_finite().then_some(v)
    }
    fn decode(&mut self, types: &str) -> Option<Vec<V>> {
        types
            .bytes()
            .map(|c| {
                Some(match c {
                    b's' => V::String(self.word()?.to_owned()),
                    b'f' => V::num(self.number()?),
                    b'i' => V::Int(self.signed()? as i64),
                    b'b' => V::Bool(self.signed()? != 0),
                    _ => return None,
                })
            })
            .collect()
    }
}
impl Player {
    pub(super) fn replay_frame(&mut self, fallback: f32) -> Result<f32> {
        while let Some(record) = self.log.next() {
            let mut input = Args(&record);
            let Some(name) = input.word() else { continue };
            let (method, types) = match name {
                "CalcLayerFrameInfo" => {
                    if let Some(delta) = input.number() {
                        return Ok(delta);
                    }
                    continue;
                }
                "SetCoord" => ("setCoord", "ffff"),
                "SetScale" => ("setScale", "fff"),
                "SetRot" => ("setRot", "fff"),
                "SetColor" => ("setColor", "iff"),
                "SetGrayscale" => ("setGrayscale", "fff"),
                "SetOuterForce" => ("setOuterForce", "sffff"),
                "SetOuterRot" => ("setOuterRot", "fff"),
                "SetVariable" => ("setVariable", "sfff"),
                "SetVariableDiff" => ("setVariableDiff", "ssfff"),
                "PlayTimeline" => ("playTimeline", "si"),
                "StopTimeline" => ("stopTimeline", "s"),
                "FadeInTimeline" => ("fadeInTimeline", "sff"),
                "FadeOutTimeline" => ("fadeOutTimeline", "sff"),
                "SetTimelineBlendRatio" => ("setTimelineBlendRatio", "sfffb"),
                "Skip" => ("skip", ""),
                "Step" => ("step", ""),
                "Pass" => ("pass", ""),
                _ => continue,
            };
            if let Some(args) = input.decode(types) {
                self.call(method, &args)?;
            }
        }
        Ok(fallback)
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{Error, Object, Result, Value};
use flate2::{Decompress, FlushDecompress, Status};
use std::borrow::Cow;

#[derive(Clone, Debug, Default)]
pub struct Document {
    pub root: Value,
    pub chunks: Vec<Vec<u8>>,
    pub extra_chunks: Vec<Vec<u8>>,
    pub structure_bytes: usize,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_file_bytes: usize,
    pub max_chunk_bytes: usize,
    pub max_text_bytes: usize,
    pub max_values: usize,
    pub max_depth: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 256 << 20,
            max_chunk_bytes: 160 << 20,
            max_text_bytes: 32 << 20,
            max_values: 512 << 10,
            max_depth: 128,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct ParseOptions {
    pub limits: Limits,
    pub accept_mdf: bool,
    /// Optional standard structure stream initialized with the caller's own key.
    pub crypt_seed: Option<u32>,
}
impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            accept_mdf: true,
            crypt_seed: None,
        }
    }
}

fn word(data: &[u8], start: usize) -> Result<usize> {
    let bytes = data
        .get(start..start + 4)
        .ok_or(Error::Invalid("truncated PSB field"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
}
pub fn inflate_mdf(input: &[u8], limit: usize) -> Result<Vec<u8>> {
    if input.len() < 15 || !input.starts_with(b"mdf\0") {
        return Err(Error::Invalid("MDF wrapper"));
    }
    let expected = word(input, 4)?;
    if expected > limit || input.len() > limit {
        return Err(Error::Limit("MDF size"));
    }
    let cmf = input[8];
    let flags = input[9];
    if cmf & 15 != 8 || cmf >> 4 > 7 || !u16::from_be_bytes([cmf, flags]).is_multiple_of(31) {
        return Err(Error::Invalid("MDF zlib header"));
    }
    if flags & 32 != 0 {
        return Err(Error::Unsupported("MDF preset dictionary"));
    }
    let mut decoder = Decompress::new(true);
    let payload = &input[8..];
    let mut out = Vec::new();
    // Grow only as the stream actually emits bytes, including for truncated input.
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let (start, written) = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(
                &payload[start as usize..],
                &mut chunk,
                FlushDecompress::None,
            )
            .map_err(|_| Error::Invalid("MDF zlib stream"))?;
        if decoder.total_out() > expected as u64 {
            return Err(Error::Invalid("MDF expansion length"));
        }
        let count = (decoder.total_out() - written) as usize;
        out.try_reserve(count)
            .map_err(|_| Error::Limit("MDF output"))?;
        out.extend_from_slice(&chunk[..count]);
        if status == Status::StreamEnd {
            if out.len() != expected || decoder.total_in() as usize != payload.len() {
                return Err(Error::Invalid("MDF length or trailing bytes"));
            }
            return Ok(out);
        }
        if decoder.total_in() == start && count == 0 {
            return Err(Error::Invalid("truncated MDF stream"));
        }
    }
}

pub fn parse_psb_document(bytes: &[u8], options: &ParseOptions) -> Result<Document> {
    Ok(read_document(bytes, options, false, None)?.0)
}
/// A caller can supply the same stateful filter as its archive writer.
/// Only the private copy is mutable. Filter errors discard the whole document.
pub fn parse_with_filter(
    bytes: &[u8],
    options: &ParseOptions,
    filter: &mut dyn FnMut(&mut [u8]) -> Result<()>,
) -> Result<Document> {
    Ok(read_document(bytes, options, false, Some(filter))?.0)
}
type Filter<'a> = dyn FnMut(&mut [u8]) -> Result<()> + 'a;
pub(crate) fn read_document(
    bytes: &[u8],
    options: &ParseOptions,
    legacy: bool,
    mut filter: Option<&mut Filter<'_>>,
) -> Result<(Document, String)> {
    let limits = options.limits;
    if bytes.len() > limits.max_file_bytes {
        return Err(Error::Limit("PSB input"));
    }
    let mut data = if bytes.starts_with(b"mdf\0") {
        if !options.accept_mdf {
            return Err(Error::Unsupported("MDF input disabled"));
        }
        Cow::Owned(inflate_mdf(bytes, limits.max_file_bytes)?)
    } else {
        Cow::Borrowed(bytes)
    };
    if data.len() < 8 || !data.starts_with(b"PSB\0") {
        return Err(Error::Invalid("PSB signature"));
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    let header = match version {
        2 => 40,
        3 => 44,
        4 => 56,
        _ => return Err(Error::Unsupported("PSB version")),
    };
    if data.len() < header {
        return Err(Error::Invalid("truncated PSB header"));
    }
    let has_filter = filter.is_some() || options.crypt_seed.is_some();
    let flags = if version == 2 {
        if has_filter {
            2
        } else {
            0
        }
    } else {
        u16::from_le_bytes([data[6], data[7]])
    };
    if flags & !3 != 0 {
        return Err(Error::Unsupported("PSB flags"));
    }
    if flags != 0 && !has_filter {
        return Err(Error::Unsupported("PSB needs a structure filter"));
    }
    // Preserve stream state across the distinct header and body regions.
    let mut words = [
        123456789u32,
        362436069,
        521288629,
        options.crypt_seed.unwrap_or_default(),
    ];
    let mut remainder = 0u32;
    let mut apply = |region: &mut [u8]| -> Result<()> {
        if let Some(f) = &mut filter {
            return f(region);
        }
        for byte in region {
            if remainder == 0 {
                let t = words[0] ^ (words[0] << 11);
                let next = words[3] ^ (words[3] >> 19) ^ t ^ (t >> 8);
                words = [words[1], words[2], words[3], next];
                remainder = next;
            }
            *byte ^= remainder as u8;
            remainder >>= 8;
        }
        Ok(())
    };
    // The offsets live in a tiny header. Keep it separate so changing
    // structural bytes never requires cloning the borrowed texture payload.
    let mut head = [0_u8; 56];
    head[..header].copy_from_slice(&data[..header]);
    let head = &mut head[..header];
    if flags & 1 != 0 {
        apply(&mut head[8..44])?;
        if version == 4 {
            apply(&mut head[44..56])?;
        }
    }
    if version >= 3 {
        let (mut a, mut b) = (1usize, 0usize);
        for byte in head[8..40].iter().chain(head[44..].iter()) {
            a += usize::from(*byte);
            b += a;
        }
        if word(head, 40)? != ((b % 65521) << 16 | (a % 65521)) {
            return Err(Error::Invalid("PSB header Adler-32"));
        }
    }
    let body = word(head, 8)?;
    if body != 0 && !(header..=data.len()).contains(&body) {
        return Err(Error::Invalid("PSB body start"));
    }
    let mut prefix = Vec::new();
    if flags & 2 != 0 {
        let end = word(head, if version == 4 { 44 } else { 24 })?;
        if !(body..=data.len()).contains(&end) {
            return Err(Error::Invalid("PSB body end"));
        }
        if body != 0 || version == 2 {
            // MDF already owns its storage. Plain PSBs borrow their input for
            // this call only. The section table always has a boundary at end.
            let target = match &mut data {
                Cow::Owned(bytes) => &mut bytes[..end],
                Cow::Borrowed(bytes) => {
                    prefix.extend_from_slice(&bytes[..end]);
                    prefix.as_mut_slice()
                }
            };
            apply(&mut target[body..])?;
        }
    }
    Reader::new(&data, limits).read(head, &prefix, legacy)
}

fn charge(left: &mut usize, used: usize, reason: &'static str) -> Result<()> {
    *left = left.checked_sub(used).ok_or(Error::Limit(reason))?;
    Ok(())
}
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}
#[derive(Clone, Copy)]
struct Table {
    start: usize,
    count: usize,
    width: usize,
}
impl Table {
    fn end(self) -> usize {
        self.start + self.count * self.width
    }
    fn at(self, data: &[u8], i: usize) -> Result<usize> {
        if i >= self.count {
            return Err(Error::Invalid("PSB table index"));
        }
        let n = read_number(data, self.start + i * self.width, self.width, self.end())?;
        usize::try_from(n).map_err(|_| Error::Invalid("PSB table element"))
    }
}
fn read_number(data: &[u8], pos: usize, width: usize, end: usize) -> Result<u64> {
    if pos > end || width > end - pos {
        return Err(Error::Invalid("truncated PSB scalar"));
    }
    let bytes = &data[pos..pos + width];
    // One-, two- and three-byte table offsets dominate PSB object walks.
    Ok(match bytes {
        [a] => *a as u64,
        [a, b] => u16::from_le_bytes([*a, *b]) as u64,
        [a, b, c] => u32::from_le_bytes([*a, *b, *c, 0]) as u64,
        [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]) as u64,
        _ => {
            let mut padded = [0; 8];
            padded[..width].copy_from_slice(bytes);
            u64::from_le_bytes(padded)
        }
    })
}
fn packed(data: &[u8], mut pos: usize, end: usize) -> Result<Table> {
    let count_tag = read_number(data, pos, 1, end)?;
    if !(13..=20).contains(&count_tag) {
        return Err(Error::Invalid("packed PSB count"));
    }
    let count_bytes = count_tag as usize - 12;
    pos += 1;
    let count = read_number(data, pos, count_bytes, end)?;
    if count > 1 << 20 {
        return Err(Error::Limit("packed PSB table"));
    }
    pos += count_bytes;
    let tag = read_number(data, pos, 1, end)?;
    if !(12..=20).contains(&tag) || (tag == 12 && count != 0) {
        return Err(Error::Invalid("packed PSB element type"));
    }
    let table = Table {
        start: pos + 1,
        width: tag as usize - 12,
        count: count as usize,
    };
    if table.end() > end {
        return Err(Error::Invalid("truncated packed PSB table"));
    }
    Ok(table)
}
struct Reader<'a> {
    data: &'a [u8],
    limits: Limits,
    text_left: usize,
    chunks_left: usize,
    nodes_left: usize,
    names: Vec<String>,
    strings: Vec<&'a str>,
    doc: Document,
}
impl<'a> Reader<'a> {
    fn new(data: &'a [u8], limits: Limits) -> Self {
        Self {
            data,
            limits,
            text_left: limits.max_text_bytes,
            chunks_left: limits.max_chunk_bytes,
            nodes_left: limits.max_values,
            names: vec![],
            strings: vec![],
            doc: Document::default(),
        }
    }
    fn read(mut self, head: &[u8], prefix: &'a [u8], legacy: bool) -> Result<(Document, String)> {
        let header = head.len();
        let mut offsets = [self.data.len(); 10];
        for (i, field) in [12, 16, 20, 24, 28, 32, 36, 44, 48, 52]
            .into_iter()
            .enumerate()
        {
            if field >= header {
                break;
            }
            offsets[i] = word(head, field)?;
            if !(header..=self.data.len()).contains(&offsets[i]) {
                return Err(Error::Invalid("PSB section offset"));
            }
        }
        // Equal offsets are legal when a section has no payload.
        let span = |i: usize| Span {
            start: offsets[i],
            end: offsets
                .iter()
                .copied()
                .filter(|v| *v > offsets[i])
                .min()
                .unwrap_or(self.data.len()),
        };
        let sections: [Span; 10] = std::array::from_fn(span);
        // Keep absolute offsets, including when the pools are not in file
        // order. A section can never cross the boundary at offsets[3 or 7].
        let input = self.data;
        let source = |i: usize| {
            if sections[i].end <= prefix.len() {
                prefix
            } else {
                input
            }
        };
        self.data = source(0);
        self.names(sections[0])?;
        self.data = source(1);
        self.strings(sections[1], sections[2], source(2))?;
        if header == 56 {
            self.doc.extra_chunks =
                self.chunks(&sections[7..10], [source(7), source(8), source(9)])?;
        }
        self.doc.chunks = self.chunks(&sections[3..6], [source(3), source(4), source(5)])?;
        self.data = source(6);
        charge(&mut self.nodes_left, 1, "PSB nodes")?;
        self.doc.root = self.node(sections[6], 0)?;
        let mut first = String::new();
        if legacy
            && self
                .doc
                .root
                .field("source")
                .object()
                .values()
                .any(|v| matches!(v.field("texture").field("type"), Value::Int(_)))
        {
            if let Some(s) = self.strings.first() {
                charge(&mut self.text_left, s.len(), "PSB type text")?;
                first.push_str(s);
            }
        }
        let unit = std::mem::size_of::<Value>()
            + std::mem::size_of::<String>()
            + 4 * std::mem::size_of::<usize>();
        let text = (self.limits.max_text_bytes - self.text_left)
            .checked_mul(2)
            .ok_or(Error::Limit("PSB text"))?;
        self.doc.structure_bytes = (self.limits.max_values - self.nodes_left)
            .checked_mul(unit)
            .and_then(|n| n.checked_add(text))
            .ok_or(Error::Limit("PSB structure"))?;
        Ok((self.doc, first))
    }
    fn names(&mut self, span: Span) -> Result<()> {
        let bytes = self.data;
        let bases = packed(bytes, span.start, span.end)?;
        let parents = packed(bytes, bases.end(), span.end)?;
        let terminals = packed(bytes, parents.end(), span.end)?;
        self.names.reserve(terminals.count);
        for i in 0..terminals.count {
            let terminal = terminals.at(bytes, i)?;
            let mut current = parents.at(bytes, terminal)?;
            if bases.at(bytes, current)? != terminal {
                return Err(Error::Invalid("PSB terminal"));
            }
            let mut key = Vec::new();
            while current != 0 {
                if key.len() == 4096 {
                    return Err(Error::Limit("PSB key length or cycle"));
                }
                let parent = parents.at(bytes, current)?;
                let delta = current.saturating_sub(bases.at(bytes, parent)?);
                if !(1..=255).contains(&delta) {
                    return Err(Error::Invalid("PSB trie edge"));
                }
                key.push(delta as u8);
                current = parent;
            }
            charge(&mut self.text_left, key.len(), "PSB names")?;
            key.reverse();
            self.names
                .push(String::from_utf8(key).map_err(|_| Error::Invalid("PSB key UTF-8"))?);
        }
        Ok(())
    }
    fn strings(&mut self, index: Span, pool: Span, source: &'a [u8]) -> Result<()> {
        let table = packed(self.data, index.start, index.end)?;
        self.strings.reserve(table.count);
        for i in 0..table.count {
            let off = table.at(self.data, i)?;
            if off >= pool.end - pool.start {
                return Err(Error::Invalid("PSB text offset"));
            }
            let s = &source[pool.start + off..pool.end];
            let n = s
                .iter()
                .take((1 << 20) + 1)
                .position(|c| *c == 0)
                .ok_or(Error::Invalid("PSB string terminator or length"))?;
            charge(&mut self.text_left, n, "PSB text table")?;
            self.strings
                .push(std::str::from_utf8(&s[..n]).map_err(|_| Error::Invalid("PSB text UTF-8"))?);
        }
        Ok(())
    }
    fn chunks(
        &mut self,
        sections: &[Span],
        [offsets, sizes, bytes]: [&[u8]; 3],
    ) -> Result<Vec<Vec<u8>>> {
        let [index, size, pool] = [sections[0], sections[1], sections[2]];
        let a = packed(offsets, index.start, index.end)?;
        let b = packed(sizes, size.start, size.end)?;
        if a.count != b.count {
            return Err(Error::Invalid("PSB chunk table size"));
        }
        let mut out = Vec::with_capacity(a.count);
        for i in 0..a.count {
            let (off, len) = (a.at(offsets, i)?, b.at(sizes, i)?);
            if off > pool.end - pool.start || len > pool.end - pool.start - off {
                return Err(Error::Invalid("PSB chunk offset"));
            }
            charge(&mut self.chunks_left, len, "PSB chunk bytes")?;
            out.push(bytes[pool.start + off..pool.start + off + len].to_vec());
        }
        Ok(out)
    }
    fn node(&mut self, s: Span, depth: usize) -> Result<Value> {
        if depth > self.limits.max_depth.min(128) {
            return Err(Error::Limit("PSB nesting"));
        }
        let tag = read_number(self.data, s.start, 1, s.end)? as usize;
        let pos = s.start + 1;
        let n = |w| read_number(self.data, pos, w, s.end);
        Ok(match tag {
            1 => Value::Null,
            2 | 3 => Value::Bool(tag == 2),
            4 => Value::Int(0),
            5..=12 => {
                let width = tag - 4;
                let shift = 64 - width * 8;
                Value::Int(((n(width)? << shift) as i64) >> shift)
            }
            0x15..=0x18 => {
                let text = self
                    .strings
                    .get(n(tag - 0x14)? as usize)
                    .ok_or(Error::Invalid("PSB text reference"))?;
                charge(&mut self.text_left, text.len(), "PSB expanded text")?;
                Value::String((*text).to_owned())
            }
            0x19..=0x1c | 0x22..=0x25 => {
                let extra = tag >= 0x22;
                let i = n(tag - if extra { 0x21 } else { 0x18 })? as usize;
                let chunks = if extra {
                    &self.doc.extra_chunks
                } else {
                    &self.doc.chunks
                };
                if i >= chunks.len() {
                    return Err(Error::Invalid("PSB chunk reference"));
                }
                if extra {
                    Value::ExtraChunk(i as u32)
                } else {
                    Value::Chunk(i as u32)
                }
            }
            0x1d => Value::Real(0.),
            0x1e => Value::Real(f32::from_bits(n(4)? as u32) as f64),
            0x1f => Value::Real(f64::from_bits(n(8)?)),
            0x20 | 0x21 => return self.children(tag == 0x21, pos, s.end, depth),
            _ => return Err(Error::Unsupported("PSB type tag")),
        })
    }
    fn children(&mut self, mapping: bool, pos: usize, end: usize, depth: usize) -> Result<Value> {
        let names = packed(self.data, pos, end)?;
        let table = if mapping {
            packed(self.data, names.end(), end)?
        } else {
            names
        };
        if table.count != names.count {
            return Err(Error::Invalid("PSB key count"));
        }
        charge(&mut self.nodes_left, table.count, "PSB expanded nodes")?;
        let base = table.end();
        // Most nodes contain a handful of children. Retain exact span
        // bounds for aliases and non-monotonic offsets as well.
        let mut small = [0usize; 16];
        let mut large;
        let starts = if table.count <= small.len() {
            &mut small[..table.count]
        } else {
            large = vec![0usize; table.count];
            large.as_mut_slice()
        };
        let mut ordered = true;
        let mut before = 0;
        for (i, start) in starts.iter_mut().enumerate() {
            let off = table.at(self.data, i)?;
            if off >= end - base {
                return Err(Error::Invalid("PSB child offset"));
            }
            *start = base + off;
            ordered &= *start >= before;
            before = *start;
        }
        if !ordered {
            starts.sort_unstable();
        }
        let mut map = Object::new();
        let mut array = Vec::with_capacity(if mapping { 0 } else { table.count });
        let mut cursor = 0;
        for i in 0..table.count {
            let start = if ordered {
                starts[i]
            } else {
                base + table.at(self.data, i)?
            };
            if ordered {
                while cursor < starts.len() && starts[cursor] <= start {
                    cursor += 1;
                }
            } else {
                cursor = starts.partition_point(|p| *p <= start);
            }
            let bounds = Span {
                start,
                end: starts.get(cursor).copied().unwrap_or(end),
            };
            if mapping {
                let key = self
                    .names
                    .get(names.at(self.data, i)?)
                    .ok_or(Error::Invalid("PSB key reference"))?;
                charge(&mut self.text_left, key.len(), "PSB expanded keys")?;
                let std::collections::btree_map::Entry::Vacant(slot) = map.entry(key.clone())
                else {
                    return Err(Error::Invalid("duplicate PSB key"));
                };
                slot.insert(self.node(bounds, depth + 1)?);
            } else {
                array.push(self.node(bounds, depth + 1)?);
            }
        }
        Ok(if mapping {
            Value::Object(map)
        } else {
            Value::Array(array)
        })
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use flate2::{write::ZlibEncoder, Compression};
use std::io::Write;

fn table(values: &[u8]) -> Vec<u8> {
    let mut bytes = vec![13, values.len() as u8, 13];
    bytes.extend_from_slice(values);
    bytes
}
fn psb(version: u8, root: &[u8]) -> Vec<u8> {
    let header = match version {
        2 => 40,
        3 => 44,
        _ => 56,
    };
    let mut out = vec![0; header];
    out[..4].copy_from_slice(b"PSB\0");
    out[4] = version;
    let mark = |v: &mut Vec<u8>, i: usize| {
        let n = v.len() as u32;
        v[i..i + 4].copy_from_slice(&n.to_le_bytes());
    };
    mark(&mut out, 8);
    mark(&mut out, 12);
    // A three-table trie containing one terminal for the ASCII key "a".
    let mut bases = vec![0u8; 98];
    let mut parents = vec![0u8; 98];
    bases[97] = 1;
    parents[1] = 97;
    out.extend(table(&bases));
    out.extend(table(&parents));
    out.extend(table(&[1]));
    mark(&mut out, 36);
    out.extend_from_slice(root);
    mark(&mut out, 16);
    out.extend(table(&[0]));
    mark(&mut out, 20);
    out.extend_from_slice(b"value\0");
    if version == 4 {
        mark(&mut out, 44);
        out.extend(table(&[0]));
        mark(&mut out, 48);
        out.extend(table(&[3]));
        mark(&mut out, 52);
        out.extend([3, 2, 1]);
    }
    mark(&mut out, 24);
    out.extend(table(&[0]));
    mark(&mut out, 28);
    out.extend(table(&[2]));
    mark(&mut out, 32);
    out.extend([7, 8]);
    if version >= 3 {
        let mut a = 1u32;
        let mut b = 0u32;
        for &c in out[8..40].iter().chain(&out[44..header]) {
            a += c as u32;
            b += a;
        }
        let sum = ((b % 65521) << 16) | (a % 65521);
        out[40..44].copy_from_slice(&sum.to_le_bytes());
    }
    out
}
#[test]
fn wire_versions_names_and_aliases() -> Result<()> {
    let opts = ParseOptions::default();
    let mut root = vec![0x21];
    root.extend(table(&[0]));
    root.extend(table(&[0]));
    root.extend([0x15, 0]);
    for version in 2..=4 {
        let input = psb(version, &root);
        let doc = parse_psb_document(&input, &opts)?;
        assert_eq!(doc.root.field("a"), &text("value"));
        assert_eq!(doc.chunks, vec![vec![7, 8]]);
        assert_eq!(doc.extra_chunks.len(), usize::from(version == 4));
        if version == 4 {
            assert_eq!(doc.extra_chunks[0], vec![3, 2, 1]);
        }
        assert!(doc.structure_bytes > 0);
    }
    let mut root = vec![0x20];
    root.extend(table(&[2, 0, 2, 4, 6]));
    root.extend([5, 0xfe, 0x19, 0, 0x22, 0, 2]);
    let input = psb(4, &root);
    let doc = parse_psb_document(&input, &opts)?;
    assert_eq!(
        doc.root,
        list([
            V::Chunk(0),
            V::Int(-2),
            V::Chunk(0),
            V::ExtraChunk(0),
            V::Bool(true)
        ])
    );
    let mut tiny = opts;
    tiny.limits.max_values = 5;
    assert!(matches!(
        parse_psb_document(&input, &tiny),
        Err(Error::Limit(_))
    ));
    tiny = opts;
    tiny.limits.max_chunk_bytes = 4;
    assert!(matches!(
        parse_psb_document(&input, &tiny),
        Err(Error::Limit(_))
    ));
    Ok(())
}
#[test]
fn parser_checks_container_boundaries_and_resource_references() {
    let opts = ParseOptions::default();
    for root in [
        vec![0x22, 1],
        vec![0x19, 7],
        vec![0x15, 11],
        vec![0x20, 13, 2, 13, 0, 1, 5, 4],
        vec![0x21, 13, 2, 13, 0, 0, 13, 2, 13, 0, 1, 4, 4],
        vec![0x0c, 1],
    ] {
        assert!(parse_psb_document(&psb(4, &root), &opts).is_err());
    }
    let mut input = psb(3, &[1]);
    input[40] ^= 1;
    assert!(parse_psb_document(&input, &opts).is_err());
    let mut input = psb(4, &[1]);
    input[6] = 1;
    let mut sizes = vec![];
    let copy = input.clone();
    let doc = parse_with_filter(&input, &opts, &mut |data| {
        sizes.push(data.len());
        Ok(())
    })
    .unwrap();
    assert!(doc.root.is_null());
    assert_eq!(sizes, [36, 12]);
    assert_eq!(input, copy);
    assert!(
        parse_with_filter(&input, &opts, &mut |_| Err(Error::Invalid(
            "filter rejected"
        )))
        .is_err()
    );
}
#[test]
fn mdf_length_trailer_and_checksum() -> Result<()> {
    let raw = psb(3, &[5, 0xff]);
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
    zlib.write_all(&raw).unwrap();
    let mut encoded = b"mdf\0".to_vec();
    encoded.extend((raw.len() as u32).to_le_bytes());
    encoded.extend(zlib.finish().unwrap());
    let opts = ParseOptions::default();
    assert_eq!(parse_psb_document(&encoded, &opts)?.root, V::Int(-1));
    let mut disabled = opts;
    disabled.accept_mdf = false;
    assert!(matches!(
        parse_psb_document(&encoded, &disabled),
        Err(Error::Unsupported(_))
    ));
    encoded.push(0);
    assert!(parse_psb_document(&encoded, &opts).is_err());
    encoded.pop();
    encoded[4] ^= 1;
    assert!(parse_psb_document(&encoded, &opts).is_err());
    encoded[4] ^= 1;
    *encoded.last_mut().unwrap() ^= 1;
    assert!(parse_psb_document(&encoded, &opts).is_err());
    Ok(())
}
#[test]
fn bc3_endpoints_alpha_and_odd_dimensions() -> Result<()> {
    let mut block = [0u8; 16];
    block[0] = 11;
    block[1] = 16;
    block[2] = 6 | (7 << 3);
    block[8..10].copy_from_slice(&0x001fu16.to_le_bytes());
    block[10..12].copy_from_slice(&0xf800u16.to_le_bytes());
    block[12] = 2 | (3 << 2);
    let pixels = decode_psb_bc3(2, 1, &block)?;
    assert_eq!(pixels, [85, 0, 170, 0, 170, 0, 85, 255]);
    block[0] = 255;
    block[1] = 0;
    block[2] = 2;
    assert_eq!(decode_bc3_block(&block)[0][3], 218);
    assert_eq!(decode_psb_bc3(5, 3, &[block, block].concat())?.len(), 60);
    assert!(decode_psb_bc3(4, 5, &block).is_err());
    assert!(decode_psb_bc3(u32::MAX, 1, &[]).is_err());
    Ok(())
}
#[test]
fn raw_layouts_and_split_alpha() -> Result<()> {
    assert_eq!(
        decode_psb_texture(1, 1, "RGBA8", "win", &[1, 2, 3, 4])?,
        [3, 2, 1, 4]
    );
    assert_eq!(
        decode_psb_texture(1, 1, "RGBX8", "and", &[1, 2, 3, 4])?,
        [1, 2, 3, 4]
    );
    assert_eq!(
        decode_psb_texture(1, 1, "L8", "ios", &[11])?,
        [11, 11, 11, 255]
    );
    assert_eq!(
        decode_psb_texture(1, 1, "A8", "ems", &[211])?,
        [0, 0, 0, 211]
    );
    assert_eq!(
        decode_psb_texture(1, 1, "RGBA5650", "common", &[0, 248])?,
        [255, 0, 0, 255]
    );
    assert_eq!(
        decode_psb_texture(1, 1, "RGBA5551", "nx", &[0, 4])?,
        [0, 0, 0, 255]
    );
    assert_eq!(
        decode_psb_texture(1, 1, "RGBA4444", "common", &[0x34, 0x12])?,
        [17, 34, 51, 68]
    );
    assert!(decode_psb_texture(1, 1, "A8", "unknown", &[0]).is_err());
    let mut split = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    convert_psb_ast_rgba8(3, 1, &mut split)?;
    assert_eq!(split, [0, 1, 2, 5, 4, 5, 6, 7, 8, 9, 10, 11]);
    Ok(())
}
#[test]
fn model_archive_roles_and_shared_texture() -> Result<()> {
    let desc = obj([
        (
            "texture",
            obj([
                ("width", V::Int(1)),
                ("height", V::Int(1)),
                ("type", V::Int(7)),
                ("pixel", V::Chunk(0)),
            ]),
        ),
        ("icon", obj([])),
    ]);
    let doc = Document {
        root: obj([("source", obj([("a", desc.clone()), ("b", desc)]))]),
        chunks: vec![vec![0; 16]],
        ..Document::default()
    };
    assert!(Model::from_document(
        doc.clone(),
        AtlasStorage::Decoded,
        ArchiveRole::Standalone,
        8,
        "DXT5"
    )
    .is_err());
    assert!(Model::from_document(
        doc.clone(),
        AtlasStorage::RetainBc3,
        ArchiveRole::Library,
        7,
        "DXT5"
    )
    .is_err());
    let m = Model::from_document(
        doc,
        AtlasStorage::RetainBc3,
        ArchiveRole::Library,
        8,
        "DXT5",
    )?;
    for atlas in m.sources.values() {
        assert_eq!(atlas.texture.bc3.len(), 16);
        assert!(atlas.texture.rgba.is_empty());
        assert_eq!(atlas.texture.rgba_bytes()?, 4);
    }
    Ok(())
}
#[test]
fn legacy_save_wire_and_rejections() -> Result<()> {
    let mut wire = b"SERICAP1".to_vec();
    wire.extend([8, 1, 0, 0, 0, 1, 0, 0, 0, b'x', 7, 3, 0, 0, 0, 0, 1, 1, 2]);
    wire.extend((-42i64).to_le_bytes());
    let sample = obj([("x", list([V::Null, V::Bool(true), V::Int(-42)]))]);
    assert_eq!(encode_state(&sample)?, wire);
    assert_eq!(decode_state(&wire)?, sample);
    for i in 0..wire.len() {
        assert!(decode_state(&wire[..i]).is_err());
    }
    wire.push(0);
    assert!(decode_state(&wire).is_err());
    assert!(encode_state(&V::Real(f64::INFINITY)).is_err());
    assert!(encode_state(&V::Chunk(0)).is_err());
    assert!(decode_state(b"SERICAP1\x07\x00\x00\x01\x00").is_err());
    Ok(())
}

#[test]
fn separate_header_body_and_chunk_storage_are_lossless() -> Result<()> {
    let options = ParseOptions::default();
    for version in [2, 3, 4] {
        let root = [0x20, 13, 4, 13, 2, 0, 4, 2, 0x15, 0, 0x19, 0, 2];
        let plain = psb(version, &root);
        let expected = parse_psb_document(&plain, &options)?;
        let mut encoded = plain.clone();
        let begin = u32::from_le_bytes(encoded[8..12].try_into().unwrap()) as usize;
        let off = if version == 4 { 44 } else { 24 };
        let end = u32::from_le_bytes(encoded[off..off + 4].try_into().unwrap()) as usize;
        // A reversible test filter touches only the requested structural spans.
        encoded[begin..end].iter_mut().for_each(|x| *x = !*x);
        if version >= 3 {
            encoded[6] = 3;
            encoded[8..begin].iter_mut().for_each(|x| *x = !*x);
        }
        let snapshot = encoded.clone();
        let mut sizes = Vec::new();
        let mut invert = |b: &mut [u8]| {
            sizes.push(b.len());
            b.iter_mut().for_each(|x| *x = !*x);
            Ok(())
        };
        let actual = parse_with_filter(&encoded, &options, &mut invert)?;
        assert_eq!(expected.root, actual.root);
        assert_eq!(expected.extra_chunks, actual.extra_chunks);
        assert_eq!(expected.chunks, actual.chunks);
        assert_eq!(expected.structure_bytes, actual.structure_bytes);
        assert_eq!(snapshot, encoded);
        let mut buf = ZlibEncoder::new(Vec::new(), Compression::fast());
        buf.write_all(&encoded).unwrap();
        let mut input = b"mdf\0".to_vec();
        input.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
        input.extend(buf.finish().unwrap());
        let owned = parse_with_filter(&input, &options, &mut invert)?;
        assert_eq!(actual.root, owned.root);
        assert_eq!(actual.chunks, owned.chunks);
        assert_eq!(actual.extra_chunks, owned.extra_chunks);
        assert_eq!(sizes.last(), Some(&(end - begin)));
    }
    Ok(())
}

#[test]
fn long_child_index_preserves_aliases_order_and_limits() -> Result<()> {
    let mut node = vec![0x20];
    let shuffled = [1, 0, 0, 0, 1, 2, 2, 1, 1, 0, 0, 1, 2, 2, 1, 2, 0, 2];
    node.extend(table(&shuffled));
    node.extend([1, 2, 3]);
    let input = psb(3, &node);
    let opts = ParseOptions::default();
    let doc = parse_psb_document(&input, &opts)?;
    let v = [V::Null, V::Bool(true), V::Bool(false)];
    for (i, value) in doc.root.as_array()?.iter().enumerate() {
        assert_eq!(*value, v[shuffled[i] as usize]);
    }
    let mut tiny = opts;
    tiny.limits.max_values = shuffled.len();
    assert!(matches!(
        parse_psb_document(&input, &tiny),
        Err(Error::Limit(_))
    ));
    Ok(())
}

#[test]
fn atlas_rows_are_exact_for_repeated_tiles_and_partial_edges() -> Result<()> {
    let samples = [
        [0; 16],
        [255; 16],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 248, 2, 0, 0, 0, 0, 0],
        [
            221, 11, 24, 201, 99, 1, 6, 8, 34, 90, 1, 200, 55, 89, 90, 87,
        ],
        [3, 198, 14, 193, 3, 9, 4, 1, 79, 9, 101, 88, 101, 81, 0, 255],
    ];
    for width in 1usize..=21 {
        for height in 1usize..=15 {
            let stride = width.div_ceil(4);
            let blocks: Vec<_> = (0..stride * height.div_ceil(4))
                .map(|i| samples[(i / 2 + width + height) % samples.len()])
                .collect();
            let rgba = decode_psb_bc3(width as u32, height as u32, blocks.as_flattened())?;
            for (index, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (index % width, index / width);
                let tile = decode_bc3_block(&blocks[(y / 4) * stride + x / 4]);
                assert_eq!(*pixel, tile[(y % 4) * 4 + x % 4]);
            }
        }
    }
    Ok(())
}

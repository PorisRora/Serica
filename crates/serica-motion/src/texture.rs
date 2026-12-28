// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{Error, Result, Texture};

pub(crate) const MAX_DIMENSION: u32 = 8192;
pub(crate) fn rgba_size(width: u32, height: u32) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(Error::Invalid("empty PSB texture"));
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION || width * height > (16 << 20) {
        return Err(Error::Limit("PSB texture size"));
    }
    Ok(width as usize * height as usize * 4)
}
pub(crate) fn bc3_size(width: u32, height: u32) -> usize {
    width.div_ceil(4) as usize * height.div_ceil(4) as usize * 16
}
pub fn psb_texture_rgba_bytes(texture: &Texture) -> Result<usize> {
    let size = rgba_size(texture.width, texture.height)?;
    let valid = if texture.bc3.is_empty() {
        texture.rgba.len() == size
    } else {
        texture.rgba.is_empty()
            && texture.kind == "DXT5"
            && texture.bc3.len() == bc3_size(texture.width, texture.height)
    };
    if !valid {
        return Err(Error::Invalid("PSB texture storage"));
    }
    Ok(size)
}

fn rgb565(v: u16) -> [u8; 4] {
    let (r, g, b) = ((v >> 11) as u8, ((v >> 5) & 63) as u8, (v & 31) as u8);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255]
}
/// Decode one DXT5 block without allocating. Coordinates run left to right,
/// top to bottom. The color portion always has four opaque endpoints.
pub fn decode_bc3_block(block: &[u8; 16]) -> [[u8; 4]; 16] {
    let mut alpha = [0u8; 8];
    alpha[0] = block[0];
    alpha[1] = block[1];
    let steps: u16 = if alpha[0] > alpha[1] {
        7
    } else {
        alpha[7] = 255;
        5
    };
    for i in 1..steps {
        alpha[i as usize + 1] =
            (((steps - i) * alpha[0] as u16 + i * alpha[1] as u16) / steps) as u8;
    }
    let colors = [
        rgb565(u16::from_le_bytes([block[8], block[9]])),
        rgb565(u16::from_le_bytes([block[10], block[11]])),
    ];
    let mut palette = [colors[0], colors[1], [0; 4], [0; 4]];
    for i in 0..3 {
        let (a, b) = (colors[0][i] as u16, colors[1][i] as u16);
        palette[2][i] = ((2 * a + b) / 3) as u8;
        palette[3][i] = ((a + 2 * b) / 3) as u8;
    }
    let mut indices = u64::from_le_bytes([
        block[2], block[3], block[4], block[5], block[6], block[7], 0, 0,
    ]);
    std::array::from_fn(|i| {
        let mut color = palette[((block[12 + i / 4] >> ((i % 4) * 2)) & 3) as usize];
        color[3] = alpha[(indices & 7) as usize];
        indices >>= 3;
        color
    })
}
pub fn decode_psb_bc3(width: u32, height: u32, blocks: &[u8]) -> Result<Vec<u8>> {
    let size = rgba_size(width, height)?;
    if blocks.len() != bc3_size(width, height) {
        return Err(Error::Invalid("BC3 length"));
    }
    let mut out = vec![0; size];
    let width = width as usize;
    let rows = blocks.as_chunks::<16>().0.chunks(width.div_ceil(4));
    let pixels = out.as_chunks_mut::<4>().0;
    // Repeated 16-byte blocks in transparent margins decode identically,
    // including RGB under zero alpha. Never discard those colors.
    let mut last = None;
    let mut tile = [[0u8; 4]; 16];
    for (band, codes) in pixels.chunks_mut(4 * width).zip(rows) {
        for (i, code) in codes.iter().enumerate() {
            if last != Some(code) {
                tile = decode_bc3_block(code);
                last = Some(code);
            }
            let x = i * 4;
            if x + 4 <= width && band.len() == width * 4 {
                band[x..x + 4].copy_from_slice(&tile[..4]);
                band[width + x..width + x + 4].copy_from_slice(&tile[4..8]);
                band[2 * width + x..2 * width + x + 4].copy_from_slice(&tile[8..12]);
                band[3 * width + x..3 * width + x + 4].copy_from_slice(&tile[12..]);
            } else {
                let count = (width - x).min(4);
                for (dst, src) in band.chunks_exact_mut(width).zip(tile.as_chunks::<4>().0) {
                    dst[x..x + count].copy_from_slice(&src[..count]);
                }
            }
        }
    }
    Ok(out)
}
pub fn convert_psb_ast_rgba8(width: u32, height: u32, rgba: &mut [u8]) -> Result<()> {
    if rgba.len() != rgba_size(width, height)? {
        return Err(Error::Invalid("split alpha length"));
    }
    let half = width as usize / 2;
    for row in rgba.chunks_exact_mut(width as usize * 4) {
        for x in 0..half {
            row[4 * x + 3] = row[4 * (x + half) + 1];
        }
    }
    Ok(())
}

fn exchange(word: u16, mask: u16, distance: u32) -> u16 {
    let delta = (word ^ (word >> distance)) & mask;
    word ^ delta ^ (delta << distance)
}
fn unorm(value: u16, max: u16) -> u8 {
    ((value * 255 + max / 2) / max) as u8
}

pub(crate) fn swap_red_blue(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

pub fn decode_psb_texture(
    width: u32,
    height: u32,
    kind: &str,
    spec: &str,
    bytes: &[u8],
) -> Result<Vec<u8>> {
    if kind == "DXT5" {
        return decode_psb_bc3(width, height, bytes);
    }
    let win = match spec {
        "win" | "nx" => true,
        "common" | "and" | "ios" | "osx" | "ems" => false,
        _ => return Err(Error::Unsupported("PSB texture platform")),
    };
    let size = rgba_size(width, height)?;
    match kind {
        "RGBA8" | "RGBX8" => {
            if bytes.len() != size {
                return Err(Error::Invalid("PSB RGBA length"));
            }
            let mut pixels = bytes.to_vec();
            if win {
                swap_red_blue(&mut pixels);
            }
            Ok(pixels)
        }
        "A8" | "L8" => {
            if bytes.len() != size / 4 {
                return Err(Error::Invalid("PSB single-channel length"));
            }
            let mut out = Vec::with_capacity(size);
            for &c in bytes {
                out.extend(if kind == "A8" {
                    [0, 0, 0, c]
                } else {
                    [c, c, c, 255]
                });
            }
            Ok(out)
        }
        "RGBA5650" | "RGBA5551" | "RGBA4444" => {
            if bytes.len() != size / 2 {
                return Err(Error::Invalid("packed PSB texture length"));
            }
            let mut out = Vec::with_capacity(size);
            for &raw in bytes.as_chunks::<2>().0 {
                let v = u16::from_le_bytes(raw);
                let pixel = match kind {
                    "RGBA5650" => {
                        let p = if win { exchange(v, 31, 11) } else { v };
                        [
                            unorm(p >> 11, 31),
                            unorm((p >> 5) & 63, 63),
                            unorm(p & 31, 31),
                            255,
                        ]
                    }
                    "RGBA5551" => {
                        let p = if win { exchange(v, 31, 10) } else { v };
                        [
                            unorm(p >> 11, 31),
                            unorm((p >> 6) & 31, 31),
                            unorm((p >> 1) & 31, 31),
                            unorm(p & 1, 1),
                        ]
                    }
                    _ => {
                        let p = if win { exchange(v, 15, 8) } else { v };
                        [
                            unorm(p >> 12, 15),
                            unorm((p >> 8) & 15, 15),
                            unorm((p >> 4) & 15, 15),
                            unorm(p & 15, 15),
                        ]
                    }
                };
                out.extend(pixel);
            }
            Ok(out)
        }
        _ => Err(Error::Unsupported("PSB texture format")),
    }
}

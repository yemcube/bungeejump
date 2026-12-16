// The bungeejump icon: mark "Damped wave" (design/logo/) on a teal tile. A bungee bounce is a fading
// wave, like a spoken word: a drop, rebounds that shrink by ~0.64 each time, and the jumper at the end.
// Drawn in code so every size is crisp. Sizes up to 24 px use the small-size cut (one rebound, heavier
// stroke, bigger jumper). Shared by build.rs (the .ico in the exe) and the app (window, tray, sidebar).

const TEAL: [f32; 3] = [56.0, 214.0, 190.0];
const INK: [f32; 3] = [14.0, 21.0, 19.0];

/// One stroke element of the mark, in its 256-unit design grid.
enum El {
    Line([f32; 2], [f32; 2]),
    /// Half circle: centre, radius, true = the half below the baseline.
    Half([f32; 2], f32, bool),
}

struct Mark {
    els: &'static [El],
    stroke: f32,
    dot: ([f32; 2], f32),
    bbox: [f32; 4],
    scale: f32,
}

const FULL: Mark = Mark {
    els: &[El::Line([44.0, 40.0], [44.0, 118.0]), El::Half([84.0, 118.0], 40.0, true), El::Half([150.0, 118.0], 26.0, false), El::Half([192.0, 118.0], 16.0, true)],
    stroke: 24.0,
    dot: ([208.0, 118.0], 15.0),
    bbox: [32.0, 28.0, 223.0, 170.0],
    scale: 0.74,
};

const SMALL: Mark = Mark {
    els: &[El::Line([58.0, 46.0], [58.0, 122.0]), El::Half([104.0, 122.0], 46.0, true), El::Half([180.0, 122.0], 30.0, false)],
    stroke: 34.0,
    dot: ([210.0, 122.0], 21.0),
    bbox: [41.0, 29.0, 231.0, 185.0],
    scale: 0.86,
};

fn dist(p: [f32; 2], e: &El) -> f32 {
    let len = |x: f32, y: f32| (x * x + y * y).sqrt();
    match e {
        El::Line(a, b) => {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            len(p[0] - a[0] - t * dx, p[1] - a[1] - t * dy)
        }
        El::Half(c, r, below) => {
            let on_side = if *below { p[1] >= c[1] } else { p[1] <= c[1] };
            if on_side {
                (len(p[0] - c[0], p[1] - c[1]) - r).abs()
            } else {
                len(p[0] - c[0] + r, p[1] - c[1]).min(len(p[0] - c[0] - r, p[1] - c[1]))
            }
        }
    }
}

/// RGBA (straight alpha) of the app icon at `size` x `size` pixels.
#[allow(dead_code)]
pub fn render(size: u32) -> Vec<u8> {
    let m = if size <= 24 { &SMALL } else { &FULL };
    let s = size as f32;
    // Tile: rounded square, 6/256 margin, corner radius 60/256 (Windows 11 icon proportions).
    let (lo, hi, rad) = (6.0f32, 250.0f32, 60.0f32);
    let (mcx, mcy) = ((m.bbox[0] + m.bbox[2]) / 2.0, (m.bbox[1] + m.bbox[3]) / 2.0);
    // Optical centre: the mark sits slightly above the geometric centre.
    let (cx, cy) = (128.0, 128.0 - 256.0 * 0.03 * m.scale);
    let ss = if size <= 64 { 8 } else { 4 };
    let mut px = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for pxi in 0..size {
            let (mut tile, mut ink) = (0u32, 0u32);
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = (pxi as f32 + (sx as f32 + 0.5) / ss as f32) / s * 256.0;
                    let v = (py as f32 + (sy as f32 + 0.5) / ss as f32) / s * 256.0;
                    let qx = (u - 128.0).abs() - (128.0 - lo - rad);
                    let qy = (v - 128.0).abs() - (128.0 - (256.0 - hi) - rad);
                    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad;
                    if d > 0.0 {
                        continue;
                    }
                    tile += 1;
                    let p = [(u - cx) / m.scale + mcx, (v - cy) / m.scale + mcy];
                    let on = m.els.iter().any(|e| dist(p, e) <= m.stroke / 2.0)
                        || ((p[0] - m.dot.0[0]).powi(2) + (p[1] - m.dot.0[1]).powi(2)).sqrt() <= m.dot.1;
                    if on {
                        ink += 1;
                    }
                }
            }
            if tile == 0 {
                continue;
            }
            let k = ink as f32 / tile as f32;
            let i = ((py * size + pxi) * 4) as usize;
            for c in 0..3 {
                px[i + c] = (TEAL[c] + (INK[c] - TEAL[c]) * k).round() as u8;
            }
            px[i + 3] = (tile as f32 / (ss * ss) as f32 * 255.0).round() as u8;
        }
    }
    px
}

/// A Windows .ico with PNG-compressed images of the given sizes.
#[allow(dead_code)]
pub fn ico(sizes: &[u32]) -> Vec<u8> {
    // 256 px as PNG; smaller sizes as classic 32-bit DIBs, which every Windows API reads.
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&s| if s >= 256 { png(&render(s), s) } else { dib(&render(s), s) }).collect();
    let mut out = vec![0, 0, 1, 0];
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, p) in sizes.iter().zip(&pngs) {
        let d = if *s >= 256 { 0 } else { *s as u8 };
        out.extend([d, d, 0, 0, 1, 0, 32, 0]);
        out.extend((p.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += p.len() as u32;
    }
    for p in pngs {
        out.extend(p);
    }
    out
}

/// An icon-directory DIB entry: BITMAPINFOHEADER, BGRA rows bottom-up, empty AND mask.
fn dib(rgba: &[u8], size: u32) -> Vec<u8> {
    let mut out = vec![];
    out.extend(40u32.to_le_bytes());
    out.extend((size as i32).to_le_bytes());
    out.extend((size as i32 * 2).to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend([0u8; 24]);
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            out.extend([rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    let mask_row = size.div_ceil(32) * 4;
    out.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    out
}

/// Minimal PNG encoder (RGBA, stored deflate blocks: no compression crate needed).
#[allow(dead_code)]
pub fn png(rgba: &[u8], size: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity(rgba.len() + size as usize);
    for row in rgba.chunks(size as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    // zlib stream with stored blocks.
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        z.extend((c.len() as u16).to_le_bytes());
        z.extend((!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for &byte in &raw {
        s1 = (s1 + byte as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    z.extend(((s2 << 16) | s1).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |t: &[u8; 4], d: &[u8]| {
        out.extend((d.len() as u32).to_be_bytes());
        let mut c = t.to_vec();
        c.extend_from_slice(d);
        out.extend_from_slice(&c);
        out.extend(crc32(&c).to_be_bytes());
    };
    let mut ihdr = vec![];
    ihdr.extend(size.to_be_bytes());
    ihdr.extend(size.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

fn crc32(d: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in d {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

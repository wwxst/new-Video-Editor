//! Minimal, deterministic text rasteriser for titles.
//!
//! Titles are document content: they must appear in the preview *and* in the exported file, so
//! they cannot be drawn by the UI toolkit. This module reads TrueType fonts directly (glyf
//! outlines, quadratic Béziers, non-zero fill) and produces straight-alpha RGBA8 coverage. No
//! platform font lookup, identical pixels on every machine.
//!
//! Two fonts form the chain, matching the UI's own fallback: the bundled CJK subset (Arcline CJK,
//! which carries only the demo's Chinese characters and punctuation) and the same Latin face egui
//! uses for UI text. A character is taken from the first font that has a glyph for it.
//!
//! Supported: `cmap` formats 4 and 12, simple and composite glyphs, horizontal metrics. This is
//! deliberately not a shaping engine — titles are short strings and the fonts are subsets;
//! unsupported characters are skipped rather than silently replaced by garbage glyphs.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The bundled CJK subset. Same file the UI uses, so preview text and UI text agree.
pub const FONT_BYTES: &[u8] = include_bytes!("../../../assets/fonts/NotoSansSC-Arcline.ttf");
/// The Latin face egui uses for UI text (same crate and version as the UI stack).
const LATIN_FONT_BYTES: &[u8] = epaint_default_fonts::UBUNTU_LIGHT;

/// A rasterised title: straight-alpha RGBA8, white text, ready for the compositor's title pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
enum TextError {
    Missing(#[allow(dead_code)] &'static str),
    Corrupt(#[allow(dead_code)] &'static str),
}

fn be_u16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(o)?, *d.get(o + 1)?]))
}
fn be_i16(d: &[u8], o: usize) -> Option<i16> {
    Some(i16::from_be_bytes([*d.get(o)?, *d.get(o + 1)?]))
}
fn be_u32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *d.get(o)?,
        *d.get(o + 1)?,
        *d.get(o + 2)?,
        *d.get(o + 3)?,
    ]))
}

/// One table slice of the font file.
struct Font<'a> {
    data: &'a [u8],
    tables: HashMap<[u8; 4], (usize, usize)>,
}

impl<'a> Font<'a> {
    fn parse(data: &'a [u8]) -> Result<Font<'a>, TextError> {
        let num = be_u16(data, 4).ok_or(TextError::Corrupt("header"))? as usize;
        let mut tables = HashMap::new();
        for i in 0..num {
            let o = 12 + i * 16;
            let tag = data.get(o..o + 4).ok_or(TextError::Corrupt("table dir"))?;
            let offset = be_u32(data, o + 8).ok_or(TextError::Corrupt("table dir"))? as usize;
            let len = be_u32(data, o + 12).ok_or(TextError::Corrupt("table dir"))? as usize;
            let mut key = [0u8; 4];
            key.copy_from_slice(tag);
            tables.insert(key, (offset, len));
        }
        Ok(Font { data, tables })
    }

    fn table(&self, tag: &[u8; 4]) -> Result<&'a [u8], TextError> {
        let (o, l) = *self
            .tables
            .get(tag)
            .ok_or(TextError::Missing("font table"))?;
        self.data
            .get(o..o + l)
            .ok_or(TextError::Corrupt("table bounds"))
    }

    /// Units per em, from `head`.
    fn units_per_em(&self) -> Result<f64, TextError> {
        let head = self.table(b"head")?;
        Ok(be_u16(head, 18).ok_or(TextError::Corrupt("head"))? as f64)
    }

    /// `(ascent, descent)` in font units, from `hhea`.
    fn ascent_descent(&self) -> Result<(i16, i16), TextError> {
        let hhea = self.table(b"hhea")?;
        Ok((
            be_i16(hhea, 4).ok_or(TextError::Corrupt("hhea"))?,
            be_i16(hhea, 6).ok_or(TextError::Corrupt("hhea"))?,
        ))
    }

    fn number_of_h_metrics(&self) -> Result<usize, TextError> {
        let hhea = self.table(b"hhea")?;
        Ok(be_u16(hhea, 34).ok_or(TextError::Corrupt("hhea"))? as usize)
    }

    /// Advance width of `glyph` in font units (from `hmtx`).
    fn advance(&self, glyph: u16) -> Result<u16, TextError> {
        let hmtx = self.table(b"hmtx")?;
        let n = self.number_of_h_metrics()?;
        let i = (glyph as usize).min(n.saturating_sub(1));
        be_u16(hmtx, i * 4).ok_or(TextError::Corrupt("hmtx"))
    }

    /// Glyph index for a Unicode scalar (cmap formats 4 and 12).
    fn glyph_index(&self, ch: char) -> Result<u16, TextError> {
        let cmap = self.table(b"cmap")?;
        let n = be_u16(cmap, 2).ok_or(TextError::Corrupt("cmap"))? as usize;
        let mut chosen: Option<(usize, usize)> = None;
        for i in 0..n {
            let rec = 4 + i * 8;
            let platform = be_u16(cmap, rec).ok_or(TextError::Corrupt("cmap"))?;
            let encoding = be_u16(cmap, rec + 2).ok_or(TextError::Corrupt("cmap"))?;
            let offset = be_u32(cmap, rec + 4).ok_or(TextError::Corrupt("cmap"))? as usize;
            let format = be_u16(cmap, offset).ok_or(TextError::Corrupt("cmap"))?;
            let rank = match (platform, encoding, format) {
                (3, 10, 12) | (0, _, 12) => 3,
                (3, 1, 4) | (0, _, 4) => 2,
                (_, _, 12) => 1,
                (_, _, 4) => 1,
                _ => continue,
            };
            if chosen.is_none_or(|(r, _)| rank > r) {
                chosen = Some((rank, offset));
            }
        }
        let (_, offset) = chosen.ok_or(TextError::Missing("unicode cmap"))?;
        let format = be_u16(cmap, offset).ok_or(TextError::Corrupt("cmap"))?;
        let cp = ch as u32;
        match format {
            12 => {
                let groups = be_u32(cmap, offset + 12).ok_or(TextError::Corrupt("cmap12"))?;
                for g in 0..groups as usize {
                    let o = offset + 16 + g * 12;
                    let start = be_u32(cmap, o).ok_or(TextError::Corrupt("cmap12"))?;
                    let end = be_u32(cmap, o + 4).ok_or(TextError::Corrupt("cmap12"))?;
                    let glyph = be_u32(cmap, o + 8).ok_or(TextError::Corrupt("cmap12"))?;
                    if cp >= start && cp <= end {
                        return Ok((glyph + cp - start) as u16);
                    }
                }
                Ok(0)
            }
            4 => {
                let seg_x2 = be_u16(cmap, offset + 6).ok_or(TextError::Corrupt("cmap4"))? as usize;
                let seg = seg_x2 / 2;
                let ends = offset + 14;
                let starts = ends + seg_x2 + 2;
                let deltas = starts + seg_x2;
                let ranges = deltas + seg_x2;
                if cp > 0xFFFF {
                    return Ok(0);
                }
                for i in 0..seg {
                    let end = be_u16(cmap, ends + i * 2).ok_or(TextError::Corrupt("cmap4"))?;
                    if cp > end as u32 {
                        continue;
                    }
                    let start = be_u16(cmap, starts + i * 2).ok_or(TextError::Corrupt("cmap4"))?;
                    if cp < start as u32 {
                        return Ok(0);
                    }
                    let delta = be_u16(cmap, deltas + i * 2).ok_or(TextError::Corrupt("cmap4"))?;
                    let range_offset =
                        be_u16(cmap, ranges + i * 2).ok_or(TextError::Corrupt("cmap4"))?;
                    if range_offset == 0 {
                        return Ok((cp as u16).wrapping_add(delta));
                    }
                    let at =
                        ranges + i * 2 + range_offset as usize + (cp as usize - start as usize) * 2;
                    let g = be_u16(cmap, at).ok_or(TextError::Corrupt("cmap4"))?;
                    return Ok(if g == 0 { 0 } else { g.wrapping_add(delta) });
                }
                Ok(0)
            }
            _ => Ok(0),
        }
    }

    fn loca(&self, glyph: u16) -> Result<(usize, usize), TextError> {
        let head = self.table(b"head")?;
        let long = be_i16(head, 50).ok_or(TextError::Corrupt("head"))? != 0;
        let loca = self.table(b"loca")?;
        let i = glyph as usize;
        let (a, b) = if long {
            (
                be_u32(loca, i * 4).ok_or(TextError::Corrupt("loca"))? as usize,
                be_u32(loca, i * 4 + 4).ok_or(TextError::Corrupt("loca"))? as usize,
            )
        } else {
            (
                be_u16(loca, i * 2).ok_or(TextError::Corrupt("loca"))? as usize * 2,
                be_u16(loca, i * 2 + 2).ok_or(TextError::Corrupt("loca"))? as usize * 2,
            )
        };
        Ok((a, b))
    }
}

/// A glyph outline in font units: contours of points plus the quadratic curves between them.
#[derive(Debug, Default, Clone)]
struct Outline {
    contours: Vec<Contour>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct P {
    x: f64,
    y: f64,
}

#[derive(Debug, Clone)]
struct Contour {
    /// A closed polygon already flattened from the quadratic segments.
    polygon: Vec<P>,
}

#[derive(Debug, Clone, Copy)]
struct GlyphPoint {
    x: f64,
    y: f64,
    on_curve: bool,
}

fn read_outline(
    font: &Font<'_>,
    glyph: u16,
    depth: u32,
    out: &mut Outline,
) -> Result<(), TextError> {
    if depth > 4 {
        return Ok(());
    }
    let glyf = font.table(b"glyf")?;
    let (start, end) = font.loca(glyph)?;
    if end <= start {
        return Ok(());
    }
    let g = glyf.get(start..end).ok_or(TextError::Corrupt("glyf"))?;
    let contours = be_i16(g, 0).ok_or(TextError::Corrupt("glyf"))?;
    if contours >= 0 {
        read_simple(g, contours as usize, out)?;
    } else {
        read_composite(font, g, depth, out)?;
    }
    Ok(())
}

fn read_simple(g: &[u8], contours: usize, out: &mut Outline) -> Result<(), TextError> {
    let mut o = 10;
    let mut ends = Vec::with_capacity(contours);
    for _ in 0..contours {
        ends.push(be_u16(g, o).ok_or(TextError::Corrupt("contour ends"))? as usize);
        o += 2;
    }
    let points_total = ends.last().map_or(0, |e| e + 1);
    let ins_len = be_u16(g, o).ok_or(TextError::Corrupt("glyf"))? as usize;
    o += 2 + ins_len;
    let mut flags = Vec::with_capacity(points_total);
    while flags.len() < points_total {
        let f = *g.get(o).ok_or(TextError::Corrupt("flags"))?;
        o += 1;
        flags.push(f);
        if f & 0x08 != 0 {
            let repeat = *g.get(o).ok_or(TextError::Corrupt("flags"))?;
            o += 1;
            for _ in 0..repeat {
                flags.push(f);
            }
        }
    }
    flags.truncate(points_total);
    let mut xs = Vec::with_capacity(points_total);
    let mut v = 0i32;
    for &f in &flags {
        if f & 0x02 != 0 {
            let d = *g.get(o).ok_or(TextError::Corrupt("x"))? as i32;
            o += 1;
            v += if f & 0x10 != 0 { d } else { -d };
        } else if f & 0x10 == 0 {
            v += be_i16(g, o).ok_or(TextError::Corrupt("x"))? as i32;
            o += 2;
        }
        xs.push(v);
    }
    let mut ys = Vec::with_capacity(points_total);
    v = 0;
    for &f in &flags {
        if f & 0x04 != 0 {
            let d = *g.get(o).ok_or(TextError::Corrupt("y"))? as i32;
            o += 1;
            v += if f & 0x20 != 0 { d } else { -d };
        } else if f & 0x20 == 0 {
            v += be_i16(g, o).ok_or(TextError::Corrupt("y"))? as i32;
            o += 2;
        }
        ys.push(v);
    }
    let points: Vec<GlyphPoint> = (0..points_total)
        .map(|i| GlyphPoint {
            x: xs[i] as f64,
            y: ys[i] as f64,
            on_curve: flags[i] & 0x01 != 0,
        })
        .collect();
    let mut begin = 0;
    for &end in &ends {
        if end >= begin && end < points.len() {
            push_contour(&points[begin..=end], out);
        }
        begin = end + 1;
    }
    Ok(())
}

/// Flatten one TrueType contour: on-curve points are corners, off-curve points are quadratic
/// control points, and two consecutive off-curve points imply an implied on-curve midpoint.
fn push_contour(points: &[GlyphPoint], out: &mut Outline) {
    if points.is_empty() {
        return;
    }
    // Start from an on-curve point; synthesise one between two off-curve points otherwise.
    let n = points.len();
    let mut start = None;
    for (i, p) in points.iter().enumerate() {
        if p.on_curve {
            start = Some(i);
            break;
        }
    }
    let mut sequence = Vec::with_capacity(n * 2);
    match start {
        Some(s) => {
            for k in 0..n {
                sequence.push(points[(s + k) % n]);
            }
        }
        None => {
            let mid = midpoint(points[0], points[1]);
            sequence.push(GlyphPoint {
                x: mid.x,
                y: mid.y,
                on_curve: true,
            });
            for k in 0..n {
                sequence.push(points[(1 + k) % n]);
            }
        }
    }
    // The sequence begins on-curve; walk it, inserting implied midpoints.
    let mut polygon = Vec::new();
    let first = sequence[0];
    polygon.push(P {
        x: first.x,
        y: first.y,
    });
    let mut current = P {
        x: first.x,
        y: first.y,
    };
    let mut i = 1;
    while i <= sequence.len() {
        let p = sequence[i % sequence.len()];
        if p.on_curve {
            let end = P { x: p.x, y: p.y };
            polygon.push(end);
            current = end;
            i += 1;
        } else {
            let next = sequence[(i + 1) % sequence.len()];
            let control = P { x: p.x, y: p.y };
            let end = if next.on_curve {
                P {
                    x: next.x,
                    y: next.y,
                }
            } else {
                midpoint_g(next, p)
            };
            flatten_quad(current, control, end, &mut polygon);
            current = end;
            if next.on_curve {
                i += 2;
            } else {
                i += 1;
            }
        }
    }
    out.contours.push(Contour { polygon });
}

fn midpoint(a: GlyphPoint, b: GlyphPoint) -> P {
    P {
        x: (a.x + b.x) * 0.5,
        y: (a.y + b.y) * 0.5,
    }
}

fn midpoint_g(a: GlyphPoint, b: GlyphPoint) -> P {
    midpoint(a, b)
}

fn flatten_quad(p0: P, p1: P, p2: P, out: &mut Vec<P>) {
    // Adaptive-ish: fixed 8 steps is enough for title sizes and keeps output deterministic.
    const STEPS: usize = 8;
    for i in 1..=STEPS {
        let t = i as f64 / STEPS as f64;
        let u = 1.0 - t;
        out.push(P {
            x: u * u * p0.x + 2.0 * u * t * p1.x + t * t * p2.x,
            y: u * u * p0.y + 2.0 * u * t * p1.y + t * t * p2.y,
        });
    }
}

fn read_composite(
    font: &Font<'_>,
    g: &[u8],
    depth: u32,
    out: &mut Outline,
) -> Result<(), TextError> {
    let mut o = 10;
    let flags = be_u16(g, o).ok_or(TextError::Corrupt("composite"))?;
    o += 2;
    let more = |f: u16| f & 0x0020 != 0;
    let mut f = flags;
    loop {
        let glyph = be_u16(g, o).ok_or(TextError::Corrupt("composite"))?;
        o += 2;
        let (dx, dy): (i32, i32) = if f & 0x0001 != 0 {
            let dx = be_i16(g, o).ok_or(TextError::Corrupt("composite"))? as i32;
            let dy = be_i16(g, o + 2).ok_or(TextError::Corrupt("composite"))? as i32;
            o += 4;
            (dx, dy)
        } else {
            let a = *g.get(o).ok_or(TextError::Corrupt("composite"))? as i8 as i32;
            let b = *g.get(o + 1).ok_or(TextError::Corrupt("composite"))? as i8 as i32;
            o += 2;
            (a, b)
        };
        let mut scale = (1.0f64, 1.0f64, 0.0f64);
        if f & 0x0008 != 0 {
            let s = be_i16(g, o).ok_or(TextError::Corrupt("composite"))? as f64 / 16384.0;
            scale = (s, s, 0.0);
            o += 2;
        } else if f & 0x0040 != 0 {
            let sx = be_i16(g, o).ok_or(TextError::Corrupt("composite"))? as f64 / 16384.0;
            let sy = be_i16(g, o + 2).ok_or(TextError::Corrupt("composite"))? as f64 / 16384.0;
            scale = (sx, sy, 0.0);
            o += 4;
        } else if f & 0x0080 != 0 {
            let sx = be_i16(g, o).ok_or(TextError::Corrupt("composite"))? as f64 / 16384.0;
            let sy = be_i16(g, o + 2).ok_or(TextError::Corrupt("composite"))? as f64 / 16384.0;
            let sxy = be_i16(g, o + 4).ok_or(TextError::Corrupt("composite"))? as f64 / 16384.0;
            scale = (sx, sy, sxy);
            o += 6;
        }
        let mut sub = Outline::default();
        read_outline(font, glyph, depth + 1, &mut sub)?;
        for contour in sub.contours {
            let mapped = contour
                .polygon
                .iter()
                .map(|p| P {
                    x: scale.0 * p.x + scale.2 * p.y + dx as f64,
                    y: scale.2 * p.x + scale.1 * p.y + dy as f64,
                })
                .collect();
            out.contours.push(Contour { polygon: mapped });
        }
        if !more(f) {
            break;
        }
        f = be_u16(g, o).ok_or(TextError::Corrupt("composite"))?;
        o += 2;
    }
    Ok(())
}

/// Fill one contour into a coverage buffer with the non-zero winding rule, supersampled
/// `SS×SS` per pixel for antialiasing. Coordinates are in device pixels.
fn fill_contour(polygon: &[P], w: usize, h: usize, coverage: &mut [f32]) {
    if polygon.len() < 3 {
        return;
    }
    const SS: usize = 4;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in polygon {
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let y0 = (min_y.floor().max(0.0) as usize).min(h);
    let y1 = (max_y.ceil().max(0.0) as usize).min(h);
    if y0 >= y1 {
        return;
    }
    let mut windings = vec![0i32; w];
    for py in y0..y1 {
        for sy in 0..SS {
            let y = py as f64 + (sy as f64 + 0.5) / SS as f64;
            windings.iter_mut().for_each(|v| *v = 0);
            // For each pixel column, accumulate crossings at its centre.
            for i in 0..polygon.len() {
                let a = polygon[i];
                let b = polygon[(i + 1) % polygon.len()];
                if a.y == b.y {
                    continue;
                }
                let (top, bottom, dir) = if a.y < b.y { (a, b, 1) } else { (b, a, -1) };
                if y < top.y || y >= bottom.y {
                    continue;
                }
                let t = (y - top.y) / (bottom.y - top.y);
                let x = top.x + t * (bottom.x - top.x);
                if x < 0.0 || x >= w as f64 {
                    continue;
                }
                let x0 = x.floor() as usize;
                for wv in windings.iter_mut().skip(x0) {
                    *wv += dir;
                }
            }
            for (px, wv) in windings.iter().enumerate() {
                if *wv != 0 {
                    // The column winding is evaluated once per sub-row (the horizontal axis is a
                    // whole-pixel histogram, not supersampled), so a solid pixel accumulates one
                    // `1/SS` share per sub-row. Dividing by `SS*SS` here would cap coverage at
                    // `1/SS` and render every glyph as a translucent grey instead of solid white.
                    coverage[py * w + px] += 1.0 / SS as f32;
                }
            }
        }
    }
}

/// The font fallback chain: bundled CJK subset first, then the UI's Latin face.
struct FontSet {
    fonts: Vec<Font<'static>>,
}

impl FontSet {
    fn load() -> Option<FontSet> {
        let fonts = [FONT_BYTES, LATIN_FONT_BYTES]
            .into_iter()
            .filter_map(|bytes| Font::parse(bytes).ok())
            .collect::<Vec<_>>();
        (!fonts.is_empty()).then_some(FontSet { fonts })
    }

    /// First font in the chain with a real glyph for `ch`.
    fn glyph(&self, ch: char) -> Option<(&Font<'static>, u16)> {
        self.fonts.iter().find_map(|font| {
            let gid = font.glyph_index(ch).ok()?;
            (gid != 0).then_some((font, gid))
        })
    }
}

/// One positioned glyph: the font it came from, its id and its pen x in pixels.
struct PlacedGlyph<'a> {
    font: &'a Font<'static>,
    glyph: u16,
    x: f64,
}

/// One laid-out run of glyphs at a given pixel size.
struct TextLayout<'a> {
    width: usize,
    height: usize,
    /// Baseline offset from the top of the image.
    baseline: f64,
    glyphs: Vec<PlacedGlyph<'a>>,
}

fn layout<'a>(set: &'a FontSet, text: &str, px: f64) -> Option<TextLayout<'a>> {
    // A common em size and a baseline tall enough for every font in the chain.
    let (mut ascent, mut descent) = (0.0f64, 0.0f64);
    for font in &set.fonts {
        let upem = font.units_per_em().ok()?;
        let (a, d) = font.ascent_descent().ok()?;
        let s = px / upem;
        ascent = ascent.max(a as f64 * s);
        descent = descent.min(d as f64 * s);
    }
    let mut glyphs = Vec::new();
    let mut pen = 0.0f64;
    let mut prev_space = true;
    for ch in text.chars() {
        if ch == '\n' {
            continue;
        }
        // Collapse runs of spaces so a stray double space does not shift a centred title.
        if ch == ' ' && prev_space {
            continue;
        }
        prev_space = ch == ' ';
        let Some((font, glyph)) = set.glyph(ch) else {
            // An unsupported character advances by a space so the remaining text stays legible.
            pen += px * 0.25;
            continue;
        };
        let upem = font.units_per_em().ok()?;
        let scale = px / upem;
        glyphs.push(PlacedGlyph {
            font,
            glyph,
            x: pen,
        });
        pen += font.advance(glyph).ok()? as f64 * scale;
    }
    let width = pen.ceil().max(1.0) as usize;
    let height = (ascent - descent).ceil().max(1.0) as usize;
    Some(TextLayout {
        width,
        height,
        baseline: ascent,
        glyphs,
    })
}

/// Rasterise `text` at `px` pixels tall into white, straight-alpha RGBA8.
pub fn rasterize(text: &str, px: f64) -> Option<TitleImage> {
    if text.trim().is_empty() || px <= 0.0 {
        return None;
    }
    let set = static_fonts()?;
    let layout = layout(set, text, px)?;
    let (w, h) = (layout.width, layout.height);
    let mut coverage = vec![0.0f32; w * h];
    for placed in &layout.glyphs {
        let mut outline = Outline::default();
        if read_outline(placed.font, placed.glyph, 0, &mut outline).is_err() {
            continue;
        }
        let scale = px / placed.font.units_per_em().ok()?;
        for contour in &outline.contours {
            let polygon: Vec<P> = contour
                .polygon
                .iter()
                .map(|p| P {
                    x: placed.x + p.x * scale,
                    y: layout.baseline - p.y * scale,
                })
                .collect();
            fill_contour(&polygon, w, h, &mut coverage);
        }
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for c in coverage {
        let a = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        rgba.extend_from_slice(&[255, 255, 255, a]);
    }
    Some(TitleImage {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

fn static_fonts() -> Option<&'static FontSet> {
    static FONTS: OnceLock<Option<FontSet>> = OnceLock::new();
    FONTS.get_or_init(FontSet::load).as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_font_chain_covers_latin_and_the_demo_titles() {
        let set = static_fonts().expect("font chain");
        // Latin comes from the UI face, Chinese from the bundled subset.
        let (latin, latin_glyph) = set.glyph('A').expect("Latin A");
        assert_ne!(latin_glyph, 0);
        let (cjk, cjk_glyph) = set.glyph('开').expect("CJK 开");
        assert_ne!(cjk_glyph, 0);
        assert!(
            !std::ptr::eq(latin, cjk),
            "the subset has no Latin glyphs, so the two must come from different fonts"
        );
        assert!(latin.units_per_em().expect("upem") > 0.0);
    }

    #[test]
    fn rasterizing_text_produces_visible_glyph_coverage() {
        let image = rasterize("Arcline", 64.0).expect("image");
        assert!(image.width > 100 && image.height > 40, "{image:?}");
        assert_eq!(
            image.rgba.len(),
            image.width as usize * image.height as usize * 4
        );
        let opaque = image.rgba.chunks(4).filter(|p| p[3] > 0).count();
        assert!(opaque > 500, "glyph pixels: {opaque}");
        // Corners are empty: the image is glyph coverage, not a filled box.
        assert_eq!(image.rgba[3], 0);
        let last = image.rgba.len() - 1;
        assert_eq!(image.rgba[last], 0);
    }

    /// A glyph's solid interior must be fully opaque. Coverage is accumulated per sub-row over a
    /// whole-pixel column histogram, so a pixel well inside a single contour has to reach alpha 255;
    /// a `1/(SS*SS)` normalisation instead caps it at `1/SS` and every title renders as flat grey.
    #[test]
    fn glyph_interiors_reach_full_alpha() {
        for (text, px) in [("字幕 · 海浪拍打冰岛海岸", 59.0), ("Arcline", 64.0), ("Wm", 59.0)] {
            let image = rasterize(text, px).expect("image");
            let max = image.rgba.chunks(4).map(|p| p[3]).max().unwrap_or(0);
            assert_eq!(max, 255, "{text:?} at {px} px never reaches full coverage");
            let solid = image.rgba.chunks(4).filter(|p| p[3] > 200).count();
            assert!(solid > 100, "{text:?}: only {solid} near-solid glyph pixels");
        }
    }

    #[test]
    fn empty_and_whitespace_titles_produce_no_image() {
        assert!(rasterize("", 32.0).is_none());
        assert!(rasterize("   ", 32.0).is_none());
    }

    #[test]
    fn rendering_is_deterministic() {
        let a = rasterize("山海之间 · Arcline", 48.0).expect("a");
        let b = rasterize("山海之间 · Arcline", 48.0).expect("b");
        assert_eq!(a, b);
    }

    #[test]
    fn larger_sizes_produce_larger_images() {
        let small = rasterize("Title", 24.0).expect("small");
        let large = rasterize("Title", 96.0).expect("large");
        assert!(large.width > small.width * 3);
        assert!(large.height > small.height * 3);
    }
}

//! PDF mesh shading parsers and rasterizers (types 4, 5, 6 and 7,
//! ISO 32000-2 §8.7.4.5.5–8).

use crate::function::PdfFunction;
use crate::space::{MAX_COMPONENTS, Space};
use crate::style::Intent;
use pdfc_content::{check_stream, data, invalid};
use pdfc_core::{Document, Error, Result, Stream};
use pdfc_raster::{
    Color, ColorRamp, IntRect, Pixmap, Point, RAMP_SIZE, Transform, fill_triangle,
    fill_triangle_ramp,
};

/// Maximum decoded mesh stream bytes per shading (16 MiB).
pub(super) const MESH_STREAM_BYTES_MAX: usize = 16 * 1024 * 1024;
/// Maximum vertices accepted in a single mesh shading.
pub(super) const MESH_VERTICES_MAX: usize = 262_144;
/// Maximum Coons / tensor-product patches accepted in a single mesh shading.
pub(super) const MESH_PATCHES_MAX: usize = 16_384;
/// Maximum subdivision count per axis for a Coons / tensor-product patch.
pub(super) const MESH_SUBDIV_MAX: usize = 32;

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    fn read_bits(&mut self, mut n: u8) -> Option<u32> {
        let mut acc = 0u32;
        while n > 0 {
            let byte = *self.data.get(self.byte_pos)?;
            let avail = 8 - self.bit_pos;
            let take = n.min(avail);
            let shift = avail - take;
            let mask = ((1u16 << take) - 1) as u8;
            let bits = (byte >> shift) & mask;
            acc = (acc << take) | u32::from(bits);
            self.bit_pos += take;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
            n -= take;
        }
        Some(acc)
    }

    fn align(&mut self) {
        if self.bit_pos != 0 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
    }
}

#[derive(Clone, Copy)]
enum VertexColor {
    Rgba([f32; 4]),
    Param(f32),
}

#[derive(Clone, Copy)]
struct Vertex {
    pos: Point,
    color: VertexColor,
}

enum ColorMode {
    Direct {
        ranges: Vec<[f64; 2]>,
    },
    Function {
        ramp: ColorRamp,
        t_range: [f32; 2],
        t_decode: [f64; 2],
    },
}

struct MeshParams {
    bpc_coord: u8,
    bpc_comp: u8,
    bpc_flag: u8,
    vertices_per_row: usize,
    x_range: [f64; 2],
    y_range: [f64; 2],
    color_mode: ColorMode,
}

fn check_mesh_stream(stream: &Stream<'_>) -> Result<()> {
    check_stream(stream)?;
    if stream.filters().iter().any(|&f| {
        matches!(
            f,
            b"Crypt"
                | b"DCT"
                | b"DCTDecode"
                | b"JPXDecode"
                | b"JBIG2Decode"
                | b"CCF"
                | b"CCITTFaxDecode"
        )
    }) {
        return Err(Error::Unsupported("mesh stream filter"));
    }
    Ok(())
}

fn parse_params(
    doc: &Document<'_>,
    stream: &Stream<'_>,
    kind: i64,
    space: &Space,
    intent: Intent,
    budget: &mut u64,
    work: &mut u64,
) -> Result<MeshParams> {
    let dict = &stream.dict;
    let bpc_coord = u8::try_from(dict.get_deref(b"BitsPerCoordinate", doc)?.as_i64()?)
        .map_err(|_| invalid("BitsPerCoordinate"))?;
    if !matches!(bpc_coord, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
        return Err(invalid("BitsPerCoordinate"));
    }

    let bpc_comp = u8::try_from(dict.get_deref(b"BitsPerComponent", doc)?.as_i64()?)
        .map_err(|_| invalid("BitsPerComponent"))?;
    if !matches!(bpc_comp, 1 | 2 | 4 | 8 | 12 | 16) {
        return Err(invalid("BitsPerComponent"));
    }

    let bpc_flag = if kind == 5 {
        0
    } else {
        let f = u8::try_from(dict.get_deref(b"BitsPerFlag", doc)?.as_i64()?)
            .map_err(|_| invalid("BitsPerFlag"))?;
        if !matches!(f, 2 | 4 | 8) {
            return Err(invalid("BitsPerFlag"));
        }
        f
    };

    let vertices_per_row = if kind == 5 {
        let v = usize::try_from(dict.get_deref(b"VerticesPerRow", doc)?.as_i64()?)
            .map_err(|_| invalid("VerticesPerRow"))?;
        if v < 2 {
            return Err(invalid("VerticesPerRow"));
        }
        v
    } else {
        0
    };

    let has_function = dict.has(b"Function");
    let n = if has_function { 1 } else { space.components() };
    let decode_arr = dict.get_deref(b"Decode", doc)?.as_array()?;
    if decode_arr.len() != 4 + 2 * n {
        return Err(invalid("mesh Decode"));
    }
    let mut decode = Vec::with_capacity(decode_arr.len());
    for item in decode_arr {
        let v = doc.dereference(item).as_f64()?;
        if !v.is_finite() {
            return Err(invalid("mesh Decode value"));
        }
        decode.push(v);
    }
    let x_range = [decode[0], decode[1]];
    let y_range = [decode[2], decode[3]];

    let color_mode = if has_function {
        let components = space.components();
        let func = PdfFunction::parse(doc, dict.get_deref(b"Function", doc)?, components, budget)?;
        let per_sample_cost = func.eval_cost().saturating_add(space.eval_cost());
        let ramp_work = (RAMP_SIZE as u64)
            .checked_mul(per_sample_cost)
            .ok_or(Error::Limit("raster work"))?;
        *work = work
            .checked_sub(ramp_work)
            .ok_or(Error::Limit("raster work"))?;
        let t_decode = [decode[4], decode[5]];
        let mut colors = Vec::with_capacity(RAMP_SIZE);
        let mut scratch = [0.0f32; MAX_COMPONENTS];
        for i in 0..RAMP_SIZE {
            let s = i as f64 / (RAMP_SIZE - 1) as f64;
            let t = t_decode[0] + s * (t_decode[1] - t_decode[0]);
            func.eval(t, &mut scratch[..components])?;
            colors.push(space.convert_slice(&scratch[..components], intent)?);
        }
        let mut iter = colors.into_iter();
        let ramp = ColorRamp::from_fn(|_| iter.next().unwrap_or(Color::TRANSPARENT));
        ColorMode::Function {
            ramp,
            t_range: [t_decode[0] as f32, t_decode[1] as f32],
            t_decode,
        }
    } else {
        let mut ranges = Vec::with_capacity(n);
        for i in 0..n {
            ranges.push([decode[4 + 2 * i], decode[5 + 2 * i]]);
        }
        ColorMode::Direct { ranges }
    };

    Ok(MeshParams {
        bpc_coord,
        bpc_comp,
        bpc_flag,
        vertices_per_row,
        x_range,
        y_range,
        color_mode,
    })
}

#[inline]
fn decode_bits(raw: u32, bits: u8, range: [f64; 2]) -> f32 {
    let max_val = ((1u64 << bits) - 1) as f64;
    (range[0] + (f64::from(raw) / max_val) * (range[1] - range[0])) as f32
}

struct MeshDecoder<'a> {
    reader: BitReader<'a>,
    params: &'a MeshParams,
    space: &'a Space,
    intent: Intent,
    transform: Transform,
    clip: IntRect,
    vertex_count: usize,
}

impl MeshDecoder<'_> {
    fn read_coord(&mut self) -> Option<Point> {
        let rx = self.reader.read_bits(self.params.bpc_coord)?;
        let ry = self.reader.read_bits(self.params.bpc_coord)?;
        let x = decode_bits(rx, self.params.bpc_coord, self.params.x_range);
        let y = decode_bits(ry, self.params.bpc_coord, self.params.y_range);
        Some(self.transform.apply(Point::new(x, y)))
    }

    fn read_color(&mut self, work: &mut u64) -> Result<Option<VertexColor>> {
        match &self.params.color_mode {
            ColorMode::Function { t_decode, .. } => {
                let Some(raw) = self.reader.read_bits(self.params.bpc_comp) else {
                    return Ok(None);
                };
                Ok(Some(VertexColor::Param(decode_bits(
                    raw,
                    self.params.bpc_comp,
                    *t_decode,
                ))))
            }
            ColorMode::Direct { ranges } => {
                let mut comps = [0.0f32; MAX_COMPONENTS];
                for (slot, &range) in comps[..ranges.len()].iter_mut().zip(ranges) {
                    let Some(raw) = self.reader.read_bits(self.params.bpc_comp) else {
                        return Ok(None);
                    };
                    *slot = decode_bits(raw, self.params.bpc_comp, range);
                }
                let cost = self.space.eval_cost();
                if cost > 0 {
                    *work = work.checked_sub(cost).ok_or(Error::Limit("raster work"))?;
                }
                let c = self
                    .space
                    .convert_slice(&comps[..ranges.len()], self.intent)?;
                Ok(Some(VertexColor::Rgba([c.r, c.g, c.b, c.a])))
            }
        }
    }

    fn count_vertex(&mut self) -> Result<()> {
        self.vertex_count += 1;
        if self.vertex_count > MESH_VERTICES_MAX {
            return Err(Error::Limit("mesh vertices"));
        }
        Ok(())
    }

    fn emit_triangle(
        &self,
        target: &mut Pixmap,
        v0: Vertex,
        v1: Vertex,
        v2: Vertex,
        work: &mut u64,
    ) -> Result<()> {
        let pts = [v0.pos, v1.pos, v2.pos];
        let touched = match (&self.params.color_mode, v0.color, v1.color, v2.color) {
            (
                ColorMode::Function { ramp, t_range, .. },
                VertexColor::Param(t0),
                VertexColor::Param(t1),
                VertexColor::Param(t2),
            ) => fill_triangle_ramp(target, pts, [t0, t1, t2], ramp, *t_range, self.clip),
            (
                ColorMode::Direct { .. },
                VertexColor::Rgba(c0),
                VertexColor::Rgba(c1),
                VertexColor::Rgba(c2),
            ) => fill_triangle(target, pts, [c0, c1, c2], self.clip),
            _ => 0,
        };
        let cost = touched.saturating_add(1);
        *work = work.checked_sub(cost).ok_or(Error::Limit("raster work"))?;
        Ok(())
    }

    fn read_type4_vertex(&mut self, work: &mut u64) -> Result<Option<(u32, Vertex)>> {
        self.reader.align();
        let Some(flag) = self.reader.read_bits(self.params.bpc_flag) else {
            return Ok(None);
        };
        let Some(pos) = self.read_coord() else {
            return Ok(None);
        };
        let Some(color) = self.read_color(work)? else {
            return Ok(None);
        };
        self.count_vertex()?;
        Ok(Some((flag, Vertex { pos, color })))
    }

    fn render_type4(&mut self, target: &mut Pixmap, work: &mut u64) -> Result<()> {
        let mut prev: Option<[Vertex; 3]> = None;
        let mut triangles = 0usize;
        while let Some((flag, v0)) = self.read_type4_vertex(work)? {
            match flag {
                0 => {
                    let Some((_, v1)) = self.read_type4_vertex(work)? else {
                        break;
                    };
                    let Some((_, v2)) = self.read_type4_vertex(work)? else {
                        break;
                    };
                    self.emit_triangle(target, v0, v1, v2, work)?;
                    prev = Some([v0, v1, v2]);
                    triangles += 1;
                }
                1 => {
                    let Some([_, vb, vc]) = prev else {
                        return Err(invalid("mesh edge flag"));
                    };
                    self.emit_triangle(target, vb, vc, v0, work)?;
                    prev = Some([vb, vc, v0]);
                    triangles += 1;
                }
                2 => {
                    let Some([va, _, vc]) = prev else {
                        return Err(invalid("mesh edge flag"));
                    };
                    self.emit_triangle(target, va, vc, v0, work)?;
                    prev = Some([va, vc, v0]);
                    triangles += 1;
                }
                _ => return Err(invalid("mesh edge flag")),
            }
        }
        if triangles == 0 {
            return Err(invalid("empty mesh"));
        }
        Ok(())
    }

    fn render_type5(&mut self, target: &mut Pixmap, work: &mut u64) -> Result<()> {
        let vpr = self.params.vertices_per_row;
        if vpr > MESH_VERTICES_MAX {
            return Err(Error::Limit("mesh vertices"));
        }
        let mut prev_row: Vec<Vertex> = Vec::with_capacity(vpr);
        let mut curr_row: Vec<Vertex> = Vec::with_capacity(vpr);
        let mut rows = 0usize;

        loop {
            curr_row.clear();
            let mut complete = true;
            for _ in 0..vpr {
                let Some(pos) = self.read_coord() else {
                    complete = false;
                    break;
                };
                let Some(color) = self.read_color(work)? else {
                    complete = false;
                    break;
                };
                self.count_vertex()?;
                curr_row.push(Vertex { pos, color });
            }
            if !complete {
                break;
            }
            rows += 1;
            if rows >= 2 {
                for j in 0..(vpr - 1) {
                    let a = prev_row[j];
                    let b = prev_row[j + 1];
                    let c = curr_row[j];
                    let d = curr_row[j + 1];
                    self.emit_triangle(target, a, b, c, work)?;
                    self.emit_triangle(target, b, c, d, work)?;
                }
            }
            core::mem::swap(&mut prev_row, &mut curr_row);
        }

        if rows < 2 {
            return Err(invalid("empty mesh"));
        }
        Ok(())
    }

    fn render_patches(
        &mut self,
        target: &mut Pixmap,
        is_tensor: bool,
        work: &mut u64,
    ) -> Result<()> {
        let total_pts = if is_tensor { 16 } else { 12 };
        let mut prev_pts: Option<[Point; 16]> = None;
        let mut prev_cols: Option<[VertexColor; 4]> = None;
        let mut patches = 0usize;
        let mut grid: Vec<Vertex> = Vec::new();

        loop {
            self.reader.align();
            let Some(flag) = self.reader.read_bits(self.params.bpc_flag) else {
                break;
            };
            if flag > 3 {
                return Err(invalid("mesh edge flag"));
            }
            let mut pts = [Point::default(); 16];
            let mut cols = [VertexColor::Param(0.0); 4];
            let (pt_start, col_start) = if flag == 0 {
                (0, 0)
            } else {
                let (Some(pp), Some(pc)) = (prev_pts, prev_cols) else {
                    return Err(invalid("mesh edge flag"));
                };
                match flag {
                    1 => {
                        pts[0] = pp[3];
                        pts[1] = pp[4];
                        pts[2] = pp[5];
                        pts[3] = pp[6];
                        cols[0] = pc[1];
                        cols[1] = pc[2];
                    }
                    2 => {
                        pts[0] = pp[6];
                        pts[1] = pp[7];
                        pts[2] = pp[8];
                        pts[3] = pp[9];
                        cols[0] = pc[2];
                        cols[1] = pc[3];
                    }
                    3 => {
                        pts[0] = pp[9];
                        pts[1] = pp[10];
                        pts[2] = pp[11];
                        pts[3] = pp[0];
                        cols[0] = pc[3];
                        cols[1] = pc[0];
                    }
                    _ => unreachable!(),
                }
                (4, 2)
            };

            let mut complete = true;
            for p in &mut pts[pt_start..total_pts] {
                let Some(pt) = self.read_coord() else {
                    complete = false;
                    break;
                };
                *p = pt;
            }
            if !complete {
                break;
            }
            for c in &mut cols[col_start..4] {
                let Some(col) = self.read_color(work)? else {
                    complete = false;
                    break;
                };
                *c = col;
            }
            if !complete {
                break;
            }

            patches += 1;
            if patches > MESH_PATCHES_MAX {
                return Err(Error::Limit("mesh patches"));
            }

            self.subdivide_patch(target, &pts, cols, is_tensor, &mut grid, work)?;
            prev_pts = Some(pts);
            prev_cols = Some(cols);
        }

        if patches == 0 {
            return Err(invalid("empty mesh"));
        }
        Ok(())
    }

    fn subdivide_patch(
        &self,
        target: &mut Pixmap,
        pts: &[Point; 16],
        cols: [VertexColor; 4],
        is_tensor: bool,
        grid: &mut Vec<Vertex>,
        work: &mut u64,
    ) -> Result<()> {
        let edge_len = |a: Point, b: Point, c: Point, d: Point| -> f32 {
            (b - a).length() + (c - b).length() + (d - c).length()
        };
        let max_len = edge_len(pts[0], pts[1], pts[2], pts[3])
            .max(edge_len(pts[3], pts[4], pts[5], pts[6]))
            .max(edge_len(pts[6], pts[7], pts[8], pts[9]))
            .max(edge_len(pts[9], pts[10], pts[11], pts[0]));
        let n = if max_len.is_finite() {
            ((max_len / 8.0).ceil() as usize).clamp(2, MESH_SUBDIV_MAX)
        } else {
            2
        };

        let stride = n + 1;
        grid.clear();
        grid.reserve(stride * stride);
        let inv_n = 1.0 / n as f32;
        for iv in 0..=n {
            let v = iv as f32 * inv_n;
            for iu in 0..=n {
                let u = iu as f32 * inv_n;
                let pos = if is_tensor {
                    eval_tensor(pts, u, v)
                } else {
                    eval_coons(pts, u, v)
                };
                let color = bilerp_color(cols, u, v);
                grid.push(Vertex { pos, color });
            }
        }

        for iv in 0..n {
            let row0 = iv * stride;
            let row1 = (iv + 1) * stride;
            for iu in 0..n {
                let a = grid[row0 + iu];
                let b = grid[row0 + iu + 1];
                let c = grid[row1 + iu];
                let d = grid[row1 + iu + 1];
                self.emit_triangle(target, a, b, c, work)?;
                self.emit_triangle(target, b, c, d, work)?;
            }
        }
        Ok(())
    }
}

#[inline]
fn cubic_bezier(p0: Point, p1: Point, p2: Point, p3: Point, t: f32) -> Point {
    let mt = 1.0 - t;
    let b0 = mt * mt * mt;
    let b1 = 3.0 * mt * mt * t;
    let b2 = 3.0 * mt * t * t;
    let b3 = t * t * t;
    Point::new(
        b0 * p0.x + b1 * p1.x + b2 * p2.x + b3 * p3.x,
        b0 * p0.y + b1 * p1.y + b2 * p2.y + b3 * p3.y,
    )
}

#[inline]
fn eval_coons(p: &[Point; 16], u: f32, v: f32) -> Point {
    let c1 = cubic_bezier(p[0], p[1], p[2], p[3], v);
    let c2 = cubic_bezier(p[9], p[8], p[7], p[6], v);
    let d1 = cubic_bezier(p[0], p[11], p[10], p[9], u);
    let d2 = cubic_bezier(p[3], p[4], p[5], p[6], u);
    let mu = 1.0 - u;
    let mv = 1.0 - v;
    let sc_x = mu * c1.x + u * c2.x;
    let sc_y = mu * c1.y + u * c2.y;
    let sd_x = mv * d1.x + v * d2.x;
    let sd_y = mv * d1.y + v * d2.y;
    let sb_x = mu * mv * p[0].x + mu * v * p[3].x + u * v * p[6].x + u * mv * p[9].x;
    let sb_y = mu * mv * p[0].y + mu * v * p[3].y + u * v * p[6].y + u * mv * p[9].y;
    Point::new(sc_x + sd_x - sb_x, sc_y + sd_y - sb_y)
}

#[inline]
fn eval_tensor(p: &[Point; 16], u: f32, v: f32) -> Point {
    let mu = 1.0 - u;
    let bu = [mu * mu * mu, 3.0 * mu * mu * u, 3.0 * mu * u * u, u * u * u];
    let mv = 1.0 - v;
    let bv = [mv * mv * mv, 3.0 * mv * mv * v, 3.0 * mv * v * v, v * v * v];
    // ISO 32000-2 Table 83: P[i][j] with i along u (0..4) and j along v (0..4).
    let grid: [[Point; 4]; 4] = [
        [p[0], p[1], p[2], p[3]],
        [p[11], p[12], p[13], p[4]],
        [p[10], p[15], p[14], p[5]],
        [p[9], p[8], p[7], p[6]],
    ];
    let mut x = 0.0f32;
    let mut y = 0.0f32;
    for i in 0..4 {
        let mut rx = 0.0f32;
        let mut ry = 0.0f32;
        for j in 0..4 {
            rx += bv[j] * grid[i][j].x;
            ry += bv[j] * grid[i][j].y;
        }
        x += bu[i] * rx;
        y += bu[i] * ry;
    }
    Point::new(x, y)
}

#[inline]
fn bilerp_color(cols: [VertexColor; 4], u: f32, v: f32) -> VertexColor {
    let mu = 1.0 - u;
    let mv = 1.0 - v;
    let w0 = mu * mv;
    let w1 = mu * v;
    let w2 = u * v;
    let w3 = u * mv;
    match (cols[0], cols[1], cols[2], cols[3]) {
        (
            VertexColor::Rgba(c0),
            VertexColor::Rgba(c1),
            VertexColor::Rgba(c2),
            VertexColor::Rgba(c3),
        ) => VertexColor::Rgba([
            w0 * c0[0] + w1 * c1[0] + w2 * c2[0] + w3 * c3[0],
            w0 * c0[1] + w1 * c1[1] + w2 * c2[1] + w3 * c3[1],
            w0 * c0[2] + w1 * c1[2] + w2 * c2[2] + w3 * c3[2],
            w0 * c0[3] + w1 * c1[3] + w2 * c2[3] + w3 * c3[3],
        ]),
        (
            VertexColor::Param(t0),
            VertexColor::Param(t1),
            VertexColor::Param(t2),
            VertexColor::Param(t3),
        ) => VertexColor::Param(w0 * t0 + w1 * t1 + w2 * t2 + w3 * t3),
        _ => VertexColor::Param(0.0),
    }
}

/// Parses and rasterizes a PDF mesh shading (types 4, 5, 6, or 7) into `target`.
///
/// `transform` maps shading space to `target` local pixel coordinates (i.e.
/// device space shifted by `-device_bounds.top_left`).
#[allow(clippy::too_many_arguments)]
pub(super) fn rasterize_mesh(
    doc: &Document<'_>,
    stream: &Stream<'_>,
    kind: i64,
    space: &Space,
    intent: Intent,
    transform: Transform,
    target: &mut Pixmap,
    budget: &mut u64,
    work: &mut u64,
) -> Result<()> {
    check_mesh_stream(stream)?;
    let params = parse_params(doc, stream, kind, space, intent, budget, work)?;
    let cap = MESH_STREAM_BYTES_MAX.min(usize::try_from(*budget).unwrap_or(usize::MAX));
    let decoded = data(stream, cap)?;
    *budget = budget
        .checked_sub(decoded.len() as u64)
        .ok_or(Error::Limit("mesh stream bytes"))?;

    let mut decoder = MeshDecoder {
        reader: BitReader::new(&decoded),
        params: &params,
        space,
        intent,
        transform,
        clip: target.bounds(),
        vertex_count: 0,
    };

    match kind {
        4 => decoder.render_type4(target, work),
        5 => decoder.render_type5(target, work),
        6 => decoder.render_patches(target, false, work),
        7 => decoder.render_patches(target, true, work),
        _ => Err(Error::Unsupported("shading type")),
    }
}

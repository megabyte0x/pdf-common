//! Shadings: colors that a formula or a mesh gives.
use crate::color::{COMPONENTS_MAX, Rgb, Space};
use crate::doc::Document;
use crate::filter;
use crate::func::Functions;
use crate::list::{Box4, Px, Shade, ShadeScratch, hollow, outward};
use crate::obj::{Dict, Obj};
use crate::path::{Back, EMPTY, Matrix, grow};
use crate::psfunc::LANES;
use std::sync::{Arc, OnceLock};

/// Steps of the color table of a function of one variable.
const RAMP_STEPS: usize = 4096;
/// Bytes of a mesh.
const MESH_BYTES_MAX: usize = 1 << 30;

#[derive(Debug)]
enum Geometry {
    Function {
        matrix: Matrix,
        domain: [f64; 4],
    },
    Axial {
        from: [f64; 2],
        to: [f64; 2],
        domain: [f64; 2],
        extend: [bool; 2],
    },
    Radial {
        c0: [f64; 3],
        c1: [f64; 3],
        domain: [f64; 2],
        extend: [bool; 2],
    },
    Mesh(MeshData),
}

#[derive(Debug)]
struct MeshData {
    kind: i64,
    coord_bits: u32,
    comp_bits: u32,
    flag_bits: u32,
    per_row: usize,
    decode: Vec<[f64; 2]>,
    data: Vec<u8>,
}

/// A shading dictionary, read.
#[derive(Debug)]
pub(crate) struct Shading {
    space: Arc<Space>,
    geometry: Geometry,
    funcs: Option<Functions>,
    background: Option<Rgb>,
    pub(crate) bbox: Option<[f64; 4]>,
    ramp: OnceLock<Vec<Rgb>>,
}

impl Shading {
    pub(crate) fn load(doc: &Document, o: &Obj, resources: Option<&Dict>) -> Option<Arc<Self>> {
        let o = doc.resolve(o);
        let d = o.dict()?;
        if let Some(s) = doc.stores.get::<Self>(d, 2) {
            return Some(s);
        }
        let space = Space::load(doc, &doc.get(d, b"ColorSpace"), resources)?;
        let kind = doc.int(d, b"ShadingType")?;
        let nums = |k: &[u8], n: usize| {
            doc.nums(&doc.get(d, k), n)
                .filter(|v| v.len() == n && v.iter().all(|x| x.is_finite()))
        };
        let funcs = Functions::load(doc, &doc.get(d, b"Function"));
        let extend = match doc.get(d, b"Extend") {
            Obj::Arr(a) => {
                [0, 1].map(|i| matches!(a.get(i).map(|v| doc.resolve(v)), Some(Obj::Bool(true))))
            }
            _ => [false; 2],
        };
        let domain = nums(b"Domain", 2).map_or([0.0, 1.0], |v| [v[0], v[1]]);
        let geometry = match kind {
            1 => {
                let m = nums(b"Matrix", 6)
                    .and_then(|v| Matrix::from_slice(&v))
                    .unwrap_or(Matrix::IDENTITY);
                let v = nums(b"Domain", 4).unwrap_or(vec![0.0, 1.0, 0.0, 1.0]);
                funcs.as_ref()?;
                Geometry::Function {
                    matrix: m,
                    domain: [v[0], v[1], v[2], v[3]],
                }
            }
            2 => {
                let c = nums(b"Coords", 4)?;
                Geometry::Axial {
                    from: [c[0], c[1]],
                    to: [c[2], c[3]],
                    domain,
                    extend,
                }
            }
            3 => {
                let c = nums(b"Coords", 6)?;
                Geometry::Radial {
                    c0: [c[0], c[1], c[2].max(0.0)],
                    c1: [c[3], c[4], c[5].max(0.0)],
                    domain,
                    extend,
                }
            }
            4..=7 => {
                let s = o.stream()?;
                let int = |k: &[u8]| doc.int(d, k).unwrap_or(0).clamp(0, 64) as u32;
                let decode = doc.nums(&doc.get(d, b"Decode"), 4 + 2 * COMPONENTS_MAX)?;
                let mesh = MeshData {
                    kind,
                    coord_bits: int(b"BitsPerCoordinate").clamp(1, 32),
                    comp_bits: int(b"BitsPerComponent").clamp(1, 16),
                    flag_bits: if kind == 5 {
                        0
                    } else {
                        int(b"BitsPerFlag").min(32)
                    },
                    per_row: doc.int(d, b"VerticesPerRow").unwrap_or(0).clamp(0, 1 << 24) as usize,
                    decode: decode.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
                    data: filter::decode_plain(doc, s, MESH_BYTES_MAX),
                };
                if mesh.decode.len() < 3 || (kind == 5 && mesh.per_row < 2) {
                    return None;
                }
                Geometry::Mesh(mesh)
            }
            _ => return None,
        };
        // All but the first kind want functions of one variable.
        let ins = |f: &Functions| f.0.iter().all(|f| f.ins() == if kind == 1 { 2 } else { 1 });
        if (kind < 4 && funcs.is_none()) || !funcs.as_ref().is_none_or(ins) {
            return None;
        }
        let background = doc
            .nums(&doc.get(d, b"Background"), COMPONENTS_MAX)
            .map(|v| space.rgb(&v));
        let s = Arc::new(Self {
            space,
            geometry,
            funcs,
            background,
            bbox: nums(b"BBox", 4).map(|b| {
                [
                    b[0].min(b[2]),
                    b[1].min(b[3]),
                    b[0].max(b[2]),
                    b[1].max(b[3]),
                ]
            }),
            ramp: OnceLock::new(),
        });
        doc.stores.keep(d, 2, s.clone());
        Some(s)
    }

    fn color(&self, input: &[f64]) -> Rgb {
        match &self.funcs {
            Some(f) => {
                let mut c = [0.0; COMPONENTS_MAX];
                let n = self.space.comps().clamp(1, COMPONENTS_MAX);
                f.eval(input, &mut c[..n]);
                self.space.rgb(&c[..n])
            }
            None => self.space.rgb(input),
        }
    }

    // Colors along the domain of a function of one variable.
    fn ramp(&self, domain: [f64; 2]) -> &[Rgb] {
        self.ramp.get_or_init(|| {
            (0..=RAMP_STEPS)
                .map(|i| {
                    let t = i as f64 / RAMP_STEPS as f64;
                    self.color(&[domain[0] + t * (domain[1] - domain[0])])
                })
                .collect()
        })
    }

    /// Whether it is painted as a whole first, as large as it shows.
    pub(crate) const fn is_mesh(&self) -> bool {
        matches!(self.geometry, Geometry::Mesh(_))
    }

    /// Ready to paint. `matrix` goes from the shading's space to pixels and
    /// `view` is where it can be seen.
    pub(crate) fn placed(
        self: &Arc<Self>,
        matrix: Matrix,
        view: Box4,
        with_background: bool,
    ) -> Placed {
        Placed {
            shading: self.clone(),
            inverse: matrix.invert(),
            matrix,
            exact: None,
            view,
            background: self.background.filter(|_| with_background),
            mesh: OnceLock::new(),
        }
    }
}

fn along(ramp: &[Rgb], t: f64) -> Rgb {
    let v = t.max(0.0).min(1.0) * RAMP_STEPS as f64;
    let i = (v as usize).min(RAMP_STEPS - 1);
    let f = (v - i as f64) as f32;
    let (a, b) = (ramp[i], ramp[i + 1]);
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * f)
}

pub(crate) struct Placed {
    shading: Arc<Shading>,
    inverse: Option<Matrix>,
    matrix: Matrix,
    // From pixels to the space the matrix starts from.
    exact: Option<Back>,
    view: Box4,
    background: Option<Rgb>,
    mesh: OnceLock<Mesh>,
}

/// A mesh already painted, without antialiasing.
struct Mesh {
    bounds: Box4,
    px: Vec<Px>,
}

impl Placed {
    /// Knows the way back from the pixels of a page.
    pub(crate) fn found_by(mut self, back: Option<Back>) -> Self {
        self.exact = back;
        self
    }
}

const fn opaque(c: Rgb) -> Px {
    [c[0], c[1], c[2], 1.0]
}

impl Shade for Placed {
    fn prepare(&self) {
        if let Geometry::Mesh(m) = &self.shading.geometry {
            self.mesh.get_or_init(|| self.paint_mesh(m));
        }
    }

    fn by_middles(&self) -> bool {
        true
    }

    fn row(&self, x: i32, y: i32, cov: &[f32], out: &mut [Px], scratch: &mut ShadeScratch) {
        let s = &*self.shading;
        out.fill(self.background.map_or([0.0; 4], opaque));
        let Some(inv) = &self.inverse else {
            return;
        };
        let (sx, sy) = (scratch.shift[0], scratch.shift[1]);
        let start = inv.apply([f64::from(x) + 0.5 - sx, f64::from(y) + 0.5 - sy]);
        let step = [inv.0[0], inv.0[1]];
        let at = |i: usize| [start[0] + step[0] * i as f64, start[1] + step[1] * i as f64];
        match &s.geometry {
            Geometry::Function { matrix, domain } => {
                // Functions can magnify the smallest error of a coordinate:
                // go back from where the origin lands, in one step.
                let exact = self.exact.filter(|_| scratch.shift == [0.0; 2]);
                let m = matrix
                    .then(exact.as_ref().map_or(&self.matrix, |e| &e.then))
                    .0;
                let Some(back) = Matrix([m[0], m[1], m[2], m[3], 0.0, 0.0]).invert() else {
                    return;
                };
                let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let point = |i: usize| {
                    let x = x + i as f64;
                    let p = match &exact {
                        Some(e) => e.page([x, y]),
                        None => [x - sx, y - sy],
                    };
                    back.apply([p[0] - m[4], p[1] - m[5]])
                };
                self.function(&point, domain, cov, out, scratch);
            }
            Geometry::Axial {
                from,
                to,
                domain,
                extend,
            } => {
                let ramp = s.ramp(*domain);
                let d = [to[0] - from[0], to[1] - from[1]];
                let l = d[0] * d[0] + d[1] * d[1];
                if l == 0.0 {
                    return;
                }
                let t0 = ((start[0] - from[0]) * d[0] + (start[1] - from[1]) * d[1]) / l;
                let dt = (step[0] * d[0] + step[1] * d[1]) / l;
                for (i, o) in out.iter_mut().enumerate() {
                    let t = t0 + dt * i as f64;
                    if (t < 0.0 && !extend[0]) || (t > 1.0 && !extend[1]) {
                        continue;
                    }
                    *o = opaque(along(ramp, t));
                }
            }
            Geometry::Radial {
                c0,
                c1,
                domain,
                extend,
            } => {
                let ramp = s.ramp(*domain);
                let d = [c1[0] - c0[0], c1[1] - c0[1], c1[2] - c0[2]];
                let a = d[0] * d[0] + d[1] * d[1] - d[2] * d[2];
                let ok = |t: f64| {
                    t.is_finite()
                        && c0[2] + t * d[2] >= 0.0
                        && (t >= 0.0 || extend[0])
                        && (t <= 1.0 || extend[1])
                };
                for (i, o) in out.iter_mut().enumerate() {
                    let p = at(i);
                    let q = [p[0] - c0[0], p[1] - c0[1]];
                    let b = q[0] * d[0] + q[1] * d[1] + c0[2] * d[2];
                    let c = q[0] * q[0] + q[1] * q[1] - c0[2] * c0[2];
                    let t = if a == 0.0 {
                        let t = c / (2.0 * b);
                        if !ok(t) {
                            continue;
                        }
                        t
                    } else {
                        let disc = b * b - a * c;
                        if disc < 0.0 {
                            continue;
                        }
                        let r = disc.sqrt();
                        let (u, v) = ((b + r) / a, (b - r) / a);
                        let (hi, lo) = (u.max(v), u.min(v));
                        if ok(hi) {
                            hi
                        } else if ok(lo) {
                            lo
                        } else {
                            continue;
                        }
                    };
                    *o = opaque(along(ramp, t));
                }
            }
            Geometry::Mesh(m) => {
                let mesh = self.mesh.get_or_init(|| self.paint_mesh(m));
                let b = mesh.bounds;
                if hollow(b) {
                    return;
                }
                let (dx, dy) = (sx.round() as i32, sy.round() as i32);
                let y = y - dy;
                if y < b[1] || y >= b[3] {
                    return;
                }
                let row = &mesh.px[(y - b[1]) as usize * (b[2] - b[0]) as usize..]
                    [..(b[2] - b[0]) as usize];
                for (i, o) in out.iter_mut().enumerate() {
                    let at = x + i as i32 - dx - b[0];
                    if at >= 0 && at < b[2] - b[0] && row[at as usize][3] > 0.0 {
                        *o = row[at as usize];
                    }
                }
            }
        }
        if let Some(b) = s.bbox {
            for (i, o) in out.iter_mut().enumerate() {
                let p = at(i);
                if p[0] < b[0] || p[0] > b[2] || p[1] < b[1] || p[1] > b[3] {
                    *o = [0.0; 4];
                }
            }
        }
    }
}

impl Placed {
    fn function(
        &self,
        point: &dyn Fn(usize) -> [f64; 2],
        domain: &[f64; 4],
        cov: &[f32],
        out: &mut [Px],
        scratch: &mut ShadeScratch,
    ) {
        let s = &*self.shading;
        let Some(funcs) = &s.funcs else {
            return;
        };
        let n = s.space.comps().clamp(1, COMPONENTS_MAX);
        // Only points inside the domain and under the shape cost anything.
        let mut which = [0usize; LANES];
        let mut xs = [0.0f64; LANES];
        let mut ys = [0.0f64; LANES];
        let mut results = vec![[0.0f64; LANES]; n];
        let mut k = 0;
        let programs: Option<Vec<_>> = funcs
            .0
            .iter()
            .map(|f| f.program().map(|p| (f, p)))
            .collect();
        let mut flush = |k: usize,
                         which: &[usize; LANES],
                         xs: &mut [f64; LANES],
                         ys: &mut [f64; LANES],
                         out: &mut [Px]| {
            if k == 0 {
                return;
            }
            // Idle lanes repeat the last point: they must not hold it up.
            for i in k..LANES {
                xs[i] = xs[k - 1];
                ys[i] = ys[k - 1];
            }
            let mut c = [0.0; COMPONENTS_MAX];
            if let Some(list) = &programs {
                let ins: [&[f64; LANES]; 2] = [xs, ys];
                if list.len() == 1 {
                    list[0]
                        .1
                        .eval_many(&mut scratch.machine, &ins, k, &mut results);
                } else {
                    for ((_, p), r) in list.iter().zip(&mut results) {
                        p.eval_many(&mut scratch.machine, &ins, k, std::slice::from_mut(r));
                    }
                }
                for i in 0..k {
                    for (j, c) in c[..n].iter_mut().enumerate() {
                        *c = if list.len() == 1 {
                            list[0].0.clamp_out(j, results[j][i])
                        } else {
                            list.get(j).map_or(0.0, |f| f.0.clamp_out(0, results[j][i]))
                        };
                    }
                    out[which[i]] = opaque(s.space.rgb(&c[..n]));
                }
            } else {
                for i in 0..k {
                    funcs.eval(&[xs[i], ys[i]], &mut c[..n]);
                    out[which[i]] = opaque(s.space.rgb(&c[..n]));
                }
            }
        };
        for (i, cov) in cov.iter().enumerate() {
            if *cov <= 0.0 {
                continue;
            }
            let q = point(i);
            if q[0] < domain[0] || q[0] > domain[1] || q[1] < domain[2] || q[1] > domain[3] {
                continue;
            }
            which[k] = i;
            xs[k] = q[0];
            ys[k] = q[1];
            k += 1;
            if k == LANES {
                flush(k, &which, &mut xs, &mut ys, out);
                k = 0;
            }
        }
        flush(k, &which, &mut xs, &mut ys, out);
    }

    // ------------------------------------------------------------ meshes

    fn paint_mesh(&self, m: &MeshData) -> Mesh {
        let s = &*self.shading;
        // A single ink is mixed as ink, not as the colors it makes: it counts
        // as a function of its amount.
        let one = s.funcs.is_some() || matches!(*s.space, Space::Tint(_)) && s.space.comps() == 1;
        // Color components per vertex: one parameter when there is a function.
        let comps = if one {
            1
        } else {
            s.space.comps().clamp(1, COMPONENTS_MAX)
        };
        let mut domain = [0.0, 1.0];
        if one && let Some(d) = m.decode.get(2) {
            domain = *d;
        }
        let ramp = one.then(|| s.ramp(domain));
        let mut bits = MeshBits {
            data: &m.data,
            pos: 0,
        };
        let mut canvas = Canvas {
            bounds: self.view,
            w: (self.view[2] - self.view[0]).max(0) as usize,
            px: Vec::new(),
            ramp,
        };
        if hollow(self.view) {
            return Mesh {
                bounds: self.view,
                px: Vec::new(),
            };
        }
        canvas
            .px
            .resize(canvas.w * (self.view[3] - self.view[1]) as usize, [0.0; 4]);
        let coord = |bits: &mut MeshBits<'_>, k: usize| {
            let max = if m.coord_bits == 32 {
                f64::from(u32::MAX)
            } else {
                ((1u64 << m.coord_bits) - 1) as f64
            };
            let d = m.decode[k];
            Some(d[0] + f64::from(bits.read(m.coord_bits)?) / max * (d[1] - d[0]))
        };
        let point = |bits: &mut MeshBits<'_>| {
            let x = coord(bits, 0)?;
            let y = coord(bits, 1)?;
            Some(self.matrix.apply([x, y]))
        };
        let color = |bits: &mut MeshBits<'_>| {
            let max = f64::from((1u32 << m.comp_bits) - 1);
            let mut c = [0.0; COMPONENTS_MAX];
            for (k, c) in c[..comps].iter_mut().enumerate() {
                let d = m.decode.get(2 + k).copied().unwrap_or([0.0, 1.0]);
                *c = d[0] + f64::from(bits.read(m.comp_bits)?) / max * (d[1] - d[0]);
            }
            if let Space::Lab { range: r, .. } = &*s.space
                && !one
            {
                // Mixed as they are, each from 0 to 1.
                let part =
                    |v: f64, a: f64, b: f64| ((v - a) / (b - a).max(1e-9)).clamp(0.0, 1.0) as f32;
                return Some([
                    part(c[0], 0.0, 100.0),
                    part(c[1], r[0], r[1]),
                    part(c[2], r[2], r[3]),
                ]);
            }
            Some(if one {
                // The parameter, from 0 to 1 along the ramp.
                let t = (c[0] - domain[0]) / (domain[1] - domain[0]);
                [t as f32, 0.0, 0.0]
            } else {
                s.space.rgb(&c[..comps])
            })
        };
        match m.kind {
            4 => {
                let mut tri: [Vertex; 3] = [Vertex::default(); 3];
                let mut have = 0;
                while let Some(flag) = bits.read(m.flag_bits) {
                    let (Some(p), Some(c)) = (point(&mut bits), color(&mut bits)) else {
                        break;
                    };
                    bits.align();
                    let v = Vertex { p, c };
                    if have < 3 || flag.trailing_zeros() >= 2 {
                        if have >= 3 {
                            have = 0;
                        }
                        tri[have] = v;
                        have += 1;
                        if have < 3 {
                            continue;
                        }
                    } else if flag & 3 == 1 {
                        tri = [tri[1], tri[2], v];
                    } else {
                        tri = [tri[0], tri[2], v];
                    }
                    canvas.triangle(&tri);
                }
            }
            5 => {
                let mut prev: Vec<Vertex> = Vec::new();
                loop {
                    let mut row = Vec::with_capacity(m.per_row);
                    for _ in 0..m.per_row {
                        let (Some(p), Some(c)) = (point(&mut bits), color(&mut bits)) else {
                            break;
                        };
                        bits.align();
                        row.push(Vertex { p, c });
                    }
                    if row.len() < m.per_row {
                        break;
                    }
                    if !prev.is_empty() {
                        for i in 1..m.per_row {
                            canvas.triangle(&[prev[i - 1], prev[i], row[i - 1]]);
                            canvas.triangle(&[prev[i], row[i], row[i - 1]]);
                        }
                    }
                    prev = row;
                }
            }
            _ => Self::patches(m, &mut bits, &mut canvas, point, color),
        }
        if let Space::Lab { range: r, .. } = &*s.space
            && !one
        {
            for p in canvas.px.iter_mut().filter(|p| p[3] > 0.0) {
                let [l, a, b] = [p[0], p[1], p[2]].map(f64::from);
                let (a, b) = (r[0] + a * (r[1] - r[0]), r[2] + b * (r[3] - r[2]));
                *p = opaque(s.space.rgb(&[l * 100.0, a, b]));
            }
        }
        Mesh {
            bounds: self.view,
            px: canvas.px,
        }
    }

    fn patches(
        m: &MeshData,
        bits: &mut MeshBits<'_>,
        canvas: &mut Canvas<'_>,
        point: impl Fn(&mut MeshBits<'_>) -> Option<[f64; 2]>,
        color: impl Fn(&mut MeshBits<'_>) -> Option<Rgb>,
    ) {
        let tensor = m.kind == 7;
        let total = if tensor { 16 } else { 12 };
        // The boundary points go around; the inner ones follow.
        let mut p = [[0.0; 2]; 16];
        let mut c = [[0.0; 3]; 4];
        let mut first = true;
        while let Some(flag) = bits.read(m.flag_bits) {
            let flag = if first { 0 } else { flag & 3 };
            first = false;
            let (mut at, mut ct) = (0, 0);
            if flag > 0 {
                let f = flag as usize;
                let q = p;
                let old = c;
                for (i, slot) in p[..4].iter_mut().enumerate() {
                    *slot = q[(3 * f + i) % 12];
                }
                c[0] = old[f];
                c[1] = old[(f + 1) % 4];
                at = 4;
                ct = 2;
            }
            let mut fine = true;
            for slot in &mut p[at..total] {
                match point(bits) {
                    Some(v) => *slot = v,
                    None => fine = false,
                }
            }
            for slot in &mut c[ct..4] {
                match color(bits) {
                    Some(v) => *slot = v,
                    None => fine = false,
                }
            }
            bits.align();
            if !fine {
                break;
            }
            // Into a grid: g[row][column], rows along the first side.
            let mut g = [[[0.0; 2]; 4]; 4];
            let around = [
                (0, 0),
                (0, 1),
                (0, 2),
                (0, 3),
                (1, 3),
                (2, 3),
                (3, 3),
                (3, 2),
                (3, 1),
                (3, 0),
                (2, 0),
                (1, 0),
                (1, 1),
                (1, 2),
                (2, 2),
                (2, 1),
            ];
            for (i, &(a, b)) in around.iter().enumerate().take(total) {
                g[a][b] = p[i];
            }
            if !tensor {
                for k in 0..2 {
                    let v = |a: usize, b: usize| g[a][b][k];
                    let i11 = (-4.0 * v(0, 0) + 6.0 * (v(0, 1) + v(1, 0))
                        - 2.0 * (v(0, 3) + v(3, 0))
                        + 3.0 * (v(3, 1) + v(1, 3))
                        - v(3, 3))
                        / 9.0;
                    let i12 = (-4.0 * v(0, 3) + 6.0 * (v(0, 2) + v(1, 3))
                        - 2.0 * (v(0, 0) + v(3, 3))
                        + 3.0 * (v(3, 2) + v(1, 0))
                        - v(3, 0))
                        / 9.0;
                    let i21 = (-4.0 * v(3, 0) + 6.0 * (v(3, 1) + v(2, 0))
                        - 2.0 * (v(3, 3) + v(0, 0))
                        + 3.0 * (v(0, 1) + v(2, 3))
                        - v(0, 3))
                        / 9.0;
                    let i22 = (-4.0 * v(3, 3) + 6.0 * (v(3, 2) + v(2, 3))
                        - 2.0 * (v(3, 0) + v(0, 3))
                        + 3.0 * (v(0, 2) + v(2, 0))
                        - v(0, 0))
                        / 9.0;
                    g[1][1][k] = i11;
                    g[1][2][k] = i12;
                    g[2][1][k] = i21;
                    g[2][2][k] = i22;
                }
            }
            canvas.patch(&g, &c);
        }
    }
}

struct MeshBits<'a> {
    data: &'a [u8],
    pos: usize,
}
impl MeshBits<'_> {
    fn read(&mut self, n: u32) -> Option<u32> {
        if n == 0 {
            return (self.pos < self.data.len() * 8).then_some(0);
        }
        let end = self.pos + n as usize;
        if end > self.data.len() * 8 {
            return None;
        }
        let mut v = 0u64;
        for b in &self.data[self.pos / 8..end.div_ceil(8)] {
            v = v << 8 | u64::from(*b);
        }
        v >>= (8 - end % 8) % 8;
        self.pos = end;
        Some((v & ((1u64 << n) - 1)) as u32)
    }
    const fn align(&mut self) {
        self.pos = self.pos.next_multiple_of(8);
    }
}

#[derive(Clone, Copy, Default)]
struct Vertex {
    p: [f64; 2],
    c: Rgb,
}

struct Canvas<'a> {
    bounds: Box4,
    w: usize,
    px: Vec<Px>,
    // For meshes whose color is a parameter of a function.
    ramp: Option<&'a [Rgb]>,
}

impl Canvas<'_> {
    // Paints the pixels whose centres are inside, borders included, so that
    // neighbours leave no gap.
    fn triangle(&mut self, t: &[Vertex; 3]) {
        let mut b = EMPTY;
        for v in t {
            grow(&mut b, v.p);
        }
        if !b.iter().all(|v| v.is_finite()) {
            return;
        }
        let r = outward(b, self.bounds);
        if hollow(r) {
            return;
        }
        let [a, bb, c] = [t[0].p, t[1].p, t[2].p];
        let area = (bb[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (bb[1] - a[1]);
        if area == 0.0 {
            return;
        }
        for y in r[1]..r[3] {
            let py = f64::from(y) + 0.5;
            // The span of centres on this row.
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for (p, q) in [(a, bb), (bb, c), (c, a)] {
                if (p[1] <= py) != (q[1] <= py) || p[1] == py || q[1] == py {
                    if p[1] == q[1] {
                        lo = lo.min(p[0]).min(q[0]);
                        hi = hi.max(p[0]).max(q[0]);
                    } else {
                        let k = (py - p[1]) / (q[1] - p[1]);
                        if (0.0..=1.0).contains(&k) {
                            let x = p[0] + (q[0] - p[0]) * k;
                            lo = lo.min(x);
                            hi = hi.max(x);
                        }
                    }
                }
            }
            if lo > hi {
                continue;
            }
            let x0 = ((lo - 0.5 - 1e-9).ceil().max(f64::from(r[0]))) as i32;
            let x1 = ((hi - 0.5 + 1e-9).floor().min(f64::from(r[2] - 1))) as i32;
            let row = (y - self.bounds[1]) as usize * self.w;
            for x in x0..=x1 {
                let px = f64::from(x) + 0.5;
                let u = ((px - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (py - a[1])) / area;
                let v = ((bb[0] - a[0]) * (py - a[1]) - (px - a[0]) * (bb[1] - a[1])) / area;
                let (u, v) = (u as f32, v as f32);
                let w = 1.0 - u - v;
                let col = [0, 1, 2]
                    .map(|k| (t[0].c[k] * w + t[1].c[k] * u + t[2].c[k] * v).clamp(0.0, 1.0));
                let col = self.ramp.map_or(col, |r| along(r, f64::from(col[0])));
                self.px[row + (x - self.bounds[0]) as usize] = opaque(col);
            }
        }
    }

    fn patch(&mut self, g: &[[[f64; 2]; 4]; 4], c: &[Rgb; 4]) {
        let mut b = EMPTY;
        for p in g.iter().flatten() {
            grow(&mut b, *p);
        }
        if !b.iter().all(|v| v.is_finite()) || hollow(outward(b, self.bounds)) {
            return;
        }
        // Fine enough that each cell is a few pixels.
        let len = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        let mut along = 0.0f64;
        let mut across = 0.0f64;
        for i in 0..4 {
            along = along.max((0..3).map(|j| len(g[i][j], g[i][j + 1])).sum());
            across = across.max((0..3).map(|j| len(g[j][i], g[j + 1][i])).sum());
        }
        let nu = (along / 4.0).ceil().clamp(4.0, 256.0) as usize;
        let nv = (across / 4.0).ceil().clamp(4.0, 256.0) as usize;
        let weights = |t: f64| {
            let u = 1.0 - t;
            [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t]
        };
        let mut prev: Vec<Vertex> = Vec::new();
        for j in 0..=nv {
            let v = j as f64 / nv as f64;
            let wv = weights(v);
            let mut row = Vec::with_capacity(nu + 1);
            for i in 0..=nu {
                let u = i as f64 / nu as f64;
                let wu = weights(u);
                let mut p = [0.0; 2];
                for (a, wv) in g.iter().zip(&wv) {
                    for (q, wu) in a.iter().zip(&wu) {
                        p[0] += q[0] * wv * wu;
                        p[1] += q[1] * wv * wu;
                    }
                }
                // Corners: c0 at the start, c1 at the end of the first
                // side, c2 opposite and c3 back at the start of the last.
                let (uf, vf) = (u as f32, v as f32);
                let col = [0, 1, 2].map(|k| {
                    let top = c[0][k] + (c[1][k] - c[0][k]) * uf;
                    let bottom = c[3][k] + (c[2][k] - c[3][k]) * uf;
                    top + (bottom - top) * vf
                });
                row.push(Vertex { p, c: col });
            }
            if !prev.is_empty() {
                for i in 1..=nu {
                    self.triangle(&[prev[i - 1], prev[i], row[i - 1]]);
                    self.triangle(&[prev[i], row[i], row[i - 1]]);
                }
            }
            prev = row;
        }
    }
}

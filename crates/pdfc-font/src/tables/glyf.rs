//! TrueType outlines: the `loca` and `glyf` tables (OpenType 1.9, "glyf —
//! Glyph Data", "loca — Index to Location"), simple and composite glyphs.

use crate::error::{FontError, Result};
use crate::limits::Limits;
use crate::outline::{OutlineSink, Rect, Transform};
use crate::reader::{f2dot14_at, i16_at, u8_at, u16_at, u32_at};

/// Simple glyph flag: the point is on the curve.
pub(crate) const ON_CURVE: u8 = 0x01;
/// Simple glyph flag: the x delta is one byte.
pub(crate) const X_SHORT: u8 = 0x02;
/// Simple glyph flag: the y delta is one byte.
pub(crate) const Y_SHORT: u8 = 0x04;
/// Simple glyph flag: the next byte repeats this flag.
pub(crate) const REPEAT: u8 = 0x08;
/// Simple glyph flag: x is positive (short) or unchanged (long).
pub(crate) const X_SAME_OR_POSITIVE: u8 = 0x10;
/// Simple glyph flag: y is positive (short) or unchanged (long).
pub(crate) const Y_SAME_OR_POSITIVE: u8 = 0x20;

/// Composite flag: arguments are 16-bit.
pub(crate) const ARG_WORDS: u16 = 0x0001;
/// Composite flag: arguments are an x/y offset (not point numbers).
pub(crate) const ARGS_XY: u16 = 0x0002;
/// Composite flag: one uniform scale follows.
pub(crate) const HAVE_SCALE: u16 = 0x0008;
/// Composite flag: another component follows.
pub(crate) const MORE_COMPONENTS: u16 = 0x0020;
/// Composite flag: separate x and y scales follow.
pub(crate) const HAVE_XY_SCALE: u16 = 0x0040;
/// Composite flag: a 2x2 matrix follows.
pub(crate) const HAVE_TWO_BY_TWO: u16 = 0x0080;
/// Composite flag: instructions follow the last component.
pub(crate) const HAVE_INSTRUCTIONS: u16 = 0x0100;

/// Where `loca` and `glyf` live in the font data.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Glyf {
    /// Absolute offset of `loca`.
    loca: usize,
    /// Whether `loca` holds 32-bit offsets.
    long: bool,
    /// Absolute offset of `glyf`.
    table_at: usize,
    /// Length of `glyf`.
    table_len: usize,
    /// Number of glyphs (from `maxp`), limited to what `loca` holds.
    num_glyphs: u16,
}

/// One component of a composite glyph.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Component {
    /// Flags word.
    pub(crate) flags: u16,
    /// Component glyph.
    pub(crate) glyph: u16,
    /// Offset of the glyph-index field within the glyph data (so a
    /// subsetter can rewrite it).
    pub(crate) glyph_field: usize,
    /// Placement transform (point-matching arguments give no offset).
    pub(crate) transform: Transform,
}

impl Glyf {
    /// Describes the tables; `loca_len` bounds the glyph count.
    pub(crate) fn new(
        loca: (usize, usize),
        glyf: (usize, usize),
        long: bool,
        num_glyphs: u16,
    ) -> Result<Self> {
        let entry = if long { 4 } else { 2 };
        let max_glyphs = (loca.1 / entry).saturating_sub(1);
        if max_glyphs == 0 {
            return Err(FontError::Invalid("loca table too short"));
        }
        Ok(Self {
            loca: loca.0,
            long,
            table_at: glyf.0,
            table_len: glyf.1,
            num_glyphs: num_glyphs.min(max_glyphs.min(usize::from(u16::MAX)) as u16),
        })
    }

    /// The byte range of glyph `gid` within `glyf`, relative to `glyf`.
    #[inline]
    pub(crate) fn range(&self, data: &[u8], gid: u16) -> Result<std::ops::Range<usize>> {
        if gid >= self.num_glyphs {
            return Err(FontError::GlyphOutOfRange(gid));
        }
        let i = usize::from(gid);
        let (start, end) = if self.long {
            (
                u32_at(data, self.loca + 4 * i)? as usize,
                u32_at(data, self.loca + 4 * i + 4)? as usize,
            )
        } else {
            (
                2 * usize::from(u16_at(data, self.loca + 2 * i)?),
                2 * usize::from(u16_at(data, self.loca + 2 * i + 2)?),
            )
        };
        if start > end || end > self.table_len {
            return Err(FontError::Invalid("loca offsets"));
        }
        Ok(start..end)
    }

    /// The data of glyph `gid`; empty for glyphs without an outline.
    #[inline]
    pub(crate) fn glyph_data<'d>(&self, data: &'d [u8], gid: u16) -> Result<&'d [u8]> {
        let r = self.range(data, gid)?;
        Ok(&data[self.table_at + r.start..self.table_at + r.end])
    }

    /// The bounding box stored in the glyph header.
    pub(crate) fn header_bbox(&self, data: &[u8], gid: u16) -> Result<Option<Rect>> {
        let g = self.glyph_data(data, gid)?;
        if g.is_empty() {
            return Ok(None);
        }
        Ok(Some(Rect {
            x_min: i16_at(g, 2)?,
            y_min: i16_at(g, 4)?,
            x_max: i16_at(g, 6)?,
            y_max: i16_at(g, 8)?,
        }))
    }

    /// Draws glyph `gid` into `sink`, moved right by `x_shift` font units,
    /// returning the box of every point drawn (control points included) or
    /// `None` for an empty glyph.
    pub(crate) fn outline<S: OutlineSink + ?Sized>(
        &self,
        data: &[u8],
        gid: u16,
        x_shift: i16,
        sink: &mut S,
        limits: &Limits,
    ) -> Result<Option<Rect>> {
        let mut pen = Pen {
            sink,
            transform: Transform {
                e: f32::from(x_shift),
                ..Transform::IDENTITY
            },
            identity: true,
            x_min: f32::MAX,
            y_min: f32::MAX,
            x_max: f32::MIN,
            y_max: f32::MIN,
        };
        let mut budget = Budget {
            components: limits.max_composite_components,
            points: limits.max_glyph_points,
        };
        self.draw(data, gid, &mut pen, 0, &mut budget, limits)?;
        Ok(pen.rect())
    }

    /// Draws one glyph (recursing into components) with `pen`.
    fn draw<S: OutlineSink + ?Sized>(
        &self,
        data: &[u8],
        gid: u16,
        pen: &mut Pen<'_, S>,
        depth: usize,
        budget: &mut Budget,
        limits: &Limits,
    ) -> Result<()> {
        if depth > limits.max_composite_depth {
            return Err(FontError::LimitExceeded("composite glyph depth"));
        }
        let g = self.glyph_data(data, gid)?;
        if g.is_empty() {
            return Ok(());
        }
        let contours = i16_at(g, 0)?;
        if contours > 0 {
            return draw_simple(g, contours as u16, pen, budget);
        }
        if contours == 0 {
            return Ok(());
        }
        let parent = pen.transform;
        let mut at = 10;
        loop {
            if budget.components == 0 {
                return Err(FontError::LimitExceeded("composite components"));
            }
            budget.components -= 1;
            let (component, next) = read_component(g, at)?;
            // Components whose glyph is missing or empty draw nothing.
            if component.glyph < self.num_glyphs {
                pen.set_transform(parent.then_inner(&component.transform));
                self.draw(data, component.glyph, pen, depth + 1, budget, limits)?;
            }
            if component.flags & MORE_COMPONENTS == 0 {
                break;
            }
            at = next;
        }
        pen.set_transform(parent);
        Ok(())
    }

    /// Calls `f` for every component of composite glyph data `g`.
    pub(crate) fn components(g: &[u8], mut f: impl FnMut(&Component)) -> Result<usize> {
        if g.len() < 10 || i16_at(g, 0)? >= 0 {
            return Ok(0);
        }
        let mut at = 10;
        // Each component takes at least four bytes, which bounds the loop.
        for _ in 0..g.len() / 4 {
            let (component, next) = read_component(g, at)?;
            f(&component);
            at = next;
            if component.flags & MORE_COMPONENTS == 0 {
                return Ok(at);
            }
        }
        Err(FontError::Invalid("composite glyph never ends"))
    }
}

/// Remaining work allowed for one outline call.
struct Budget {
    components: usize,
    points: usize,
}

/// Reads the component record at `at`; returns it and the next offset.
fn read_component(g: &[u8], at: usize) -> Result<(Component, usize)> {
    let flags = u16_at(g, at)?;
    let glyph = u16_at(g, at + 2)?;
    let mut t = Transform::IDENTITY;
    let mut p = at + 4;
    if flags & ARG_WORDS != 0 {
        if flags & ARGS_XY != 0 {
            t.e = f32::from(i16_at(g, p)?);
            t.f = f32::from(i16_at(g, p + 2)?);
        }
        p += 4;
    } else {
        if flags & ARGS_XY != 0 {
            t.e = f32::from(u8_at(g, p)? as i8);
            t.f = f32::from(u8_at(g, p + 1)? as i8);
        }
        p += 2;
    }
    if flags & HAVE_TWO_BY_TWO != 0 {
        t.a = f2dot14_at(g, p)?;
        t.b = f2dot14_at(g, p + 2)?;
        t.c = f2dot14_at(g, p + 4)?;
        t.d = f2dot14_at(g, p + 6)?;
        p += 8;
    } else if flags & HAVE_XY_SCALE != 0 {
        t.a = f2dot14_at(g, p)?;
        t.d = f2dot14_at(g, p + 2)?;
        p += 4;
    } else if flags & HAVE_SCALE != 0 {
        t.a = f2dot14_at(g, p)?;
        t.d = t.a;
        p += 2;
    }
    let component = Component {
        flags,
        glyph,
        glyph_field: at + 2,
        transform: t,
    };
    Ok((component, p))
}

/// Applies the current transform, tracks the bounding box and forwards
/// segments to the sink.
struct Pen<'s, S: OutlineSink + ?Sized> {
    sink: &'s mut S,
    transform: Transform,
    /// The transform only translates.
    identity: bool,
    x_min: f32,
    y_min: f32,
    x_max: f32,
    y_max: f32,
}

impl<S: OutlineSink + ?Sized> Pen<'_, S> {
    #[allow(clippy::float_cmp)] // exact identity test
    fn set_transform(&mut self, t: Transform) {
        self.transform = t;
        self.identity = t.a == 1.0 && t.b == 0.0 && t.c == 0.0 && t.d == 1.0;
    }

    /// Transforms a point; under a scaling transform also extends the box
    /// (under a translation, [`draw_simple`] tracks the box in integers).
    #[inline(always)]
    fn map<const T: bool>(&mut self, x: f32, y: f32) -> (f32, f32) {
        if T {
            return (x + self.transform.e, y + self.transform.f);
        }
        let (x, y) = self.transform.apply(x, y);
        self.x_min = self.x_min.min(x);
        self.y_min = self.y_min.min(y);
        self.x_max = self.x_max.max(x);
        self.y_max = self.y_max.max(y);
        (x, y)
    }

    /// Extends the box by an integer box moved by the current translation.
    fn include(&mut self, b: &IntBox) {
        if b.x_min > b.x_max {
            return;
        }
        let (e, f) = (self.transform.e, self.transform.f);
        self.x_min = self.x_min.min(f32::from(b.x_min) + e);
        self.y_min = self.y_min.min(f32::from(b.y_min) + f);
        self.x_max = self.x_max.max(f32::from(b.x_max) + e);
        self.y_max = self.y_max.max(f32::from(b.y_max) + f);
    }

    #[inline(always)]
    fn move_to<const T: bool>(&mut self, p: Point) {
        let (x, y) = self.map::<T>(p.x, p.y);
        self.sink.move_to(x, y);
    }

    #[inline(always)]
    fn line_to<const T: bool>(&mut self, p: Point) {
        let (x, y) = self.map::<T>(p.x, p.y);
        self.sink.line_to(x, y);
    }

    #[inline(always)]
    fn quad_to<const T: bool>(&mut self, c: Point, p: Point) {
        let (cx, cy) = self.map::<T>(c.x, c.y);
        let (x, y) = self.map::<T>(p.x, p.y);
        self.sink.quad_to(cx, cy, x, y);
    }

    /// The box of everything drawn, truncated to whole units.
    fn rect(&self) -> Option<Rect> {
        if self.x_min > self.x_max {
            return None;
        }
        let to_i16 = |v: f32| -> Option<i16> {
            (v >= f32::from(i16::MIN) && v <= f32::from(i16::MAX)).then_some(v as i16)
        };
        Some(Rect {
            x_min: to_i16(self.x_min)?,
            y_min: to_i16(self.y_min)?,
            x_max: to_i16(self.x_max)?,
            y_max: to_i16(self.y_max)?,
        })
    }
}

/// A bounding box in font units.
struct IntBox {
    x_min: i16,
    y_min: i16,
    x_max: i16,
    y_max: i16,
}

impl IntBox {
    const EMPTY: Self = Self {
        x_min: i16::MAX,
        y_min: i16::MAX,
        x_max: i16::MIN,
        y_max: i16::MIN,
    };

    #[inline(always)]
    fn add(&mut self, x: i16, y: i16) {
        self.x_min = self.x_min.min(x);
        self.y_min = self.y_min.min(y);
        self.x_max = self.x_max.max(x);
        self.y_max = self.y_max.max(y);
    }
}

/// A point in glyph space.
#[derive(Clone, Copy, Debug)]
struct Point {
    x: f32,
    y: f32,
}

impl Point {
    #[inline(always)]
    fn mid(self, other: Self) -> Self {
        Self {
            x: self.x + 0.5 * (other.x - self.x),
            y: self.y + 0.5 * (other.y - self.y),
        }
    }
}

/// Turns the on/off-curve points of one contour into segments: runs of
/// off-curve points get implied on-curve midpoints, and a contour that
/// starts off the curve begins at the first on-curve point (real or
/// implied).
struct Contour {
    /// `start` is set: the first on-curve point (real or implied).
    started: bool,
    start: Point,
    /// `first_off` is set: the contour's first point was off the curve.
    has_first_off: bool,
    first_off: Point,
    /// `pending` is set: an off-curve control point awaits its end point.
    has_pending: bool,
    pending: Point,
}

impl Contour {
    const NEW: Self = Self {
        started: false,
        start: Point { x: 0.0, y: 0.0 },
        has_first_off: false,
        first_off: Point { x: 0.0, y: 0.0 },
        has_pending: false,
        pending: Point { x: 0.0, y: 0.0 },
    };

    #[inline(always)]
    fn push<const T: bool, S: OutlineSink + ?Sized>(
        &mut self,
        pen: &mut Pen<'_, S>,
        p: Point,
        on: bool,
    ) {
        if self.started {
            if self.has_pending {
                let c = self.pending;
                if on {
                    self.has_pending = false;
                    pen.quad_to::<T>(c, p);
                } else {
                    self.pending = p;
                    pen.quad_to::<T>(c, c.mid(p));
                }
            } else if on {
                pen.line_to::<T>(p);
            } else {
                self.has_pending = true;
                self.pending = p;
            }
            return;
        }
        if on {
            self.started = true;
            self.start = p;
            pen.move_to::<T>(p);
        } else if self.has_first_off {
            let m = self.first_off.mid(p);
            self.started = true;
            self.start = m;
            self.has_pending = true;
            self.pending = p;
            pen.move_to::<T>(m);
        } else {
            self.has_first_off = true;
            self.first_off = p;
        }
    }

    #[inline]
    fn finish<const T: bool, S: OutlineSink + ?Sized>(&mut self, pen: &mut Pen<'_, S>) {
        if self.has_first_off && self.has_pending {
            self.has_pending = false;
            let last = self.pending;
            pen.quad_to::<T>(last, last.mid(self.first_off));
        }
        if self.started {
            if self.has_first_off {
                pen.quad_to::<T>(self.first_off, self.start);
            } else if self.has_pending {
                pen.quad_to::<T>(self.pending, self.start);
            } else {
                pen.line_to::<T>(self.start);
            }
        }
        *self = Self::NEW;
        pen.sink.close();
    }
}

/// Byte sizes of the x (low nibble) and y (high nibble) coordinate of a
/// point with each flag byte.
const COORD_SIZES: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut f = 0;
    while f < 256 {
        let flag = f as u8;
        let x = if flag & X_SHORT != 0 {
            1
        } else if flag & X_SAME_OR_POSITIVE != 0 {
            0
        } else {
            2
        };
        let y = if flag & Y_SHORT != 0 {
            1
        } else if flag & Y_SAME_OR_POSITIVE != 0 {
            0
        } else {
            2
        };
        t[f] = x | (y << 4);
        f += 1;
    }
    t
};

const COORD_ADVANCES: [u64; 256] = {
    let mut advances = [0; 256];
    let mut i = 0;
    while i < advances.len() {
        let s = COORD_SIZES[i] as u64;
        advances[i] = (s & 15) | ((s >> 4) << 32);
        i += 1;
    }
    advances
};

/// Byte lengths of the x and y coordinate arrays and the offset just past
/// the flags, found by scanning `points` flags from `at`.
fn scan_flags(g: &[u8], at: usize, points: usize) -> Result<(usize, usize, usize)> {
    let flags = g.get(at..).ok_or(FontError::Truncated)?;
    let mut sizes = 0u64;
    let mut seen = 0usize;
    let mut i = 0usize;
    while seen < points {
        let flag = *flags.get(i).ok_or(FontError::Truncated)?;
        i += 1;
        let mut count = 1usize;
        if flag & REPEAT != 0 {
            count += usize::from(*flags.get(i).ok_or(FontError::Truncated)?);
            i += 1;
            count = count.min(points - seen);
        }
        seen += count;
        // x sizes accumulate in the low 32 bits, y sizes in the high bits
        // (at most 2 * 65535 bytes each).
        sizes += count as u64 * COORD_ADVANCES[usize::from(flag)];
    }
    Ok((
        at + i,
        (sizes & 0xFFFF_FFFF) as usize,
        (sizes >> 32) as usize,
    ))
}

/// Draws a simple glyph with `contours` contours.
fn draw_simple<S: OutlineSink + ?Sized>(
    g: &[u8],
    contours: u16,
    pen: &mut Pen<'_, S>,
    budget: &mut Budget,
) -> Result<()> {
    if pen.identity {
        draw_simple_with::<true, S>(g, contours, pen, budget)
    } else {
        draw_simple_with::<false, S>(g, contours, pen, budget)
    }
}

/// [`draw_simple`] for a translating (`T`) or general transform.
fn draw_simple_with<const T: bool, S: OutlineSink + ?Sized>(
    g: &[u8],
    contours: u16,
    pen: &mut Pen<'_, S>,
    budget: &mut Budget,
) -> Result<()> {
    let contours = usize::from(contours);
    let ends_at = 10;
    let last_end = u16_at(g, ends_at + 2 * (contours - 1))?;
    let points = usize::from(last_end) + 1;
    if points == 1 {
        return Ok(());
    }
    if points > budget.points {
        return Err(FontError::LimitExceeded("glyph points"));
    }
    budget.points -= points;
    let instructions = usize::from(u16_at(g, ends_at + 2 * contours)?);
    let flags_at = ends_at + 2 * contours + 2 + instructions;
    let (x_at, x_len, y_len) = scan_flags(g, flags_at, points)?;
    let y_at = x_at + x_len;
    if y_at + y_len > g.len() {
        return Err(FontError::Truncated);
    }
    let mut walk = PointWalk {
        g,
        flag_at: flags_at,
        flag: 0,
        repeat: 0,
        x_at,
        y_at,
        x: 0,
        y: 0,
    };
    // Every drawn point lies in the box of the contour points, except
    // that a contour of one off-curve point draws nothing.
    let mut bbox = IntBox::EMPTY;
    let mut contour = Contour::NEW;
    let mut drawn = 0usize;
    let mut prev_end: Option<u16> = None;
    for c in 0..contours {
        let end = u16_at(g, ends_at + 2 * c)?;
        let len = match prev_end {
            None => usize::from(end) + 1,
            Some(prev) => usize::from(end.saturating_sub(prev)),
        };
        prev_end = Some(end);
        let len = len.min(points - drawn);
        drawn += len;
        let track = T && len > 1;
        for _ in 0..len {
            let (x, y, on) = walk.next();
            if track || (T && on) {
                bbox.add(x, y);
            }
            contour.push::<T, S>(
                pen,
                Point {
                    x: f32::from(x),
                    y: f32::from(y),
                },
                on,
            );
        }
        if len > 0 {
            contour.finish::<T, S>(pen);
        }
    }
    if T {
        pen.include(&bbox);
    }
    Ok(())
}

/// Decodes flags and coordinates of a simple glyph whose arrays were
/// already bounds-checked by [`scan_flags`].
struct PointWalk<'g> {
    g: &'g [u8],
    flag_at: usize,
    flag: u8,
    repeat: u8,
    x_at: usize,
    y_at: usize,
    x: i16,
    y: i16,
}

impl PointWalk<'_> {
    #[inline(always)]
    fn next(&mut self) -> (i16, i16, bool) {
        if self.repeat > 0 {
            self.repeat -= 1;
        } else {
            self.flag = self.g.get(self.flag_at).copied().unwrap_or(0);
            self.flag_at += 1;
            if self.flag & REPEAT != 0 {
                self.repeat = self.g.get(self.flag_at).copied().unwrap_or(0);
                self.flag_at += 1;
            }
        }
        let f = self.flag;
        let sizes = COORD_SIZES[usize::from(f)];
        let dx = delta(
            self.g,
            self.x_at,
            f & X_SHORT != 0,
            f & X_SAME_OR_POSITIVE != 0,
        );
        self.x_at += usize::from(sizes & 0x0F);
        let dy = delta(
            self.g,
            self.y_at,
            f & Y_SHORT != 0,
            f & Y_SAME_OR_POSITIVE != 0,
        );
        self.y_at += usize::from(sizes >> 4);
        self.x = self.x.wrapping_add(dx);
        self.y = self.y.wrapping_add(dy);
        (self.x, self.y, f & ON_CURVE != 0)
    }
}

/// One coordinate delta read at `at` (computed without branches on the
/// flag bits; bytes past the data read as zero).
#[inline(always)]
fn delta(g: &[u8], at: usize, short: bool, same_or_positive: bool) -> i16 {
    let [b0, b1] = match g.get(at..at + 2) {
        Some(pair) => [pair[0], pair[1]],
        None => [g.get(at).copied().unwrap_or(0), 0],
    };
    let long = i16::from_be_bytes([b0, b1]);
    let negative = i16::from(!same_or_positive);
    // `(v ^ -1) + 1 == -v`; `(v ^ 0) + 0 == v`.
    let short_value = (i16::from(b0) ^ -negative) + negative;
    let long_value = long & (i16::from(same_or_positive) - 1);
    if short { short_value } else { long_value }
}

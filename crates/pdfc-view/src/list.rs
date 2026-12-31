//! The display list: what a page paints, in device space and in order.
use crate::color::Rgb;
use crate::edges::{Speck, StrokeStyle, Traced};
use crate::path::{Matrix, Path, Verb};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Rows of pixels painted together.
pub(crate) const BAND_ROWS: i32 = 32;

/// A pixel: premultiplied red, green, blue and alpha.
pub(crate) type Px = [f32; 4];

/// A box of pixels: x0, y0, x1, y1.
pub(crate) type Box4 = [i32; 4];

pub(crate) fn meet(a: Box4, b: Box4) -> Box4 {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}
pub(crate) const fn hollow(b: Box4) -> bool {
    b[0] >= b[2] || b[1] >= b[3]
}
/// The pixels a box in device space touches, limited to `within`.
pub(crate) fn outward(b: [f64; 4], within: Box4) -> Box4 {
    let lo = |v: f64, k: usize| {
        let v = v.floor();
        if v > f64::from(within[k]) {
            v.min(f64::from(i32::MAX)) as i32
        } else {
            within[k]
        }
    };
    let hi = |v: f64, k: usize| {
        let v = v.ceil();
        if v < f64::from(within[k]) {
            v.max(f64::from(i32::MIN)) as i32
        } else {
            within[k]
        }
    };
    [lo(b[0], 0), lo(b[1], 1), hi(b[2], 2), hi(b[3], 3)]
}

/// A number no other object of this process has.
pub(crate) fn fresh_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    /// Whether twice as much of a color can do more or less than twice as
    /// much.
    pub(crate) const fn bends(self) -> bool {
        !matches!(
            self,
            Self::Normal | Self::Multiply | Self::Screen | Self::Exclusion
        )
    }
}

/// Working memory of the shaders of one thread.
#[derive(Default)]
pub(crate) struct ShadeScratch {
    pub(crate) machine: crate::psfunc::Machine,
    /// How far what is painted has moved from where it was laid out.
    pub(crate) shift: [f64; 2],
    /// For shaders that paint lists of their own.
    pub(crate) painter: Option<Box<crate::paint::Painter>>,
    /// Rows of patterns painted last, by pattern and place.
    pub(crate) strips: Vec<((u64, usize), Vec<Px>)>,
    /// Samples along each side of a pixel, where pixels that were drawn
    /// before are only mended; 0 otherwise.
    pub(crate) mended: i32,
    /// The colors in the middles of a row of those pixels, as far as they
    /// are known, for the shape that is painted now.
    pub(crate) middles: (i32, Vec<Option<Px>>),
    /// The box of the shape that is painted now, moved.
    pub(crate) wanted: Box4,
    /// Parts of patterns that are not where a whole pixel is: of which, how
    /// far from it, the box and what is in it.
    pub(crate) parts: Vec<(u64, [f64; 2], Box4, Vec<Px>)>,
    pub(crate) images: Vec<crate::image::Cursor>,
    /// The row of a texture seen last, by texture and place.
    pub(crate) line: ((u64, u64), Vec<Px>),
    pub(crate) mask: Vec<u8>,
    pub(crate) stencil: Vec<f32>,
}

/// Colors that change from pixel to pixel.
pub(crate) trait Shade: Send + Sync {
    /// Work worth doing once, before the rows are asked for.
    fn prepare(&self) {}
    /// Premultiplied colors of the pixels from `x` on in row `y`. Pixels
    /// with no coverage may be left alone.
    fn row(&self, x: i32, y: i32, cov: &[f32], out: &mut [Px], scratch: &mut ShadeScratch);
    /// Whether a pixel has the color of its middle, however it changes within.
    fn by_middles(&self) -> bool {
        false
    }
    /// The same as copies of a list, for shapes that cover the whole view.
    fn copies(&self) -> Option<Copies> {
        None
    }
    /// Writes the same pixels as bytes, if all of them are opaque.
    fn bytes(&self, _x: i32, _y: i32, _out: &mut [u8], _scratch: &mut ShadeScratch) -> bool {
        false
    }
    /// For a single color seen through a mask: the color, and in `out` how
    /// much of it shows.
    fn mask(&self, _x: i32, _y: i32, _out: &mut [u8], _scratch: &mut ShadeScratch) -> Option<Rgb> {
        None
    }
}

#[derive(Clone)]
pub(crate) enum Paint {
    Solid(Rgb),
    Shader(Arc<dyn Shade>),
}

impl fmt::Debug for Paint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Solid(c) => f.debug_tuple("Solid").field(c).finish(),
            Self::Shader(_) => f.write_str("Shader"),
        }
    }
}

/// Part of a batch's path arena.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Geom {
    pub(crate) verbs: [u32; 2],
    pub(crate) pts: [u32; 2],
    pub(crate) matrix: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Glyph {
    pub(crate) outline: Arc<Path>,
    pub(crate) x: f64,
    pub(crate) y: f64,
}

#[derive(Debug)]
pub(crate) enum Shape {
    /// The whole clip.
    All,
    /// An upright rectangle in pixels.
    Rect([f64; 4]),
    Fill {
        geom: Geom,
        even_odd: bool,
        edges: OnceLock<Traced>,
    },
    Stroke {
        geom: Geom,
        style: u32,
        edges: OnceLock<Traced>,
    },
    /// Glyphs filled one by one; the matrix places them but for their
    /// position.
    Glyphs {
        range: [u32; 2],
        matrix: u32,
    },
    /// Shapes far smaller than a pixel.
    Dots([u32; 2]),
    Push(Box<Group>),
    Pop,
    /// Another list painted at each of these offsets.
    Copies(Box<Copies>),
}

pub(crate) struct Copies {
    pub(crate) list: Arc<List>,
    /// How many items all copies are.
    pub(crate) work: u64,
    pub(crate) at: Vec<[f64; 2]>,
    /// The box one copy covers.
    pub(crate) bounds: [f64; 4],
}

impl fmt::Debug for Copies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Copies")
            .field("at", &self.at.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub(crate) isolated: bool,
    pub(crate) knockout: bool,
    /// Something inside blends with what lies under the group.
    pub(crate) sees_backdrop: bool,
}

#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) bounds: Box4,
    pub(crate) look: u32,
    pub(crate) shape: Shape,
}

/// How an item is painted, shared by the items that follow each other.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    pub(crate) paint: Paint,
    pub(crate) alpha: f32,
    pub(crate) blend: Blend,
    /// Which of the clips of the batch.
    pub(crate) clip: u32,
    pub(crate) mask: Option<Arc<SoftMask>>,
}

/// A clip: an upright rectangle and possibly a chain of other shapes.
#[derive(Clone, Debug)]
pub(crate) struct Clip {
    pub(crate) rect: [f64; 4],
    pub(crate) chain: Option<Arc<ClipNode>>,
}

#[derive(Debug)]
pub(crate) enum ClipShape {
    Path {
        path: Path,
        matrix: Matrix,
        even_odd: bool,
    },
    /// The union of glyphs.
    Glyphs(Vec<(Arc<Path>, Matrix)>),
}

#[derive(Debug)]
pub(crate) struct ClipNode {
    pub(crate) id: u64,
    pub(crate) parent: Option<Arc<Self>>,
    pub(crate) shape: Arc<(ClipShape, OnceLock<Traced>)>,
}

impl Clip {
    pub(crate) fn is(&self, other: &Self) -> bool {
        let chain = |c: &Self| c.chain.as_ref().map(Arc::as_ptr);
        self.rect == other.rect && chain(self) == chain(other)
    }

    /// The same clip, but counted apart. Threads that count the same thing
    /// all the time wait for each other.
    pub(crate) fn apart(&self) -> Self {
        let own = |n: &Arc<ClipNode>| {
            Arc::new(ClipNode {
                id: n.id,
                parent: n.parent.clone(),
                shape: n.shape.clone(),
            })
        };
        Self {
            rect: self.rect,
            chain: self.chain.as_ref().map(own),
        }
    }
}

impl Drop for ClipNode {
    // A chain can be a hundred thousand long: free it without recursion.
    fn drop(&mut self) {
        let mut next = self.parent.take();
        while let Some(node) = next {
            next = Arc::into_inner(node).and_then(|mut n| n.parent.take());
        }
    }
}

pub(crate) struct SoftMask {
    pub(crate) id: u64,
    pub(crate) list: Arc<List>,
    pub(crate) luminosity: bool,
    /// The color under the group, for luminosity.
    pub(crate) backdrop: Rgb,
    pub(crate) transfer: Option<Box<[f32; 257]>>,
}

impl fmt::Debug for SoftMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoftMask")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(crate) struct Pen {
    pub(crate) style: StrokeStyle,
    /// Share of ink of dashes too fine to draw.
    pub(crate) ink: f32,
}

/// A run of items with the arenas they point into.
#[derive(Default)]
pub(crate) struct Batch {
    pub(crate) verbs: Vec<Verb>,
    pub(crate) pts: Vec<[f64; 2]>,
    pub(crate) matrices: Vec<Matrix>,
    pub(crate) pens: Vec<Arc<Pen>>,
    pub(crate) glyphs: Vec<Glyph>,
    pub(crate) dots: Vec<Speck>,
    pub(crate) looks: Vec<Look>,
    pub(crate) clips: Vec<Clip>,
    pub(crate) items: Vec<Item>,
    pub(crate) shaders: Vec<Arc<dyn Shade>>,
}

impl Batch {
    /// Empties it, for the next batch to use its memory.
    pub(crate) fn clear(&mut self) {
        self.verbs.clear();
        self.pts.clear();
        self.matrices.clear();
        self.pens.clear();
        self.glyphs.clear();
        self.dots.clear();
        self.looks.clear();
        self.clips.clear();
        self.items.clear();
        self.shaders.clear();
    }

    /// The number of a clip, which is not counted again when it is the last
    /// one.
    pub(crate) fn clip(&mut self, clip: &Clip) -> u32 {
        if !self.clips.last().is_some_and(|c| c.is(clip)) {
            self.clips.push(clip.clone());
        }
        self.clips.len() as u32 - 1
    }

    pub(crate) fn verbs_of(&self, g: &Geom) -> &[Verb] {
        &self.verbs[g.verbs[0] as usize..g.verbs[1] as usize]
    }
    pub(crate) fn pts_of(&self, g: &Geom) -> &[[f64; 2]] {
        &self.pts[g.pts[0] as usize..g.pts[1] as usize]
    }
}

/// A whole display list, for what is painted more than once.
#[derive(Default)]
pub(crate) struct List {
    pub(crate) batches: Vec<Batch>,
}

impl List {
    /// How many items painting it means, and whether some of them are copies
    /// of other lists.
    pub(crate) fn work(&self) -> (u64, bool) {
        let items = self.batches.iter().flat_map(|b| &b.items);
        items.fold((0, false), |(work, nested), i| match &i.shape {
            Shape::Copies(c) => (work.saturating_add(c.work), true),
            _ => (work.saturating_add(1), nested),
        })
    }
}

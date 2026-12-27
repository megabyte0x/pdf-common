//! The drawing surface: fills, strokes, images, clipping and transparency
//! groups on a premultiplied RGBA pixmap.

use std::sync::Arc;

use crate::blend::{BlendMode, Cov, blend_row, composite_f32, px_from_f32, px_to_f32};
use crate::color::{Color, unit};
use crate::flatten::{Expansion, flatten, vertex_count};
use crate::geom::{IntRect, Rect, Transform};
use crate::path::{FillRule, Path, PathBuilder};
use crate::pixmap::{Error, Mask, Pixmap, div255};
use crate::raster::{Blitter, Rasterizer};
use crate::sample::{FilterQuality, Sampler, SpreadMode};
use crate::shader::{ImagePattern, Shader, ShaderCtx};
use crate::stroke::{Stroke, Stroker};

/// Largest distance, in device pixels, between a curve and its
/// flattened polyline.
pub const FLATTEN_TOLERANCE_PX: f32 = 0.1;
/// Most transparency groups that can be open at once.
pub const GROUP_DEPTH_MAX: usize = 64;
/// Budget for the clip masks held by the save stack; beyond it a clip path
/// only narrows the clip to its bounding box.
pub const CLIP_MASK_BYTES_MAX: usize = 1 << 29;

/// How to paint: colour source, opacity, blend mode, anti-aliasing and soft
/// mask (the PDF graphics state parameters `ca`/`CA`, `BM`, `SMask`).
#[derive(Clone, Debug)]
pub struct Paint<'a> {
    /// Colour source.
    pub shader: Shader<'a>,
    /// Constant opacity in `0..=1`.
    pub alpha: f32,
    /// Blend mode.
    pub blend_mode: BlendMode,
    /// Anti-aliased edges (exact area coverage) or pixel-centre sampling.
    pub anti_alias: bool,
    /// Soft mask in device space, anchored at the canvas origin; pixels
    /// outside it count as 0, so it normally has the canvas size.
    pub soft_mask: Option<&'a Mask>,
}

impl Default for Paint<'_> {
    fn default() -> Self {
        Self::solid(Color::BLACK)
    }
}

impl Paint<'_> {
    /// An opaque, anti-aliased, normal-blended solid colour.
    #[must_use]
    pub fn solid(color: Color) -> Self {
        Self {
            shader: Shader::Solid(color),
            alpha: 1.0,
            blend_mode: BlendMode::Normal,
            anti_alias: true,
            soft_mask: None,
        }
    }
}

/// A transparency group (ISO 32000-2 §11.4 and §11.6.6).
#[derive(Clone, Debug, Default)]
pub struct Group {
    /// Isolated groups start transparent; non-isolated ones start with
    /// the backdrop and remove it again when they are composited.
    pub isolated: bool,
    /// In a knockout group each element composites with the group's
    /// initial backdrop, replacing earlier elements it overlaps.
    pub knockout: bool,
    /// Blend mode used to composite the group.
    pub blend_mode: BlendMode,
    /// Constant opacity of the group.
    pub alpha: f32,
    /// Soft mask applied to the group, in device space.
    pub soft_mask: Option<Mask>,
}

/// A clip mask covering only `bounds`.
#[derive(Debug)]
struct ClipMask {
    bounds: IntRect,
    data: Vec<u8>,
}

impl ClipMask {
    fn row(&self, y: u32, x: u32, len: usize) -> &[u8] {
        let w = self.bounds.width() as usize;
        let start = (y as i64 - i64::from(self.bounds.y0)) as usize * w
            + (x as i64 - i64::from(self.bounds.x0)) as usize;
        &self.data[start..start + len]
    }
}

/// The current clip: pixels outside `bounds` are hidden, and inside them
/// `mask` (when present) scales coverage.
#[derive(Clone, Debug)]
struct Clip {
    bounds: IntRect,
    mask: Option<Arc<ClipMask>>,
}

#[derive(Debug)]
struct Layer {
    pixmap: Pixmap,
    group: Group,
    /// Initial content, for knockout groups.
    initial: Option<Pixmap>,
    /// Accumulated alpha of the group's elements, for non-isolated groups.
    group_alpha: Option<Vec<u8>>,
    clip: Clip,
    saves: usize,
}

#[derive(Debug, Default)]
struct Scratch {
    cov: Vec<u8>,
    aux: Vec<u8>,
    colors: Vec<[u8; 4]>,
}

/// Where to put coverage.
#[derive(Clone, Copy)]
enum Geometry {
    Edges(FillRule),
    Rect(Rect),
}

/// Antialiased nonzero fill coverage, independent of the paint and backdrop.
pub struct Coverage {
    bounds: IntRect,
    pixels: Vec<u8>,
    overflow: bool,
}

impl Coverage {
    fn row(&mut self, x: u32, y: u32, len: usize) -> Option<&mut [u8]> {
        let w = self.bounds.width() as usize;
        let x = i64::from(x) - i64::from(self.bounds.x0);
        let y = i64::from(y) - i64::from(self.bounds.y0);
        if x < 0 || x + len as i64 > w as i64 || y < 0 || y >= i64::from(self.bounds.height()) {
            self.overflow = true;
            return None;
        }
        let at = y as usize * w + x as usize;
        Some(&mut self.pixels[at..at + len])
    }
}

impl Blitter for Coverage {
    fn blit_row(&mut self, y: u32, x: u32, coverage: &[u8]) {
        if let Some(row) = self.row(x, y, coverage.len()) {
            row.copy_from_slice(coverage);
        }
    }
    fn blit_span(&mut self, y: u32, x: u32, len: u32, coverage: u8) {
        if let Some(row) = self.row(x, y, len as usize) {
            row.fill(coverage);
        }
    }
}

impl Canvas {
    /// Captures a small nonzero fill in the original device coordinate system.
    /// Returns None when the caller should use ordinary path painting.
    pub fn capture_coverage(&mut self, path: &Path, transform: Transform) -> Option<Coverage> {
        const MASK_PIXELS_MAX: u64 = 4096;
        let rect = path.bounds()?.transform(transform);
        let bounds = rect.round_out();
        if !self.layers.is_empty()
            || self.clip.mask.is_some()
            || !rect.is_finite()
            || !transform.is_finite()
            || bounds.is_empty()
            || !self.clip.bounds.contains(bounds)
            || self.clip.bounds != IntRect::from_size(self.width(), self.height())
        {
            return None;
        }
        let area = u64::from(bounds.width()) * u64::from(bounds.height());
        if area > MASK_PIXELS_MAX {
            return None;
        }
        let mut mask = Coverage {
            bounds,
            pixels: vec![0; area as usize],
            overflow: false,
        };
        self.raster.reset(self.clip.bounds);
        if path.as_rect().is_some() && transform.is_scale_translate() {
            self.raster.fill_rect(rect, true, &mut mask);
        } else {
            let cull = self.raster.clip_rect();
            flatten(
                path,
                transform,
                FLATTEN_TOLERANCE_PX,
                Some(cull),
                &mut self.raster,
            );
            self.raster.rasterize(FillRule::NonZero, true, &mut mask);
        }
        (!mask.overflow).then_some(mask)
    }

    /// Paints coverage at its original column with an integer row offset.
    /// Returns false without painting when full compositing is required.
    #[must_use]
    pub fn paint_coverage(&mut self, mask: &Coverage, dy: i32, paint: &Paint<'_>) -> bool {
        if !self.layers.is_empty()
            || self.clip.mask.is_some()
            || paint.soft_mask.is_some()
            || !paint.anti_alias
            || paint.blend_mode != BlendMode::Normal
            || self.clip.bounds != IntRect::from_size(self.width(), self.height())
        {
            return false;
        }
        let Some(solid) = ShaderCtx::new(&paint.shader, paint.alpha).and_then(|s| s.solid()) else {
            return false;
        };
        let b = mask.bounds;
        let top = i64::from(b.y0) + i64::from(dy);
        if top < 0
            || top + i64::from(b.height()) > i64::from(self.height())
            || b.x1 > self.width() as i32
        {
            return false;
        }
        for (i, row) in mask.pixels.chunks_exact(b.width() as usize).enumerate() {
            let dst = &mut self.base.row_mut(top as u32 + i as u32)[b.x0 as usize..b.x1 as usize];
            crate::composite::over_solid(dst, solid, Cov::Row(row));
        }
        true
    }
}

/// A drawing surface over a pixmap.
#[derive(Debug)]
pub struct Canvas {
    base: Pixmap,
    layers: Vec<Layer>,
    clip: Clip,
    saves: Vec<Clip>,
    raster: Rasterizer,
    stroker: Stroker,
    scratch: Scratch,
}

impl Canvas {
    /// A canvas over a new transparent pixmap.
    ///
    /// # Errors
    /// The size errors of [`Pixmap::new`].
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        Ok(Self::from_pixmap(Pixmap::new(width, height)?))
    }

    /// A canvas drawing onto an existing pixmap.
    #[must_use]
    pub fn from_pixmap(pixmap: Pixmap) -> Self {
        let bounds = pixmap.bounds();
        let width = pixmap.width() as usize;
        Self {
            base: pixmap,
            layers: Vec::new(),
            clip: Clip { bounds, mask: None },
            saves: Vec::new(),
            raster: Rasterizer::default(),
            stroker: Stroker::default(),
            scratch: Scratch {
                cov: vec![0; width],
                aux: vec![0; width],
                colors: vec![[0; 4]; width],
            },
        }
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.base.width()
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.base.height()
    }

    /// The base pixmap (without the content of groups still open).
    #[must_use]
    pub fn pixmap(&self) -> &Pixmap {
        &self.base
    }

    /// Closes any open groups and returns the pixmap.
    #[must_use]
    pub fn into_pixmap(mut self) -> Pixmap {
        while !self.layers.is_empty() {
            self.pop_group();
        }
        self.base
    }

    fn target(&mut self) -> &mut Pixmap {
        match self.layers.last_mut() {
            Some(layer) => &mut layer.pixmap,
            None => &mut self.base,
        }
    }

    /// Fills the current target (base or open group) with a colour,
    /// ignoring the clip.
    pub fn clear(&mut self, color: Color) {
        self.target().fill(color);
    }

    /// Number of saved states.
    #[must_use]
    pub fn save_depth(&self) -> usize {
        self.saves.len()
    }

    /// Saves the clip (PDF `q`).
    pub fn save(&mut self) {
        self.saves.push(self.clip.clone());
    }

    /// Restores the clip saved by the matching [`Canvas::save`] (PDF `Q`).
    /// Unbalanced restores, and restores past the start of the current
    /// group, are ignored.
    pub fn restore(&mut self) {
        let floor = self.layers.last().map_or(0, |l| l.saves);
        if self.saves.len() > floor
            && let Some(clip) = self.saves.pop()
        {
            self.clip = clip;
        }
    }

    /// Bounds of the current clip in device pixels.
    #[must_use]
    pub fn clip_bounds(&self) -> IntRect {
        self.clip.bounds
    }

    /// Intersects the clip with a path (PDF `W n` / `W* n`). Non-finite
    /// paths or transforms leave the clip unchanged.
    pub fn clip_path(
        &mut self,
        path: &Path,
        rule: FillRule,
        transform: Transform,
        anti_alias: bool,
    ) {
        if !transform.is_finite() || !path.is_finite() {
            return;
        }
        if let Some(rect) = path.as_rect()
            && transform.is_scale_translate()
        {
            self.clip_device_rect(rect.transform(transform), anti_alias);
            return;
        }
        let Some(path_bounds) = path.bounds() else {
            self.clip.bounds = IntRect::default();
            return;
        };
        let bounds = path_bounds
            .transform(transform)
            .round_out()
            .intersect(self.clip.bounds);
        if bounds.is_empty() || self.clip_budget_exceeded(bounds) {
            self.clip = Clip {
                bounds,
                mask: self.clip.mask.clone(),
            };
            return;
        }
        self.raster.reset(bounds);
        let cull = self.raster.clip_rect();
        flatten(
            path,
            transform,
            FLATTEN_TOLERANCE_PX,
            Some(cull),
            &mut self.raster,
        );
        self.push_clip_mask(bounds, Geometry::Edges(rule), anti_alias);
    }

    /// Intersects the clip with the outline of `path` stroked by `stroke`.
    ///
    /// A failed call consumes work but leaves the clip unchanged.
    ///
    /// # Errors
    /// [`Error::WorkLimit`] when stroke expansion exceeds `remaining`.
    pub fn clip_stroke(
        &mut self,
        path: &Path,
        stroke: &Stroke,
        transform: Transform,
        anti_alias: bool,
        remaining: &mut u64,
    ) -> Result<(), Error> {
        if !transform.is_finite() || !path.is_finite() {
            return Ok(());
        }
        let bounds = self.clip.bounds;
        if bounds.is_empty() || self.clip_budget_exceeded(bounds) {
            return Ok(());
        }
        self.raster.reset(bounds);
        let mut work = Expansion::new(remaining, bounds.height());
        self.stroker.stroke(
            path,
            stroke,
            transform,
            FLATTEN_TOLERANCE_PX,
            &mut self.raster,
            &mut work,
        )?;
        self.push_clip_mask(bounds, Geometry::Edges(FillRule::NonZero), anti_alias);
        Ok(())
    }

    /// Intersects the clip with a rectangle. Pixel-aligned rectangles (and
    /// all rectangles without anti-aliasing) only narrow the clip bounds.
    pub fn clip_rect(&mut self, rect: Rect, transform: Transform, anti_alias: bool) {
        if !transform.is_finite() || !rect.is_finite() {
            return;
        }
        if transform.is_scale_translate() {
            self.clip_device_rect(rect.transform(transform), anti_alias);
        } else {
            self.clip_path(
                &PathBuilder::from_rect(rect),
                FillRule::NonZero,
                transform,
                anti_alias,
            );
        }
    }

    fn clip_device_rect(&mut self, r: Rect, anti_alias: bool) {
        let aligned = |v: f32| (v - v.round()).abs() < 1e-3;
        if !anti_alias || (aligned(r.x0) && aligned(r.y0) && aligned(r.x1) && aligned(r.y1)) {
            let snap = |v: f32| {
                if anti_alias {
                    v.round()
                } else {
                    (v - 0.5).ceil()
                }
            };
            let rounded =
                Rect::from_ltrb(snap(r.x0), snap(r.y0), snap(r.x1), snap(r.y1)).round_out();
            self.clip.bounds = self.clip.bounds.intersect(rounded);
            return;
        }
        let bounds = r.round_out().intersect(self.clip.bounds);
        if bounds.is_empty() || self.clip_budget_exceeded(bounds) {
            self.clip.bounds = bounds;
            return;
        }
        self.raster.reset(bounds);
        self.push_clip_mask(bounds, Geometry::Rect(r), true);
    }

    fn clip_budget_exceeded(&self, bounds: IntRect) -> bool {
        let held: usize = self
            .saves
            .iter()
            .chain(core::iter::once(&self.clip))
            .filter_map(|c| c.mask.as_ref().map(|m| m.data.len()))
            .sum();
        held + bounds.width() as usize * bounds.height() as usize > CLIP_MASK_BYTES_MAX
    }

    fn push_clip_mask(&mut self, bounds: IntRect, geometry: Geometry, anti_alias: bool) {
        let mut writer = MaskWriter {
            mask: ClipMask {
                bounds,
                data: vec![0; bounds.width() as usize * bounds.height() as usize],
            },
            previous: self.clip.mask.as_deref(),
        };
        match geometry {
            Geometry::Edges(rule) => self.raster.rasterize(rule, anti_alias, &mut writer),
            Geometry::Rect(r) => self.raster.fill_rect(r, anti_alias, &mut writer),
        }
        let mask = writer.mask;
        self.clip = Clip {
            bounds,
            mask: Some(Arc::new(mask)),
        };
    }

    /// Fills a path (PDF `f`, `f*`).
    pub fn fill_path(
        &mut self,
        path: &Path,
        rule: FillRule,
        transform: Transform,
        paint: &Paint<'_>,
    ) {
        if !transform.is_finite() || !path.is_finite() {
            return;
        }
        if let Some(rect) = path.as_rect()
            && transform.is_scale_translate()
        {
            self.fill_device_rect(rect.transform(transform), paint, None);
            return;
        }
        self.raster.reset(self.clip.bounds);
        let cull = self.raster.clip_rect();
        flatten(
            path,
            transform,
            FLATTEN_TOLERANCE_PX,
            Some(cull),
            &mut self.raster,
        );
        self.render_with(paint, Geometry::Edges(rule), None);
    }

    /// Fills a rectangle.
    pub fn fill_rect(&mut self, rect: Rect, transform: Transform, paint: &Paint<'_>) {
        if !transform.is_finite() || !rect.is_finite() {
            return;
        }
        if transform.is_scale_translate() {
            self.fill_device_rect(rect.transform(transform), paint, None);
        } else {
            self.fill_path(
                &PathBuilder::from_rect(rect),
                FillRule::NonZero,
                transform,
                paint,
            );
        }
    }

    /// Paints the whole clip region (PDF `sh`).
    pub fn paint(&mut self, paint: &Paint<'_>) {
        let b = self.clip.bounds;
        let r = Rect::from_ltrb(b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32);
        self.fill_device_rect(r, paint, None);
    }

    fn fill_device_rect(
        &mut self,
        rect: Rect,
        paint: &Paint<'_>,
        stencil: Option<&Sampler<'_, u8>>,
    ) {
        if self.layers.is_empty()
            && self.clip.mask.is_none()
            && stencil.is_none()
            && paint.soft_mask.is_none()
            && paint.blend_mode == BlendMode::Normal
            && rect.x0.fract() == 0.
            && rect.y0.fract() == 0.
            && rect.x1.fract() == 0.
            && rect.y1.fract() == 0.
            && let Some(color) = ShaderCtx::new(&paint.shader, paint.alpha).and_then(|s| s.solid())
            && color[3] == 255
        {
            let bounds = rect.round_out().intersect(self.clip.bounds);
            if !bounds.is_empty() {
                // The clip bounds lie inside the canvas, so these rows do.
                let width = self.base.width() as usize;
                let (x0, x1) = (bounds.x0 as usize, bounds.x1 as usize);
                let rows = bounds.y0 as usize * width..bounds.y1 as usize * width;
                for row in self.base.pixels_mut()[rows].chunks_exact_mut(width) {
                    fill_pixels(&mut row[x0..x1], color);
                }
            }
            return;
        }
        self.raster.reset(self.clip.bounds);
        self.render_with(paint, Geometry::Rect(rect), stencil);
    }

    /// Charges a closed rectangle (move, three lines, close) exactly as a path.
    /// # Errors
    /// Returns [`Error::WorkLimit`] when the remaining budget is too small.
    pub fn charge_rect(&self, device_bounds: Rect, remaining: &mut u64) -> Result<(), Error> {
        let rows = device_bounds
            .round_out()
            .intersect(self.clip.bounds)
            .height();
        Expansion::new(remaining, rows).reserve(5)
    }

    /// Charges flattened fill or clip geometry to a shared page budget.
    /// Call once for each fill and each clip, before rasterizing.
    /// # Errors
    /// Returns [`Error::WorkLimit`] when the expanded geometry is too costly.
    pub fn charge_path(
        &self,
        path: &Path,
        transform: Transform,
        remaining: &mut u64,
    ) -> Result<(), Error> {
        let count = vertex_count(path, transform, FLATTEN_TOLERANCE_PX, false)?;
        let rows = path.bounds().map_or(0, |b| {
            b.transform(transform)
                .round_out()
                .intersect(self.clip.bounds)
                .height()
        });
        Expansion::new(remaining, rows).reserve(count)
    }

    /// Strokes a path (PDF `S`). Returns false without painting if the
    /// standalone geometry limit is exceeded. Page renderers should use
    /// [`Self::stroke_path_with_budget`] to share work across calls.
    pub fn stroke_path(
        &mut self,
        path: &Path,
        stroke: &Stroke,
        transform: Transform,
        paint: &Paint<'_>,
    ) -> bool {
        let mut remaining = 1_000_000_000;
        self.stroke_path_with_budget(path, stroke, transform, paint, &mut remaining)
            .is_ok()
    }

    /// Charges flattening, dash splits, caps and joins before compositing.
    /// A failed call consumes work but leaves the destination unchanged.
    /// # Errors
    /// Returns [`Error::WorkLimit`] on exhaustion or unrepresentable dash steps.
    pub fn stroke_path_with_budget(
        &mut self,
        path: &Path,
        stroke: &Stroke,
        transform: Transform,
        paint: &Paint<'_>,
        remaining: &mut u64,
    ) -> Result<(), Error> {
        if !path.is_finite() {
            return Ok(());
        }
        self.raster.reset(self.clip.bounds);
        let mut work = Expansion::new(remaining, self.clip.bounds.height());
        self.stroker.stroke(
            path,
            stroke,
            transform,
            FLATTEN_TOLERANCE_PX,
            &mut self.raster,
            &mut work,
        )?;
        self.render_with(paint, Geometry::Edges(FillRule::NonZero), None);
        Ok(())
    }

    /// Draws an image. `transform` maps image pixel space (`0..width` ×
    /// `0..height`) to device space; for a PDF image use the CTM composed
    /// with `[1/w 0 0 −1/h 0 1]`. The paint's shader is ignored; its alpha,
    /// blend mode, soft mask and anti-aliasing apply.
    pub fn draw_image(
        &mut self,
        image: &Pixmap,
        transform: Transform,
        quality: FilterQuality,
        paint: &Paint<'_>,
    ) {
        let pattern = ImagePattern {
            image,
            transform,
            quality,
            spread: SpreadMode::Pad,
        };
        let image_paint = Paint {
            shader: Shader::Image(pattern),
            alpha: paint.alpha,
            blend_mode: paint.blend_mode,
            anti_alias: paint.anti_alias,
            soft_mask: paint.soft_mask,
        };
        let rect = Rect::from_xywh(0.0, 0.0, image.width() as f32, image.height() as f32);
        self.fill_rect(rect, transform, &image_paint);
    }

    /// Paints `paint` through a stencil mask (PDF image mask): `transform`
    /// maps mask pixel space to device space, and mask value 255 paints.
    pub fn draw_image_mask(
        &mut self,
        mask: &Mask,
        transform: Transform,
        quality: FilterQuality,
        paint: &Paint<'_>,
    ) {
        if !transform.is_finite() {
            return;
        }
        let (w, h) = (mask.width() as usize, mask.height() as usize);
        let Some(sampler) = Sampler::new(mask.data(), w, h, transform, quality, SpreadMode::Pad)
        else {
            return;
        };
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        if transform.is_scale_translate() {
            self.fill_device_rect(rect.transform(transform), paint, Some(&sampler));
        } else {
            self.raster.reset(self.clip.bounds);
            let cull = self.raster.clip_rect();
            flatten(
                &PathBuilder::from_rect(rect),
                transform,
                FLATTEN_TOLERANCE_PX,
                Some(cull),
                &mut self.raster,
            );
            self.render_with(paint, Geometry::Edges(FillRule::NonZero), Some(&sampler));
        }
    }

    /// Scan-converts the prepared geometry and composites the paint.
    fn render_with(
        &mut self,
        paint: &Paint<'_>,
        geometry: Geometry,
        stencil: Option<&Sampler<'_, u8>>,
    ) {
        if self.clip.bounds.is_empty() {
            return;
        }
        let Some(shader) = ShaderCtx::new(&paint.shader, paint.alpha) else {
            return;
        };
        let alpha = (unit(paint.alpha) * 255.0 + 0.5) as u8;
        let knockout = self.layers.last().is_some_and(|l| l.group.knockout);
        if !knockout && (alpha == 0 || shader.solid().is_some_and(|c| c[3] == 0)) {
            return;
        }
        let clip = self.clip.clone();
        let Self {
            base,
            layers,
            raster,
            scratch,
            ..
        } = self;
        let (dst, initial, group_alpha) = match layers.last_mut() {
            Some(l) => (
                &mut l.pixmap,
                l.initial.as_ref(),
                l.group_alpha.as_deref_mut(),
            ),
            None => (base, None, None),
        };
        let soft = paint.soft_mask;
        let solid = shader.solid();
        let width = dst.width() as usize;
        let mut painter = Painter {
            dst,
            clip: clip.mask.as_deref(),
            soft,
            stencil,
            shader: &shader,
            solid,
            alpha,
            mode: paint.blend_mode,
            initial,
            group_alpha,
            width,
            scratch,
        };
        match geometry {
            Geometry::Edges(rule) => raster.rasterize(rule, paint.anti_alias, &mut painter),
            Geometry::Rect(r) => raster.fill_rect(r, paint.anti_alias, &mut painter),
        }
    }

    /// Opens a transparency group; drawing goes into it until
    /// [`Canvas::pop_group`] composites it.
    ///
    /// # Errors
    /// [`Error::GroupDepth`] when [`GROUP_DEPTH_MAX`] groups are open.
    pub fn push_group(&mut self, group: Group) -> Result<(), Error> {
        if self.layers.len() >= GROUP_DEPTH_MAX {
            return Err(Error::GroupDepth);
        }
        let backdrop = self.target();
        let pixmap = if group.isolated {
            Pixmap::new(backdrop.width(), backdrop.height())?
        } else {
            backdrop.clone()
        };
        let initial = group.knockout.then(|| pixmap.clone());
        let group_alpha = (!group.isolated).then(|| vec![0u8; pixmap.pixels().len()]);
        self.layers.push(Layer {
            pixmap,
            group,
            initial,
            group_alpha,
            clip: self.clip.clone(),
            saves: self.saves.len(),
        });
        Ok(())
    }

    /// Number of open groups.
    #[must_use]
    pub fn group_depth(&self) -> usize {
        self.layers.len()
    }

    /// Closes the innermost group and composites it onto what lies below
    /// with the group's blend mode, opacity and soft mask, through the clip
    /// that was current when it was opened. Does nothing without an open
    /// group.
    pub fn pop_group(&mut self) {
        let Some(mut layer) = self.layers.pop() else {
            return;
        };
        self.saves.truncate(layer.saves);
        self.clip = layer.clip.clone();
        let bounds = self.clip.bounds;
        if bounds.is_empty() {
            return;
        }
        if let Some(group_alpha) = &layer.group_alpha {
            let backdrop = self.target();
            remove_backdrop(&mut layer.pixmap, backdrop, group_alpha, bounds);
        }
        let paint = Paint {
            shader: Shader::Solid(Color::BLACK),
            alpha: layer.group.alpha,
            blend_mode: layer.group.blend_mode,
            anti_alias: false,
            soft_mask: layer.group.soft_mask.as_ref(),
        };
        let pattern = ImagePattern {
            image: &layer.pixmap,
            transform: Transform::IDENTITY,
            quality: FilterQuality::Nearest,
            spread: SpreadMode::Transparent,
        };
        let paint = Paint {
            shader: Shader::Image(pattern),
            ..paint
        };
        let r = Rect::from_ltrb(
            bounds.x0 as f32,
            bounds.y0 as f32,
            bounds.x1 as f32,
            bounds.y1 as f32,
        );
        self.fill_device_rect(r, &paint, None);
    }
}

/// Sets every pixel of `row` to `color`, eight pixels per store where it
/// can (a plain `fill` of 4-byte arrays is written one pixel at a time).
#[inline]
fn fill_pixels(row: &mut [[u8; 4]], color: [u8; 4]) {
    const WIDE: usize = 8;
    let (wide, rest) = row.as_chunks_mut::<WIDE>();
    wide.fill([color; WIDE]);
    rest.fill(color);
}

/// Turns a non-isolated group's content (composited over the backdrop)
/// into the group's own colour and alpha (ISO 32000-2 §11.4.8):
/// `C = Cn + (Cn − C0)·(α0/αg − α0)`, with alpha `αg`.
fn remove_backdrop(layer: &mut Pixmap, backdrop: &Pixmap, group_alpha: &[u8], bounds: IntRect) {
    let width = layer.width() as usize;
    for y in bounds.y0 as u32..bounds.y1 as u32 {
        let (x0, x1) = (bounds.x0 as usize, bounds.x1 as usize);
        let row = &mut layer.row_mut(y)[x0..x1];
        let back = &backdrop.row(y)[x0..x1];
        let ga = &group_alpha[y as usize * width + x0..y as usize * width + x1];
        for ((p, b), &g) in row.iter_mut().zip(back).zip(ga) {
            if g == 0 {
                *p = [0; 4];
                continue;
            }
            let (n, b0) = (px_to_f32(*p), px_to_f32(*b));
            let ag = f32::from(g) / 255.0;
            let (an, a0) = (n[3], b0[3]);
            if an <= 0.0 {
                *p = [0; 4];
                continue;
            }
            let k = a0 / ag - a0;
            let mut out = [0.0f32; 4];
            for c in 0..3 {
                let cn = n[c] / an;
                let c0 = if a0 > 0.0 { b0[c] / a0 } else { 0.0 };
                out[c] = (cn + (cn - c0) * k).clamp(0.0, 1.0) * ag;
            }
            out[3] = ag;
            *p = px_from_f32(out);
        }
    }
}

/// Writes coverage, intersected with the previous clip mask, into a new
/// clip mask.
struct MaskWriter<'a> {
    mask: ClipMask,
    previous: Option<&'a ClipMask>,
}

impl MaskWriter<'_> {
    fn put(&mut self, y: u32, x: u32, coverage: Cov<'_>, len: usize) {
        let w = self.mask.bounds.width() as usize;
        let start = (y as i64 - i64::from(self.mask.bounds.y0)) as usize * w
            + (x as i64 - i64::from(self.mask.bounds.x0)) as usize;
        let out = &mut self.mask.data[start..start + len];
        let prev = self.previous.map(|m| m.row(y, x, len));
        let scale = |c: u8, m: u8| div255(u32::from(c) * u32::from(m)) as u8;
        match (coverage, prev) {
            (Cov::Const(c), None) => out.fill(c),
            (Cov::Row(r), None) => out.copy_from_slice(&r[..len]),
            (Cov::Const(c), Some(p)) => {
                for (o, &m) in out.iter_mut().zip(p) {
                    *o = scale(c, m);
                }
            }
            (Cov::Row(r), Some(p)) => {
                for ((o, &c), &m) in out.iter_mut().zip(r).zip(p) {
                    *o = scale(c, m);
                }
            }
        }
    }
}

impl Blitter for MaskWriter<'_> {
    fn blit_row(&mut self, y: u32, x: u32, coverage: &[u8]) {
        self.put(y, x, Cov::Row(coverage), coverage.len());
    }

    fn blit_span(&mut self, y: u32, x: u32, len: u32, coverage: u8) {
        self.put(y, x, Cov::Const(coverage), len as usize);
    }
}

/// Composites shaded pixels through coverage, masks and opacity.
struct Painter<'a> {
    dst: &'a mut Pixmap,
    clip: Option<&'a ClipMask>,
    soft: Option<&'a Mask>,
    stencil: Option<&'a Sampler<'a, u8>>,
    shader: &'a ShaderCtx<'a>,
    solid: Option<[u8; 4]>,
    /// Constant opacity, applied to coverage for non-solid shaders.
    alpha: u8,
    mode: BlendMode,
    initial: Option<&'a Pixmap>,
    group_alpha: Option<&'a mut [u8]>,
    width: usize,
    scratch: &'a mut Scratch,
}

impl Painter<'_> {
    fn is_simple(&self) -> bool {
        self.clip.is_none()
            && self.soft.is_none()
            && self.stencil.is_none()
            && self.initial.is_none()
            && self.group_alpha.is_none()
    }

    /// Only a clip mask (if any) stands between coverage and compositing.
    fn clip_only(&self) -> bool {
        self.soft.is_none()
            && self.stencil.is_none()
            && self.initial.is_none()
            && self.group_alpha.is_none()
    }

    /// Scales the coverage in `scratch.cov[..len]` by the clip mask, the
    /// soft mask and the stencil.
    fn mask_coverage(&mut self, y: u32, x: u32, len: usize) {
        let cov = &mut self.scratch.cov[..len];
        if let Some(clip) = self.clip {
            for (c, &m) in cov.iter_mut().zip(clip.row(y, x, len)) {
                *c = div255(u32::from(*c) * u32::from(m)) as u8;
            }
        }
        if let Some(soft) = self.soft {
            // Pixels outside a smaller mask count as 0.
            let row: &[u8] = if y < soft.height() {
                soft.row(y).get(x as usize..).unwrap_or(&[])
            } else {
                &[]
            };
            let inside = row.len().min(len);
            for (c, &m) in cov[..inside].iter_mut().zip(row) {
                *c = div255(u32::from(*c) * u32::from(m)) as u8;
            }
            cov[inside..].fill(0);
        }
        if let Some(stencil) = self.stencil {
            let aux = &mut self.scratch.aux[..len];
            stencil.sample_row(x, y, aux);
            for (c, &m) in cov.iter_mut().zip(aux.iter()) {
                *c = div255(u32::from(*c) * u32::from(m)) as u8;
            }
        }
    }

    /// Composites with the coverage already in `scratch.cov[..len]`.
    fn process(&mut self, y: u32, x: u32, len: usize) {
        self.mask_coverage(y, x, len);
        let cov = &mut self.scratch.cov[..len];
        let knockout = self.initial.is_some();
        if self.solid.is_none() && self.alpha < 255 && !knockout {
            let a = u32::from(self.alpha);
            for c in cov.iter_mut() {
                *c = div255(u32::from(*c) * a) as u8;
            }
        }
        let colors = &mut self.scratch.colors[..len];
        if self.solid.is_none() {
            self.shader.shade_row(x, y, colors);
        }
        let range = x as usize..x as usize + len;
        let dst = &mut self.dst.row_mut(y)[range.clone()];
        let src = if self.solid.is_some() {
            None
        } else {
            Some(&*colors)
        };
        let solid = self.solid.unwrap_or([0; 4]);
        if let Some(initial) = self.initial {
            let alpha = if self.solid.is_some() {
                255
            } else {
                self.alpha
            };
            knockout_row(
                dst,
                &initial.row(y)[range],
                src,
                solid,
                cov,
                alpha,
                self.mode,
            );
        } else {
            blend_row(dst, src, solid, Cov::Row(cov), self.mode);
        }
        if let Some(plane) = self.group_alpha.as_deref_mut() {
            let start = y as usize * self.width + x as usize;
            let plane = &mut plane[start..start + len];
            for (i, (g, &c)) in plane.iter_mut().zip(cov.iter()).enumerate() {
                let sa = src.map_or(solid[3], |s| s[i][3]);
                let a = div255(u32::from(sa) * u32::from(c));
                let ga = u32::from(*g);
                *g = if knockout {
                    let c = u32::from(c);
                    div255(ga * (255 - c) + a * 255) as u8
                } else {
                    (ga + a - div255(ga * a)) as u8
                };
            }
        }
    }
}

/// Knockout compositing: each pixel becomes
/// `lerp(dst, composite(src·opacity, initial), shape)`.
fn knockout_row(
    dst: &mut [[u8; 4]],
    initial: &[[u8; 4]],
    src: Option<&[[u8; 4]]>,
    solid: [u8; 4],
    shape: &[u8],
    alpha: u8,
    mode: BlendMode,
) {
    let opacity = f32::from(alpha) / 255.0;
    for (i, d) in dst.iter_mut().enumerate() {
        let f = f32::from(shape[i]) / 255.0;
        if f <= 0.0 {
            continue;
        }
        let s = px_to_f32(src.map_or(solid, |s| s[i])).map(|v| v * opacity);
        let k = composite_f32(s, px_to_f32(initial[i]), mode);
        let cur = px_to_f32(*d);
        let mut out = [0.0f32; 4];
        for c in 0..4 {
            out[c] = cur[c] + (k[c] - cur[c]) * f;
        }
        *d = px_from_f32(out);
    }
}

impl Blitter for Painter<'_> {
    fn blit_row(&mut self, y: u32, x: u32, coverage: &[u8]) {
        let len = coverage.len();
        debug_assert!(x as usize + len <= self.width);
        if self.is_simple() && (self.solid.is_some() || self.alpha == 255) {
            let range = x as usize..x as usize + len;
            let dst = &mut self.dst.row_mut(y)[range];
            if let Some(color) = self.solid {
                blend_row(dst, None, color, Cov::Row(coverage), self.mode);
            } else {
                let colors = &mut self.scratch.colors[..len];
                self.shader.shade_row(x, y, colors);
                blend_row(dst, Some(colors), [0; 4], Cov::Row(coverage), self.mode);
            }
            return;
        }
        self.scratch.cov[..len].copy_from_slice(coverage);
        self.process(y, x, len);
    }

    fn blit_span(&mut self, y: u32, x: u32, len: u32, coverage: u8) {
        let len = len as usize;
        debug_assert!(x as usize + len <= self.width);
        if self.is_simple() {
            let range = x as usize..x as usize + len;
            let dst = &mut self.dst.row_mut(y)[range];
            if let Some(color) = self.solid {
                blend_row(dst, None, color, Cov::Const(coverage), self.mode);
            } else {
                let c = div255(u32::from(coverage) * u32::from(self.alpha)) as u8;
                // An untransformed image is blended straight from its rows.
                if let Some(colors) = self.shader.row_slice(x, y, len) {
                    blend_row(dst, Some(colors), [0; 4], Cov::Const(c), self.mode);
                    return;
                }
                let colors = &mut self.scratch.colors[..len];
                self.shader.shade_row(x, y, colors);
                blend_row(dst, Some(colors), [0; 4], Cov::Const(c), self.mode);
            }
            return;
        }
        if coverage == 255
            && let Some(clip) = self.clip
            && self.clip_only()
            && (self.solid.is_some() || self.alpha == 255)
        {
            // A full span under a clip mask: the mask row is the coverage.
            let range = x as usize..x as usize + len;
            let dst = &mut self.dst.row_mut(y)[range];
            let cov = Cov::Row(clip.row(y, x, len));
            if let Some(color) = self.solid {
                blend_row(dst, None, color, cov, self.mode);
            } else {
                let colors = &mut self.scratch.colors[..len];
                self.shader.shade_row(x, y, colors);
                blend_row(dst, Some(colors), [0; 4], cov, self.mode);
            }
            return;
        }
        self.scratch.cov[..len].fill(coverage);
        self.process(y, x, len);
    }
}

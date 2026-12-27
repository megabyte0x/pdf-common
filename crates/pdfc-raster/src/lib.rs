//! A 2D rasterizer for the PDF imaging model, written from scratch
//! with no dependencies.
//!
//! # Scope
//!
//! This crate is the drawing engine a PDF page renderer sits on. It
//! replaces `tiny-skia` (and the 2D back ends of PDF renderers) and follows
//! ISO 32000-2 chapter 8 (graphics) and chapter 11 (transparency):
//!
//! * **Pixels**: [`Pixmap`] holds premultiplied RGBA8, [`Mask`] 8-bit
//!   alpha; both convert from and to straight RGBA, RGB and grey.
//! * **Geometry**: [`Path`] / [`PathBuilder`] (move, line, quadratic and
//!   cubic Bézier, close, rectangles, ellipses), [`Transform`] (the PDF
//!   matrix), bounds, flattening within [`FLATTEN_TOLERANCE_PX`].
//! * **Fills**: non-zero and even-odd ([`FillRule`]), with exact-area
//!   anti-aliasing (the coverage of each pixel is the area of the pixel
//!   inside the shape, computed analytically) or pixel-centre sampling.
//!   Abutting shapes in one path have no seams; huge coordinates are
//!   clipped in `f64`; NaN and infinite input is ignored, never a panic.
//! * **Strokes**: width, butt/round/square caps, miter/round/bevel joins,
//!   miter limit, dash arrays with phase, zero-width hairlines, and strokes
//!   under any affine transform (the pen is transformed with the path, as
//!   PDF specifies). See [`Stroke`].
//! * **Clipping**: [`Canvas::clip_path`] intersects anti-aliased clip masks
//!   on a save/restore stack; pixel-aligned rectangles only narrow the
//!   clip bounds.
//! * **Paint**: solid colours, PDF axial (type 2) and radial (type 3)
//!   shadings with `Extend` ([`AxialGradient`], [`RadialGradient`],
//!   sampled through a [`ColorRamp`] built from any colour function), and
//!   image patterns; images and stencil masks drawn under any affine
//!   transform with nearest, bilinear or mipmapped ([`FilterQuality`])
//!   sampling; constant alpha and soft masks.
//! * **Transparency**: all sixteen PDF blend modes ([`BlendMode`]),
//!   isolated and non-isolated, knockout and non-knockout transparency
//!   groups ([`Canvas::push_group`] / [`Canvas::pop_group`]) with group
//!   opacity and soft mask.
//! * **Colour**: `DeviceGray`, `DeviceRGB` and `DeviceCMYK` to sRGB, the latter
//!   either by the specification's formula or by a subtractive ink model
//!   ([`cmyk_to_rgb`]). ICC profiles, overprint, shading types 1 and 4–7,
//!   and text are left to the page renderer.
//!
//! # Examples
//!
//! ```
//! use pdfc_raster::{Canvas, Color, FillRule, Paint, PathBuilder, Stroke, Transform};
//!
//! let mut canvas = Canvas::new(64, 64)?;
//! canvas.clear(Color::WHITE);
//! let mut b = PathBuilder::new();
//! b.circle(32.0, 32.0, 20.0);
//! let circle = b.finish();
//! let red = Paint::solid(Color::from_rgb(1.0, 0.0, 0.0));
//! canvas.fill_path(&circle, FillRule::NonZero, Transform::IDENTITY, &red);
//! let stroke = Stroke { width: 3.0, ..Stroke::default() };
//! canvas.stroke_path(&circle, &stroke, Transform::IDENTITY, &Paint::default());
//! let rgba = canvas.into_pixmap().to_rgba8();
//! assert_eq!(&rgba[(32 * 64 + 32) * 4..][..4], &[255, 0, 0, 255]);
//! # Ok::<(), pdfc_raster::Error>(())
//! ```
//!
//! # Method
//!
//! Anti-aliased coverage is computed by signed-area accumulation: every
//! edge adds, per pixel row it crosses, the exact trapezoid area it sweeps
//! into a row accumulator, and a prefix sum yields each pixel's covered
//! area (the integral of the winding number over the pixel). Rows are
//! processed in bands of 16, so memory is 16 × width floats. Runs of
//! fully covered pixels are reported as spans and filled directly.
//!
//! The integral of the winding number is the right coverage only while
//! the winding inside a pixel takes one non-zero value; where contours
//! overlap or cross inside a pixel (windings 0 and 2, or −1 and +1, mixed)
//! it is not. Such pixels are flagged while the edge pieces are
//! accumulated (a pixel holding two pieces that overlap in height, or
//! three that are not one chained run, may see three windings) and
//! recomputed exactly: the run of flagged pixels is cut into horizontal
//! bands at every piece end and every crossing, inside a band the pieces
//! keep their order, so walking them left to right from the constant
//! winding of the empty pixel to the left gives where the fill rule turns
//! on and off, and those boundaries' trapezoid areas give the coverage.
//!
//! Strokes are built as outlines (ISO 32000-2 §8.5.3.2, line width, cap,
//! join, miter limit and dash parameters of §8.4.3) and filled with the
//! non-zero rule. Curves are flattened without recursion, by uniform
//! subdivision with a step count from the control polygon's second
//! differences. Images are sampled in 16.16 fixed point by inverse
//! mapping each device pixel centre.
//! Compositing uses exact 8-bit arithmetic for source-over and float
//! arithmetic for the other blend modes, written from the formulas of
//! ISO 32000-2 §11.3.
//!
//! # Security
//!
//! * `unsafe` only in the vector kernels: NEON on `AArch64` and AVX2 on
//!   x86-64 (used only after a run-time check for AVX2): loads, stores and
//!   gathers through references to fixed-size arrays or bounds-checked
//!   indices, and the calls into the kernels. Each kernel returns the
//!   portable code's bytes.
//! * Buffers are limited to [`SIDE_MAX`] per side and [`PIXELS_MAX`]
//!   pixels; constructors return [`Error`] instead of panicking.
//! * Every loop is bounded: curves are split into at most 1024 lines,
//!   arcs into at most 1024. Stroke expansion is charged before painting
//!   and can fail with [`Error::WorkLimit`]. Groups nest at most [`GROUP_DEPTH_MAX`]
//!   deep, and clip masks held by the save stack are capped at
//!   [`CLIP_MASK_BYTES_MAX`] bytes.
//! * Non-finite coordinates, transforms, widths and colours are ignored or
//!   clamped. Each open group holds a canvas-sized pixmap (plus one more
//!   for knockout groups and an alpha plane for non-isolated ones).

mod blend;
mod canvas;
mod color;
mod composite;
mod flatten;
mod geom;
mod gouraud;
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
mod neon;
mod overlap;
mod path;
mod pixmap;
mod raster;
mod sample;
mod shader;
mod stroke;
#[cfg(target_arch = "x86_64")]
mod x86;

pub use blend::BlendMode;
pub use canvas::{
    CLIP_MASK_BYTES_MAX, Canvas, Coverage, FLATTEN_TOLERANCE_PX, GROUP_DEPTH_MAX, Group, Paint,
};
pub use color::{
    Color, cmyk_to_rgb, cmyk_to_rgb_naive, gray_to_rgb, linear_to_srgb, srgb_to_linear,
};
pub use geom::{IntRect, Point, Rect, Transform};
pub use gouraud::{fill_triangle, fill_triangle_ramp};
pub use path::{FillRule, Path, PathBuilder, Segment};
pub use pixmap::{Error, Mask, PIXELS_MAX, Pixmap, SIDE_MAX};
pub use sample::{FilterQuality, SpreadMode};
pub use shader::{AxialGradient, ColorRamp, ImagePattern, RAMP_SIZE, RadialGradient, Shader};
pub use stroke::{LineCap, LineJoin, Stroke, StrokeDash};

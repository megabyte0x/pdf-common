//! Decoding for viewers: any Part 1 image, as much of it as can be read.
use crate::{
    Error::{self, Limit, Malformed},
    boxes::{self, ChannelMap, ColorSpec, Wrapper},
    codestream::{self, Header, Rect, TileParts},
    reconstruct::Decoder,
};
use std::ops::Range;

const MAX_INPUT_BYTES: usize = 1 << 30;
/// Above this many output bytes, the input has to hold a minimum of data.
const MAX_SPARSE_OUTPUT_BYTES: usize = 128 << 20;
/// Positions on the reference grid of an image before reduction.
const MAX_GRID_POSITIONS: u64 = 1 << 34;
/// Output bytes allowed per input byte for larger images.
const MAX_EXPANSION: usize = 4096;
const SRGB: u32 = 16;
const SYCC: u32 = 18;
/// Deepest sample that is returned.
pub(crate) const MAX_OUTPUT_BITS: u8 = 16;

/// How to decode an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Halve the image this many times, up to [`ImageHeader::levels`].
    pub reduce: u8,
    /// Most heap bytes for the output and the decoding buffers.
    pub max_memory_bytes: usize,
    /// Most threads to use. The result does not depend on it.
    pub threads: usize,
    /// Replace palette indices by the palette's colors. A caller that has a
    /// palette of its own turns this off.
    pub apply_palette: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            reduce: 0,
            max_memory_bytes: 512 << 20,
            threads: 1,
            apply_palette: true,
        }
    }
}

/// One component as the codestream header has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentHeader {
    /// Bits per sample.
    pub bits: u8,
    /// Whether samples can be negative.
    pub signed: bool,
    /// Horizontal distance between samples on the reference grid.
    pub dx: u8,
    /// Vertical distance between samples on the reference grid.
    pub dy: u8,
    /// Wavelet decompositions, unless a tile says otherwise.
    pub levels: u8,
}

/// What [`read_header`] finds without decoding anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageHeader {
    /// Columns of the full image.
    pub width: u32,
    /// Rows of the full image.
    pub height: u32,
    /// Codestream components, before any palette.
    pub components: Vec<ComponentHeader>,
    /// The largest useful [`Options::reduce`].
    pub levels: u8,
    /// Tile columns and rows.
    pub tiles: (u32, u32),
    /// Nominal tile width and height on the reference grid.
    pub tile_size: (u32, u32),
    /// Colour space of the channels.
    pub color: ColorSpec,
    /// Whether the file has a palette.
    pub has_palette: bool,
    grid: Rect,
}
impl ImageHeader {
    /// Width and height when decoding with `reduce`.
    #[must_use]
    pub fn reduced_size(&self, reduce: u8) -> (u32, u32) {
        let reduce = reduce.min(self.levels);
        let steps = self.components.iter().map(|c| (c.dx, c.dy));
        let (w, h) = common_size(self.grid, steps, reduce);
        (w as u32, h as u32)
    }

    /// The largest `reduce` that still gives at least `width` by `height`.
    #[must_use]
    pub fn reduce_for(&self, width: u32, height: u32) -> u8 {
        let enough = |&reduce: &u8| {
            let (w, h) = self.reduced_size(reduce);
            w >= width.min(self.width) && h >= height.min(self.height)
        };
        (0..=self.levels).rev().find(enough).unwrap_or(0)
    }
}

/// One channel of a decoded image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Channel {
    /// Bits per sample in the output, at most 16. Deeper samples lose their
    /// low bits.
    pub bits: u8,
    /// Whether the file has signed samples. The output adds half the range to
    /// them, so that zero is in the middle and every value is unsigned.
    pub signed: bool,
}

/// Interleaved samples, top row first, without padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Samples {
    /// No channel has more than eight bits.
    U8(Vec<u8>),
    /// Some channel has more than eight bits.
    U16(Vec<u16>),
}

/// The channel that holds opacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opacity {
    /// Index of the channel.
    pub channel: usize,
    /// Whether colors are already multiplied by it.
    pub premultiplied: bool,
}

/// A decoded image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Columns after reduction.
    pub width: u32,
    /// Rows after reduction.
    pub height: u32,
    /// Channels in sample order: colors first, in the order of the color
    /// space, then the others.
    pub channels: Vec<Channel>,
    /// `width * height * channels.len()` samples. Each channel spans zero to
    /// `2^bits - 1`; depths are not made equal.
    pub samples: Samples,
    /// Colour space of the channels.
    pub color: ColorSpec,
    /// Whether samples went through the file's palette.
    pub palette_applied: bool,
    /// Which channel is opacity, if the file says so.
    pub opacity: Option<Opacity>,
    /// Whether the second and third component are coarser than the first.
    /// Without a color space, that means luminance and chrominance.
    pub chroma_subsampled: bool,
    /// Halvings applied.
    pub reduce: u8,
    /// False when some data was missing or damaged. Those parts are blank or
    /// lack detail.
    pub complete: bool,
}

impl Image {
    /// Turn the first three channels from luminance and chrominance (sYCC)
    /// into red, green and blue. Does nothing if there are fewer, or if they
    /// differ in depth.
    pub fn ycc_to_rgb(&mut self) {
        let [a, b, c, ..] = self.channels[..] else {
            return;
        };
        if a.bits != b.bits || a.bits != c.bits {
            return;
        }
        match &mut self.samples {
            Samples::U8(v) => ycc_to_rgb(v, self.channels.len(), a.bits),
            Samples::U16(v) => ycc_to_rgb(v, self.channels.len(), a.bits),
        }
        for channel in &mut self.channels[..3] {
            channel.signed = false;
        }
        if self.color == ColorSpec::Enumerated(SYCC) {
            self.color = ColorSpec::Enumerated(SRGB);
        }
    }
}

fn ycc_to_rgb<O: Output>(samples: &mut [O], channels: usize, bits: u8) {
    let max = f32::from(u16::MAX >> (MAX_OUTPUT_BITS - bits));
    let half = f32::from(1_u16 << (bits - 1));
    for pixel in samples.chunks_exact_mut(channels) {
        let [y, u, v] = [0, 1, 2].map(|i| f32::from(pixel[i].get()));
        let (u, v) = (u - half, v - half);
        let rgb = [
            y + 1.402 * v,
            y - 0.344_13 * u - 0.714_14 * v,
            y + 1.772 * u,
        ];
        for (to, v) in pixel.iter_mut().zip(rgb) {
            *to = O::from_u16((v + 0.5).clamp(0.0, max) as u16);
        }
    }
}

/// An output sample.
pub(crate) trait Output: Copy + Default + Send + Sync + 'static {
    fn wrap(samples: Vec<Self>) -> Samples;
    fn from_u16(v: u16) -> Self;
    fn get(self) -> u16;
}
impl Output for u8 {
    fn wrap(samples: Vec<Self>) -> Samples {
        Samples::U8(samples)
    }
    fn from_u16(v: u16) -> Self {
        v as Self
    }
    fn get(self) -> u16 {
        self.into()
    }
}
impl Output for u16 {
    fn wrap(samples: Vec<Self>) -> Samples {
        Samples::U16(samples)
    }
    fn from_u16(v: u16) -> Self {
        v
    }
    fn get(self) -> u16 {
        self
    }
}

/// Read the headers of a JP2 file or codestream without decoding packets.
///
/// # Errors
/// Returns an error if there is no usable main header.
pub fn read_header(data: &[u8]) -> Result<ImageHeader, Error> {
    let wrapper = boxes::parse(data)?;
    let header = codestream::header(wrapper.stream)?;
    let components: Vec<_> = header
        .size
        .components
        .iter()
        .zip(&header.params.components)
        .map(|(size, params)| ComponentHeader {
            bits: size.bits,
            signed: size.signed,
            dx: size.dx,
            dy: size.dy,
            levels: params.coding.map_or(0, |c| c.levels),
        })
        .collect();
    let steps = components.iter().map(|c| (c.dx, c.dy));
    let (w, h) = common_size(header.size.image, steps, 0);
    if w == 0 || h == 0 {
        return Err(Malformed);
    }
    Ok(ImageHeader {
        width: w as u32,
        height: h as u32,
        levels: useful_levels(&header.size, &header.params),
        components,
        tiles: header.size.grid(),
        tile_size: header.size.tile,
        color: wrapper.color,
        has_palette: wrapper.palette.is_some(),
        grid: header.size.image,
    })
}

/// The most halvings that leave something of the image, and no more than any
/// component has levels.
fn useful_levels(size: &codestream::Size, params: &codestream::Params) -> u8 {
    let steps = size.components.iter().map(|c| (c.dx, c.dy));
    let levels = params.components.iter().filter_map(|c| c.coding);
    let levels = levels.map(|c| c.levels).max().unwrap_or(0);
    let visible = |&reduce: &u8| {
        let (w, h) = common_size(size.image, steps.clone(), reduce);
        w > 0 && h > 0
    };
    (0..=levels).rev().find(visible).unwrap_or(0)
}

/// The size that all components are brought to: that of the finest one.
fn common_size(grid: Rect, steps: impl Iterator<Item = (u8, u8)>, reduce: u8) -> (usize, usize) {
    let (dx, dy) = finest(steps);
    let rect = grid.subsample(dx, dy).reduce(reduce.into());
    (rect.w(), rect.h())
}
fn finest(steps: impl Iterator<Item = (u8, u8)>) -> (u8, u8) {
    steps.fold((u8::MAX, u8::MAX), |(a, b), (x, y)| (a.min(x), b.min(y)))
}

/// Decode an image for display.
///
/// Damaged data gives what could be read, with [`Image::complete`] unset.
///
/// # Errors
/// Returns an error if there is no usable header or the image needs more
/// memory than allowed.
pub fn decode_image(data: &[u8], options: &Options) -> Result<Image, Error> {
    if data.len() > MAX_INPUT_BYTES {
        return Err(Limit);
    }
    let wrapper = boxes::parse(data)?;
    let header = codestream::header(wrapper.stream)?;
    let wide = header.size.components.iter().any(|c| c.bits > 8);
    if wide {
        let decoded = decode_samples::<u16>(&header, data.len(), options)?;
        channels(wrapper, &header, decoded, options)
    } else {
        let decoded = decode_samples::<u8>(&header, data.len(), options)?;
        channels(wrapper, &header, decoded, options)
    }
}

/// Consecutive components on the same grid, stored interleaved.
pub(crate) struct Group {
    pub(crate) components: Range<usize>,
    /// Extent on the grid of the components, after reduction.
    pub(crate) rect: Rect,
}
impl Group {
    pub(crate) fn len(&self, rect: Rect) -> usize {
        rect.w() * rect.h() * self.components.len()
    }
}

struct Decoded<O> {
    width: usize,
    height: usize,
    samples: Vec<O>,
    reduce: u8,
    complete: bool,
}

/// Allocate zeros, or report that there is not enough memory.
pub(crate) fn zeros<T: Copy + Default>(n: usize) -> Result<Vec<T>, Error> {
    Vec::<T>::new().try_reserve_exact(n).map_err(|_| Limit)?;
    // Unlike resizing, this leaves the pages untouched.
    Ok(vec![T::default(); n])
}

fn decode_samples<O: Output>(
    header: &Header<'_>,
    input_bytes: usize,
    options: &Options,
) -> Result<Decoded<O>, Error> {
    let size = &header.size;
    let steps = size.components.iter().map(|c| (c.dx, c.dy));
    let levels = useful_levels(size, &header.params);
    let reduce = options.reduce.min(levels);
    let (width, height) = common_size(size.image, steps, reduce);
    if width == 0 || height == 0 {
        return Err(Malformed);
    }
    if size.image.w() as u64 * size.image.h() as u64 > MAX_GRID_POSITIONS {
        return Err(Limit);
    }
    let mut groups: Vec<Group> = Vec::new();
    for same in size
        .components
        .chunk_by(|a, b| (a.dx, a.dy) == (b.dx, b.dy))
    {
        let start = groups.last().map_or(0, |g| g.components.end);
        groups.push(Group {
            components: start..start + same.len(),
            rect: size
                .image
                .subsample(same[0].dx, same[0].dy)
                .reduce(reduce.into()),
        });
    }

    // Check the output, and the planes it is assembled from, up front.
    let count = size.components.len();
    let output = width.checked_mul(height).and_then(|n| n.checked_mul(count));
    let output = output
        .and_then(|n| n.checked_mul(size_of::<O>()))
        .ok_or(Limit)?;
    let planes = if groups.len() > 1 { output } else { 0 };
    let output_bytes = output.checked_add(planes).ok_or(Limit)?;
    if output_bytes > options.max_memory_bytes
        || output > MAX_SPARSE_OUTPUT_BYTES && output / MAX_EXPANSION > input_bytes
    {
        return Err(Limit);
    }

    let parts = TileParts::parse(header)?;
    let mut canvases = Vec::with_capacity(groups.len());
    for g in &groups {
        canvases.push(zeros::<O>(g.len(g.rect))?);
    }
    let decoder = Decoder {
        header,
        groups: &groups,
        reduce,
        tiles: parts.groups().count(),
        memory: options.max_memory_bytes - output_bytes,
    };
    let complete = decoder.tiles(&parts, options.threads.max(1), &mut canvases)?;
    let samples = if let [_] = &groups[..] {
        canvases.pop().unwrap_or_default()
    } else {
        merge(header, &groups, &canvases, (width, height), reduce)?
    };
    Ok(Decoded {
        width,
        height,
        samples,
        reduce,
        complete: complete && parts.complete,
    })
}

/// Bring the components of every group to the common size, repeating samples.
fn merge<O: Output>(
    header: &Header<'_>,
    groups: &[Group],
    canvases: &[Vec<O>],
    (width, height): (usize, usize),
    reduce: u8,
) -> Result<Vec<O>, Error> {
    let size = &header.size;
    let (fx, fy) = finest(size.components.iter().map(|c| (c.dx, c.dy)));
    let origin = size.image.subsample(fx, fy).reduce(reduce.into());
    let count = size.components.len();
    let mut samples = zeros::<O>(width * height * count)?;
    for (group, canvas) in groups.iter().zip(canvases) {
        let n = group.components.len();
        let rect = group.rect;
        if rect.is_empty() {
            continue;
        }
        let step = size.components[group.components.start];
        // The last sample of the group at or before each output sample.
        let source = |i: usize, low: u32, fine: u8, coarse: u8, start: u32, len: usize| {
            let at = (u64::from(low) + i as u64) * u64::from(fine) / u64::from(coarse);
            (at.saturating_sub(start.into()) as usize).min(len - 1)
        };
        let columns: Vec<usize> = (0..width)
            .map(|x| n * source(x, origin.x0, fx, step.dx, rect.x0, rect.w()))
            .collect();
        for (y, row) in samples.chunks_exact_mut(width * count).enumerate() {
            let y = source(y, origin.y0, fy, step.dy, rect.y0, rect.h());
            let from = &canvas[y * rect.w() * n..][..rect.w() * n];
            for (pixel, &x) in row.chunks_exact_mut(count).zip(&columns) {
                pixel[group.components.clone()].copy_from_slice(&from[x..][..n]);
            }
        }
    }
    Ok(samples)
}

/// Apply the palette and the channel definitions.
fn channels<O: Output>(
    wrapper: Wrapper<'_>,
    header: &Header<'_>,
    mut decoded: Decoded<O>,
    options: &Options,
) -> Result<Image, Error> {
    let mut channels: Vec<Channel> = header
        .size
        .components
        .iter()
        .map(|c| Channel {
            bits: c.bits.min(MAX_OUTPUT_BITS),
            signed: c.signed,
        })
        .collect();
    let (width, height) = (decoded.width, decoded.height);
    let mut samples = None;
    let mut palette_applied = false;
    if let Some(palette) = wrapper.palette.filter(|_| options.apply_palette) {
        let mut mapping = wrapper.mapping;
        if mapping.is_empty() {
            // Every column applies to the first component.
            mapping = (0..palette.columns.len())
                .map(|column| ChannelMap {
                    component: 0,
                    column: Some(column as u8),
                })
                .collect();
        }
        let sources = channels.len();
        let columns = palette.columns.len();
        let valid = |m: &ChannelMap| {
            usize::from(m.component) < sources && m.column.is_none_or(|c| usize::from(c) < columns)
        };
        if mapping.iter().all(valid) {
            let source = |m: &ChannelMap| channels[usize::from(m.component)];
            let mapped: Vec<Channel> = mapping
                .iter()
                .map(|m| {
                    let column = m.column.map(|c| palette.columns[usize::from(c)]);
                    column.map_or_else(
                        || source(m),
                        |(bits, signed)| Channel {
                            bits: bits.min(MAX_OUTPUT_BITS),
                            signed,
                        },
                    )
                })
                .collect();
            let length = width * height * mapped.len();
            let narrow = mapped.iter().all(|c| c.bits <= 8);
            let bytes = length.saturating_mul(if narrow { 1 } else { 2 });
            if bytes.saturating_add(size_of_val(&decoded.samples[..])) > options.max_memory_bytes {
                return Err(Limit);
            }
            let lookup = |pixel: &[O], m: &ChannelMap| {
                let v = pixel[usize::from(m.component)].get();
                m.column.map_or(v, |column| {
                    let row = usize::from(v).min(palette.values.len() / columns - 1);
                    let column = usize::from(column);
                    let (bits, signed) = palette.columns[column];
                    let v = palette.values[row * columns + column];
                    // Signed entries are stored like signed samples.
                    let bits = bits.min(MAX_OUTPUT_BITS);
                    if signed { v ^ 1 << (bits - 1) } else { v }
                })
            };
            let pixels = decoded.samples.chunks_exact(sources);
            let values = pixels.flat_map(|p| mapping.iter().map(move |m| lookup(p, m)));
            samples = Some(if narrow {
                Samples::U8(values.map(|v| v as u8).collect())
            } else {
                Samples::U16(values.collect())
            });
            channels = mapped;
            palette_applied = true;
            decoded.samples = Vec::new();
        }
    }

    let chroma_subsampled = !palette_applied
        && matches!(header.size.components[..], [a, b, c, ..]
            if (b.dx, b.dy) == (c.dx, c.dy)
                && b.dx >= a.dx
                && b.dy >= a.dy
                && (a.dx, a.dy) != (b.dx, b.dy));

    // Colors go first, in the order of the color space.
    let count = channels.len();
    let mut opacity = None;
    let mut order: Vec<usize> = (0..count).collect();
    let mut rank = vec![u32::MAX; count];
    for d in &wrapper.definitions {
        let channel = usize::from(d.channel);
        let Some(rank) = rank.get_mut(channel) else {
            continue;
        };
        match (d.kind, d.association) {
            (0, 1..=0xfffe) => *rank = d.association.into(),
            (1 | 2, _) if opacity.is_none() => {
                opacity = Some(Opacity {
                    channel,
                    premultiplied: d.kind == 2,
                });
            }
            _ => {}
        }
    }
    order.sort_by_key(|&c| rank[c]);
    if let Some(opacity) = &mut opacity {
        opacity.channel = order
            .iter()
            .position(|&c| c == opacity.channel)
            .unwrap_or(0);
    }
    let mut samples = match samples {
        Some(samples) => samples,
        None => O::wrap(decoded.samples),
    };
    if !order.is_sorted() {
        match &mut samples {
            Samples::U8(v) => reorder(v, &order),
            Samples::U16(v) => reorder(v, &order),
        }
        channels = order.iter().map(|&c| channels[c]).collect();
    }
    Ok(Image {
        width: width as u32,
        height: height as u32,
        channels,
        samples,
        color: wrapper.color,
        palette_applied,
        opacity,
        chroma_subsampled,
        reduce: decoded.reduce,
        complete: decoded.complete,
    })
}

fn reorder<O: Output>(samples: &mut [O], order: &[usize]) {
    let mut pixel = vec![O::default(); order.len()];
    for p in samples.chunks_exact_mut(order.len()) {
        pixel.copy_from_slice(p);
        for (to, &from) in p.iter_mut().zip(order) {
            *to = pixel[from];
        }
    }
}

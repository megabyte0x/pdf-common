//! The full pipeline: preprocessing, layout, line recognition and word
//! assembly.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::binary::BinaryImage;
use crate::components::Components;
use crate::decode::DecodedChar;
use crate::image::{GrayImage, Rect};
use crate::layout::{self, PageSegMode, TextLine};
use crate::lexicon::{Lexicon, is_word_punctuation};
use crate::linerec::{self, Decoder, LineResult};
use crate::model::Model;
use crate::output::{Block, Line, Page, Word};
use crate::preprocess::{self, Rotation};
use crate::{Limits, OcrError};

/// Text smaller than this (median component height, pixels) is scaled up
/// before layout analysis.
const SMALL_TEXT_PX: u32 = 6;
/// Target text height when scaling small text up.
const TARGET_TEXT_PX: u32 = 24;
/// Largest upscaling factor.
const UPSCALE_MAX: u32 = 4;
/// Skew below this many degrees is left alone.
const SKEW_MIN_DEGREES: f32 = 0.1;
/// Confidence points lost per unit of log probability (natural log) of the
/// least certain character in a word.
const CONFIDENCE_PER_LOG_P: f32 = 10.0;
/// Hard cap on candidate lines scored per quarter turn during orientation
/// detection.
pub const ORIENTATION_SAMPLE_LINES_MAX: u32 = 64;
/// Default number of candidate lines scored per quarter turn.
const DEFAULT_ORIENTATION_SAMPLE_LINES: u32 = 6;
/// Default cropped-pixel budget per quarter turn during orientation detection.
const DEFAULT_ORIENTATION_SAMPLE_PIXELS: u64 = 1 << 20;
/// Default minimum relative lead over the runner-up rotation before committing.
const DEFAULT_ORIENTATION_TIE_MARGIN: f32 = 0.05;
/// Relative weight of non-alphanumeric symbols during orientation scoring.
const SYMBOL_ORIENTATION_WEIGHT: f64 = 0.25;

/// How the image is binarised for layout analysis (recognition always
/// uses the gray image).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Binarization {
    /// Otsu's global threshold.
    Otsu,
    /// Sauvola's local threshold; a `half_window` of 0 picks one from the
    /// image size.
    Sauvola {
        /// Half the side of the square window, in pixels.
        half_window: u32,
        /// Sensitivity, typically 0.2 to 0.5.
        k: f32,
    },
}

/// Settings for [`recognize`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// Page segmentation mode.
    pub mode: PageSegMode,
    /// Binarisation used for layout analysis.
    pub binarization: Binarization,
    /// Detect and correct page skew (up to ±15 degrees).
    pub deskew: bool,
    /// Remove ink specks of at most this many pixels before layout (0
    /// keeps everything).
    pub speck_area_max: u32,
    /// How network outputs are decoded.
    pub decoder: Decoder,
    /// Worker threads for line recognition (1 runs on the calling thread).
    pub threads: usize,
    /// Resource limits.
    pub limits: Limits,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: PageSegMode::Auto,
            binarization: Binarization::Otsu,
            deskew: true,
            speck_area_max: 2,
            decoder: Decoder::default(),
            threads: 1,
            limits: Limits::default(),
        }
    }
}

/// Bounds and tie-breaking settings for automatic quarter-turn orientation
/// detection in [`recognize_with`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrientationOptions {
    /// Most candidate text lines scored per quarter turn (`1..=64`). Default: 6.
    pub sample_lines_max: u32,
    /// Most cropped line pixels scored per quarter turn. Default: 1 048 576.
    pub sample_pixels_max: u64,
    /// Minimum relative lead `(best - second) / best` over the runner-up
    /// required to choose a rotation; ties and smaller leads abstain and
    /// return [`Rotation::None`]. Must be finite and in `0.0..=1.0`.
    /// Default: `0.05`.
    pub tie_margin: f32,
}

impl Default for OrientationOptions {
    fn default() -> Self {
        Self {
            sample_lines_max: DEFAULT_ORIENTATION_SAMPLE_LINES,
            sample_pixels_max: DEFAULT_ORIENTATION_SAMPLE_PIXELS,
            tie_margin: DEFAULT_ORIENTATION_TIE_MARGIN,
        }
    }
}

/// How quarter-turn page orientation is handled before deskewing in
/// [`recognize_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Orientation {
    /// Assume the image is already upright (`Rotation::None`).
    #[default]
    Off,
    /// Apply a caller-specified quarter-turn rotation without detection.
    Fixed(Rotation),
    /// Score capped line samples at all four quarter turns before deskewing
    /// and apply the winner, abstaining (`Rotation::None`) on blank pages or
    /// ties.
    Auto(OrientationOptions),
}

impl Orientation {
    /// Automatic quarter-turn detection with default bounds and tie margin.
    #[must_use]
    pub fn auto() -> Self {
        Self::Auto(OrientationOptions::default())
    }
}

/// How working coordinates map back to the input image.
#[derive(Clone, Copy, Debug)]
struct Transform {
    rotation: Rotation,
    orig_width: u32,
    orig_height: u32,
    rot_width: u32,
    rot_height: u32,
    scale: u32,
    skew_degrees: f32,
}

impl Transform {
    /// Maps a rectangle of the working image back through scale, deskew, and
    /// quarter-turn rotation into the input image's coordinate system.
    fn rect_back(&self, r: &Rect) -> Rect {
        let s = self.scale as f32;
        let (sw, sh) = (self.rot_width * self.scale, self.rot_height * self.scale);
        let corners = [(r.x0, r.y0), (r.x1, r.y0), (r.x0, r.y1), (r.x1, r.y1)];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in corners {
            let (px, py) = if self.skew_degrees == 0.0 {
                (x as f32, y as f32)
            } else {
                preprocess::rotate_point_back(x as f32, y as f32, sw, sh, self.skew_degrees)
            };
            let (ix, iy) = preprocess::rotate_quarter_point_back(
                px / s,
                py / s,
                self.orig_width,
                self.orig_height,
                self.rotation,
            );
            x0 = x0.min(ix);
            y0 = y0.min(iy);
            x1 = x1.max(ix);
            y1 = y1.max(iy);
        }
        let clamp = |v: f32, max: u32| v.round().clamp(0.0, max as f32) as u32;
        let left = clamp(x0, self.orig_width);
        let top = clamp(y0, self.orig_height);
        let right = clamp(x1, self.orig_width).max(left);
        let bottom = clamp(y1, self.orig_height).max(top);
        Rect::new(left, top, right, bottom)
    }
}

/// Recognises the text of a page image.
///
/// Equivalent to [`recognize_with`] with no lexicon and [`Orientation::Off`].
///
/// # Errors
/// [`OcrError::LimitExceeded`] when the image or the work it implies is
/// over `options.limits`; other errors only for models whose network
/// cannot run on the line images.
pub fn recognize(model: &Model, image: &GrayImage, options: &Options) -> Result<Page, OcrError> {
    let (page, _) = recognize_with(model, image, options, None, Orientation::Off)?;
    Ok(page)
}

/// Recognises the text of a page image with optional lexicon-constrained beam
/// search and quarter-turn orientation detection.
///
/// When `orientation` is [`Orientation::Auto`], capped line samples are scored
/// at all four quarter turns before deskewing; blank pages and ties abstain
/// and return [`Rotation::None`]. Every bounding box in the returned [`Page`]
/// is mapped back through both deskewing and the applied [`Rotation`] into the
/// input image's coordinate system, and `page.width` / `page.height` always
/// equal the input image's dimensions.
///
/// When `lexicon` is `Some` and `options.decoder` is [`Decoder::Beam`], the
/// beam search scores character prefixes and complete words in the caller's
/// trie while retaining out-of-vocabulary words such as proper names and
/// numbers. Under [`Decoder::Greedy`], `lexicon` is ignored during decoding.
///
/// # Errors
/// [`OcrError::LimitExceeded`] when the image, orientation sample line cap, or
/// implied work exceeds limits; [`OcrError::Invalid`] when `orientation` has
/// invalid parameters; other errors only for models whose network cannot run
/// on the line images.
pub fn recognize_with(
    model: &Model,
    image: &GrayImage,
    options: &Options,
    lexicon: Option<&Lexicon>,
    orientation: Orientation,
) -> Result<(Page, Rotation), OcrError> {
    crate::image::check_dimensions(image.width(), image.height(), &options.limits)?;
    let (rotation, samples) = match orientation {
        Orientation::Off => (Rotation::None, Vec::new()),
        Orientation::Fixed(rot) => (rot, Vec::new()),
        Orientation::Auto(orient_opts) => {
            detect_orientation(model, image, options, lexicon, &orient_opts)?
        }
    };
    let oriented: Cow<'_, GrayImage> = match rotation {
        Rotation::None => Cow::Borrowed(image),
        _ => Cow::Owned(preprocess::rotate_quarter(image, rotation)),
    };
    let (gray, binary, transform) =
        prepare(&oriented, options, rotation, image.width(), image.height())?;
    let components = Components::find(&binary, options.limits.components_max)?;
    let layout = layout::analyze(&components, options.mode, &options.limits)?;
    let lines: Vec<&TextLine> = layout.blocks.iter().flat_map(|b| b.lines.iter()).collect();
    let results = recognize_lines(
        model,
        &gray,
        &components,
        &lines,
        options,
        lexicon,
        &samples,
    )?;
    let mut results = results.into_iter();
    let mut blocks = Vec::with_capacity(layout.blocks.len());
    for block in &layout.blocks {
        let mut out_lines = Vec::with_capacity(block.lines.len());
        for line in &block.lines {
            let (crop, result) = results.next().ok_or(OcrError::Invalid("line results"))?;
            let words = assemble_words(&components, line, &crop, &result, model)
                .into_iter()
                .map(|mut w| {
                    w.bbox = transform.rect_back(&w.bbox);
                    w
                })
                .collect::<Vec<_>>();
            if !words.is_empty() {
                out_lines.push(Line {
                    bbox: transform.rect_back(&line.bbox),
                    words,
                });
            }
        }
        if !out_lines.is_empty() {
            blocks.push(Block {
                bbox: transform.rect_back(&block.bbox),
                lines: out_lines,
            });
        }
    }
    let page = Page {
        width: image.width(),
        height: image.height(),
        blocks,
        skew_degrees: transform.skew_degrees,
    };
    Ok((page, rotation))
}

/// A recognised line image kept for reuse: recognition depends only on the
/// line image (with the model, decoder and lexicon fixed), so a later line
/// whose image is identical has the same result.
struct Sample {
    image: GrayImage,
    result: LineResult,
}

/// Validates orientation options and scores capped line samples at all four
/// quarter turns before deskewing. Returns the chosen rotation and the
/// sample lines recognised at that rotation (none when it abstains), which
/// the final pass reuses when it cuts out the same line images.
fn detect_orientation(
    model: &Model,
    image: &GrayImage,
    options: &Options,
    lexicon: Option<&Lexicon>,
    orient_opts: &OrientationOptions,
) -> Result<(Rotation, Vec<Sample>), OcrError> {
    validate_orientation_options(orient_opts)?;
    let mut base_gray = image.clone();
    let mut base_binary = binarize(&base_gray, options.binarization);
    if base_binary.ink_count() * 2 > base_binary.ink().len() {
        base_gray = preprocess::invert(&base_gray);
        base_binary = binarize(&base_gray, options.binarization);
    }
    if base_binary.ink_count() == 0 {
        return Ok((Rotation::None, Vec::new()));
    }
    if options.speck_area_max > 0 {
        let base_components = Components::find(&base_binary, options.limits.components_max)?;
        for run in base_components.runs() {
            if base_components.get(run.component).area <= options.speck_area_max {
                for x in run.x0..run.x1 {
                    base_binary.clear(x, run.y);
                }
            }
        }
        if base_binary.ink_count() == 0 {
            return Ok((Rotation::None, Vec::new()));
        }
    }
    let mut scores = [(Rotation::None, 0.0f64); 4];
    let mut samples: [Vec<Sample>; 4] = Default::default();
    for ((slot, kept), rotation) in scores.iter_mut().zip(&mut samples).zip(Rotation::ALL) {
        let (rot_gray, rot_binary): (Cow<'_, GrayImage>, Cow<'_, BinaryImage>) = match rotation {
            Rotation::None => (Cow::Borrowed(&base_gray), Cow::Borrowed(&base_binary)),
            _ => (
                Cow::Owned(preprocess::rotate_quarter(&base_gray, rotation)),
                Cow::Owned(preprocess::rotate_quarter_binary(&base_binary, rotation)),
            ),
        };
        let components = Components::find(&rot_binary, options.limits.components_max)?;
        let layout = layout::analyze(&components, options.mode, &options.limits)?;
        let all_lines: Vec<&TextLine> = layout.blocks.iter().flat_map(|b| b.lines.iter()).collect();
        let selected = select_sample_lines(&rot_gray, &all_lines, orient_opts);
        let score = if selected.is_empty() {
            0.0
        } else {
            let results = recognize_lines(
                model,
                &rot_gray,
                &components,
                &selected,
                options,
                lexicon,
                &[],
            )?;
            let score = score_orientation_samples(model, &results, lexicon);
            *kept = selected
                .iter()
                .zip(results)
                .map(|(line, (_, result))| Sample {
                    image: line_image(&rot_gray, &components, line).1,
                    result,
                })
                .collect();
            score
        };
        *slot = (rotation, score);
    }
    let chosen = select_orientation(scores, orient_opts.tie_margin);
    let index = Rotation::ALL.iter().position(|&r| r == chosen).unwrap_or(0);
    Ok((chosen, std::mem::take(&mut samples[index])))
}

fn validate_orientation_options(orient_opts: &OrientationOptions) -> Result<(), OcrError> {
    if orient_opts.sample_lines_max == 0 {
        return Err(OcrError::Invalid(
            "orientation sample line cap must be at least 1",
        ));
    }
    OcrError::check_limit(
        "orientation sample line cap",
        u64::from(orient_opts.sample_lines_max),
        u64::from(ORIENTATION_SAMPLE_LINES_MAX),
    )?;
    if orient_opts.sample_pixels_max == 0 {
        return Err(OcrError::Invalid(
            "orientation sample pixel cap must be at least 1",
        ));
    }
    if !orient_opts.tie_margin.is_finite() || !(0.0..=1.0).contains(&orient_opts.tie_margin) {
        return Err(OcrError::Invalid("orientation tie margin"));
    }
    Ok(())
}

/// Picks up to `sample_lines_max` informative lines within `sample_pixels_max`
/// cropped pixels, deterministically ordered.
fn select_sample_lines<'a>(
    gray: &GrayImage,
    lines: &[&'a TextLine],
    orient_opts: &OrientationOptions,
) -> Vec<&'a TextLine> {
    let mut ranked: Vec<usize> = (0..lines.len()).collect();
    ranked.sort_by_key(|&index| {
        let line = lines[index];
        (
            Reverse(line.components.len()),
            Reverse(line.bbox.width()),
            index,
        )
    });
    let cap = orient_opts.sample_lines_max as usize;
    let mut selected = Vec::with_capacity(cap.min(lines.len()));
    let mut used_pixels = 0u64;
    for index in ranked {
        let line = lines[index];
        let rect = line_crop_rect(gray.width(), gray.height(), line);
        let pixels = u64::from(rect.width()) * u64::from(rect.height());
        if pixels == 0 || used_pixels.saturating_add(pixels) > orient_opts.sample_pixels_max {
            continue;
        }
        used_pixels += pixels;
        selected.push(line);
        if selected.len() >= cap {
            break;
        }
    }
    selected
}

/// Scores one orientation from its recognised sample lines.
fn score_orientation_samples(
    model: &Model,
    results: &[LineOutput],
    lexicon: Option<&Lexicon>,
) -> f64 {
    let mut score = 0.0f64;
    let mut word_buf = String::new();
    for (_, line) in results {
        word_buf.clear();
        for c in &line.chars {
            let text = model.unicharset.text(c.unichar as usize);
            if text == " " {
                score += lexicon_match_score(lexicon, &word_buf);
                word_buf.clear();
                continue;
            }
            let prob = f64::from(c.certainty.exp());
            let weight = if text.chars().any(char::is_alphanumeric) {
                1.0
            } else {
                SYMBOL_ORIENTATION_WEIGHT
            };
            score += prob * weight;
            if lexicon.is_some() {
                word_buf.push_str(text);
            }
        }
        score += lexicon_match_score(lexicon, &word_buf);
    }
    score
}

fn lexicon_match_score(lexicon: Option<&Lexicon>, raw_word: &str) -> f64 {
    let Some(lex) = lexicon else {
        return 0.0;
    };
    let trimmed = raw_word.trim_matches(is_word_punctuation);
    if !trimmed.is_empty() && lex.contains(trimmed) {
        f64::from(lex.word_bonus()) * 0.5
    } else {
        0.0
    }
}

/// Chooses the winning quarter turn from four orientation scores, abstaining
/// (`Rotation::None`) on zero scores, exact ties, or leads within `tie_margin`.
fn select_orientation(scores: [(Rotation, f64); 4], tie_margin: f32) -> Rotation {
    let mut ranked = scores;
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (best_rot, best) = ranked[0];
    let (_, second) = ranked[1];
    if !best.is_finite() || best <= 0.0 {
        return Rotation::None;
    }
    if best - second <= f64::from(tie_margin) * best {
        return Rotation::None;
    }
    best_rot
}

/// Polarity, deskew, scale normalisation and binarisation.
fn prepare(
    image: &GrayImage,
    options: &Options,
    rotation: Rotation,
    orig_width: u32,
    orig_height: u32,
) -> Result<(GrayImage, BinaryImage, Transform), OcrError> {
    let mut gray = image.clone();
    let mut binary = binarize(&gray, options.binarization);
    if binary.ink_count() * 2 > binary.ink().len() {
        gray = preprocess::invert(&gray);
        binary = binarize(&gray, options.binarization);
    }
    let mut transform = Transform {
        rotation,
        orig_width,
        orig_height,
        rot_width: image.width(),
        rot_height: image.height(),
        scale: 1,
        skew_degrees: 0.0,
    };
    if options.deskew {
        let angle = preprocess::estimate_skew(&binary);
        if angle.abs() >= SKEW_MIN_DEGREES {
            gray = preprocess::rotate(&gray, angle, paper_level(&gray));
            binary = binarize(&gray, options.binarization);
            transform.skew_degrees = angle;
        }
    }
    let factor = upscale_factor(&binary, &options.limits)?;
    if factor > 1 {
        gray = preprocess::resize(&gray, gray.width() * factor, gray.height() * factor);
        binary = binarize(&gray, options.binarization);
        transform.scale = factor;
        // The rotation was applied before scaling; undo it in scaled units.
    }
    if options.speck_area_max > 0 {
        preprocess::remove_specks(&mut binary, options.speck_area_max * factor * factor);
    }
    Ok((gray, binary, transform))
}

fn binarize(gray: &GrayImage, method: Binarization) -> BinaryImage {
    match method {
        Binarization::Otsu => preprocess::binarize_otsu(gray),
        Binarization::Sauvola { half_window, k } => {
            let auto = (gray.width().min(gray.height()) / 40).clamp(8, 64);
            let half = if half_window == 0 { auto } else { half_window };
            preprocess::binarize_sauvola(gray, half, k.clamp(0.0, 1.0))
        }
    }
}

/// The 90th percentile gray level: the paper colour.
fn paper_level(gray: &GrayImage) -> u8 {
    let mut histogram = [0u64; 256];
    for &p in gray.pixels() {
        histogram[p as usize] += 1;
    }
    let target = gray.pixels().len() as u64 * 9 / 10;
    let mut seen = 0u64;
    for (level, &count) in histogram.iter().enumerate() {
        seen += count;
        if seen > target {
            return level as u8;
        }
    }
    255
}

/// Scale factor that brings small text to a workable size.
fn upscale_factor(binary: &BinaryImage, limits: &Limits) -> Result<u32, OcrError> {
    let components = Components::find(binary, limits.components_max)?;
    let mut heights: Vec<u32> = components
        .all()
        .iter()
        .filter(|c| c.area >= 3 && c.bbox.height() >= 3)
        .map(|c| c.bbox.height())
        .collect();
    if heights.len() < 8 {
        return Ok(1);
    }
    let mid = heights.len() / 2;
    let median = *heights.select_nth_unstable(mid).1;
    if median >= SMALL_TEXT_PX {
        return Ok(1);
    }
    let mut factor = TARGET_TEXT_PX.div_ceil(median).clamp(1, UPSCALE_MAX);
    let pixels = u64::from(binary.width()) * u64::from(binary.height());
    while factor > 1
        && (pixels * u64::from(factor * factor) > limits.image_pixels_max
            || u64::from(binary.width().max(binary.height()) * factor)
                > u64::from(limits.image_side_max))
    {
        factor -= 1;
    }
    Ok(factor)
}

/// The crop rectangle and recognition result of each line.
type LineOutput = (Rect, LineResult);

/// Recognises `lines`, taking the result of any line whose image equals
/// one of `known` from there.
fn recognize_lines(
    model: &Model,
    gray: &GrayImage,
    components: &Components,
    lines: &[&TextLine],
    options: &Options,
    lexicon: Option<&Lexicon>,
    known: &[Sample],
) -> Result<Vec<LineOutput>, OcrError> {
    let threads = options.threads.clamp(1, 64).min(lines.len().max(1));
    let run = |index: usize| -> Result<LineOutput, OcrError> {
        let (crop_rect, crop) = line_image(gray, components, lines[index]);
        if let Some(sample) = known.iter().find(|s| s.image == crop) {
            return Ok((crop_rect, sample.result.clone()));
        }
        let result = linerec::recognize_line(model, &crop, options.decoder, lexicon)?;
        Ok((crop_rect, result))
    };
    if threads == 1 {
        return (0..lines.len()).map(run).collect();
    }
    let next = AtomicUsize::new(0);
    let mut collected: Vec<(usize, Result<LineOutput, OcrError>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= lines.len() {
                            break;
                        }
                        done.push((index, run(index)));
                    }
                    done
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    });
    if collected.len() != lines.len() {
        return Err(OcrError::Invalid("a recognition thread stopped"));
    }
    collected.sort_by_key(|(index, _)| *index);
    collected.into_iter().map(|(_, r)| r).collect()
}

/// Padded crop rectangle around `line` within an image of `width` x `height`.
fn line_crop_rect(width: u32, height: u32, line: &TextLine) -> Rect {
    let pad = (line.text_height / 5).clamp(3, 12);
    let b = line.bbox;
    Rect::new(
        b.x0.saturating_sub(pad),
        b.y0.saturating_sub(pad),
        (b.x1 + pad).min(width),
        (b.y1 + pad).min(height),
    )
}

/// Cuts a line out of the page with some padding, painting over ink that
/// belongs to other lines or to noise.
fn line_image(gray: &GrayImage, components: &Components, line: &TextLine) -> (Rect, GrayImage) {
    let rect = line_crop_rect(gray.width(), gray.height(), line);
    let mut crop = gray.crop(&rect);
    let paper = paper_level(&crop);
    let mut members: Vec<usize> = line.components.clone();
    members.sort_unstable();
    let (w, h) = (crop.width(), crop.height());
    let rows = components.runs_in_rows(rect.y0.saturating_sub(1), rect.y1 + 1);
    for run in rows {
        if members.binary_search(&run.component).is_ok() {
            continue;
        }
        let x0 = run.x0.saturating_sub(1).max(rect.x0) - rect.x0;
        let x1 = (run.x1 + 1).min(rect.x1).saturating_sub(rect.x0);
        for dy in [-1i64, 0, 1] {
            let y = i64::from(run.y) + dy - i64::from(rect.y0);
            if y < 0 || y >= i64::from(h) || x0 >= x1 {
                continue;
            }
            let start = y as usize * w as usize;
            crop.pixels_mut()[start + x0 as usize..start + x1 as usize].fill(paper);
        }
    }
    (rect, crop)
}

/// Splits the line's characters into words at spaces and gives each word
/// the components that fall in its span.
fn assemble_words(
    components: &Components,
    line: &TextLine,
    crop: &Rect,
    result: &LineResult,
    model: &Model,
) -> Vec<Word> {
    let mut groups: Vec<Vec<&DecodedChar>> = vec![Vec::new()];
    for c in &result.chars {
        if model.unicharset.text(c.unichar as usize) == " " {
            if groups.last().is_some_and(|g| !g.is_empty()) {
                groups.push(Vec::new());
            }
        } else if let Some(g) = groups.last_mut() {
            g.push(c);
        }
    }
    groups.retain(|g| !g.is_empty());
    let to_px = |step: usize| crop.x0 as f32 + step as f32 * result.pixels_per_step;
    let spans: Vec<(f32, f32)> = groups
        .iter()
        .map(|g| (to_px(g[0].start), to_px(g[g.len() - 1].end)))
        .collect();
    let mut boxes = vec![Rect::default(); groups.len()];
    for &index in &line.components {
        let r = components.get(index).bbox;
        let cx = (r.x0 + r.x1) as f32 / 2.0;
        if let Some(word) = nearest_span(&spans, cx) {
            boxes[word] = boxes[word].union(&r);
        }
    }
    groups
        .iter()
        .zip(spans)
        .zip(boxes)
        .map(|((g, (x0, x1)), bbox)| {
            let text: String = g
                .iter()
                .map(|c| model.unicharset.text(c.unichar as usize))
                .collect();
            let certainty = g.iter().map(|c| c.certainty).fold(0f32, f32::min);
            let bbox = if bbox.is_empty() {
                let left = (x0.max(0.0) as u32).min(line.bbox.x1);
                Rect::new(
                    left,
                    line.bbox.y0,
                    (x1.max(0.0) as u32).clamp(left, line.bbox.x1.max(left)),
                    line.bbox.y1,
                )
            } else {
                bbox
            };
            Word {
                text,
                bbox,
                confidence: (100.0 + CONFIDENCE_PER_LOG_P * certainty).clamp(0.0, 100.0),
            }
        })
        .collect()
}

/// The span containing `x`, or the one whose edge is nearest.
fn nearest_span(spans: &[(f32, f32)], x: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (index, &(x0, x1)) in spans.iter().enumerate() {
        let distance = if x < x0 {
            x0 - x
        } else if x > x1 {
            x - x1
        } else {
            0.0
        };
        if best.is_none_or(|(_, d)| distance < d) {
            best = Some((index, distance));
        }
    }
    best.map(|(i, _)| i)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn spans_pick_the_nearest_word() {
        let spans = [(0.0, 10.0), (20.0, 30.0)];
        assert_eq!(nearest_span(&spans, 5.0), Some(0));
        assert_eq!(nearest_span(&spans, 14.0), Some(0));
        assert_eq!(nearest_span(&spans, 16.0), Some(1));
        assert_eq!(nearest_span(&spans, 99.0), Some(1));
        assert_eq!(nearest_span(&[], 1.0), None);
    }

    #[test]
    fn transform_maps_scaled_rects_back() {
        let t = Transform {
            rotation: Rotation::None,
            orig_width: 50,
            orig_height: 40,
            rot_width: 50,
            rot_height: 40,
            scale: 2,
            skew_degrees: 0.0,
        };
        assert_eq!(
            t.rect_back(&Rect::new(10, 20, 30, 200)),
            Rect::new(5, 10, 15, 40)
        );
    }

    #[test]
    fn transform_inverts_quarter_turns_and_deskew() {
        let (orig_w, orig_h) = (200u32, 100u32);
        let input_box = Rect::new(20, 15, 60, 35);
        for rot in Rotation::ALL {
            let (rot_w, rot_h) = match rot {
                Rotation::None | Rotation::Cw180 => (orig_w, orig_h),
                Rotation::Cw90 | Rotation::Cw270 => (orig_h, orig_w),
            };
            // Forward quarter-turn of input_box into oriented space.
            let oriented_box = match rot {
                Rotation::None => input_box,
                Rotation::Cw90 => Rect::new(
                    orig_h - input_box.y1,
                    input_box.x0,
                    orig_h - input_box.y0,
                    input_box.x1,
                ),
                Rotation::Cw180 => Rect::new(
                    orig_w - input_box.x1,
                    orig_h - input_box.y1,
                    orig_w - input_box.x0,
                    orig_h - input_box.y0,
                ),
                Rotation::Cw270 => Rect::new(
                    input_box.y0,
                    orig_w - input_box.x1,
                    input_box.y1,
                    orig_w - input_box.x0,
                ),
            };
            let t = Transform {
                rotation: rot,
                orig_width: orig_w,
                orig_height: orig_h,
                rot_width: rot_w,
                rot_height: rot_h,
                scale: 1,
                skew_degrees: 0.0,
            };
            assert_eq!(t.rect_back(&oriented_box), input_box, "{rot:?}");

            // With scale=2 and skew=4°: transform the box centre forward by
            // skew then check rect_back recovers the centre within 1 pixel.
            let angle = 4.0f32;
            let (sin, cos) = angle.to_radians().sin_cos();
            let (cx, cy) = (rot_w as f32 / 2.0, rot_h as f32 / 2.0);
            let ocx = (oriented_box.x0 + oriented_box.x1) as f32 / 2.0;
            let ocy = (oriented_box.y0 + oriented_box.y1) as f32 / 2.0;
            // Forward rotate (inverse of rotate_point_back):
            let (dx, dy) = (ocx - cx, ocy - cy);
            let rx = (cos * dx + sin * dy + cx) * 2.0;
            let ry = (-sin * dx + cos * dy + cy) * 2.0;
            let small_box = Rect::new(
                (rx - 2.0).round() as u32,
                (ry - 2.0).round() as u32,
                (rx + 2.0).round() as u32,
                (ry + 2.0).round() as u32,
            );
            let t_skew = Transform {
                rotation: rot,
                orig_width: orig_w,
                orig_height: orig_h,
                rot_width: rot_w,
                rot_height: rot_h,
                scale: 2,
                skew_degrees: angle,
            };
            let back = t_skew.rect_back(&small_box);
            let icx = (input_box.x0 + input_box.x1) as f32 / 2.0;
            let icy = (input_box.y0 + input_box.y1) as f32 / 2.0;
            let bcx = (back.x0 + back.x1) as f32 / 2.0;
            let bcy = (back.y0 + back.y1) as f32 / 2.0;
            assert!(
                (bcx - icx).abs() <= 1.5 && (bcy - icy).abs() <= 1.5,
                "{rot:?}: got ({bcx}, {bcy}), expected ({icx}, {icy})"
            );
        }
    }

    #[test]
    fn orientation_selection_abstains_on_zero_and_ties() {
        assert_eq!(
            select_orientation(
                [
                    (Rotation::None, 0.0),
                    (Rotation::Cw90, 0.0),
                    (Rotation::Cw180, 0.0),
                    (Rotation::Cw270, 0.0),
                ],
                0.05
            ),
            Rotation::None
        );
        // Exact tie between two non-zero rotations abstains.
        assert_eq!(
            select_orientation(
                [
                    (Rotation::None, 1.0),
                    (Rotation::Cw90, 10.0),
                    (Rotation::Cw180, 1.0),
                    (Rotation::Cw270, 10.0),
                ],
                0.0
            ),
            Rotation::None
        );
        // Lead within tie_margin abstains.
        assert_eq!(
            select_orientation(
                [
                    (Rotation::None, 9.6),
                    (Rotation::Cw90, 1.0),
                    (Rotation::Cw180, 10.0),
                    (Rotation::Cw270, 1.0),
                ],
                0.05
            ),
            Rotation::None
        );
        // Clear lead picks the winning quarter turn.
        assert_eq!(
            select_orientation(
                [
                    (Rotation::None, 2.0),
                    (Rotation::Cw90, 1.0),
                    (Rotation::Cw180, 10.0),
                    (Rotation::Cw270, 1.5),
                ],
                0.05
            ),
            Rotation::Cw180
        );
    }

    #[test]
    fn paper_level_is_the_light_end() {
        let mut pixels = vec![255u8; 95];
        pixels.extend([0u8; 5]);
        assert_eq!(paper_level(&GrayImage::from_parts(10, 10, pixels)), 255);
    }
}

//! Stream optimization with optional box-filter downsampling and JPEG encoding,
//! plus closed-subset PDF/A-2b preflight, conversion and rasterized archival.
//! Rewriting operations discard incremental history.
mod archive;
mod fonts;
pub use archive::{
    ATTACHMENT_BYTES_MAX, ATTACHMENTS_MAX, AfRelationship, Attachment, PdfAFinding, PdfAProfile,
    PdfAReport, PdfARule, archive_pages, archive_pages_as, convert_pdfa, convert_pdfa_2b,
    pdfa_2b_xmp, pdfa_xmp, preflight_pdfa,
};
pub use fonts::{
    FONT_PROGRAM_BYTES_MAX, FONT_PROGRAMS_MAX, FONT_TOTAL_BYTES_MAX, FontPolicy, FontReport,
};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_jpeg::{OutputFormat, PixelFormat};
use pdfc_ops::{OpsError as Error, OpsResult as Result, doc};
use std::collections::{BTreeMap, BTreeSet};

/// Image policy. Dimensions are pixels, independent of placement on the page.
#[derive(Clone, Copy, Debug, Default)]
pub enum Policy {
    /// Keep image samples intact.
    #[default]
    Lossless,
    /// Re-encode eligible eight-bit grayscale and RGB image streams.
    Jpeg {
        /// Longest edge in pixels, 1 through 16384.
        max_edge: u32,
        /// Encoder quality, 1 through 100.
        quality: u8,
    },
}

/// Image handling for [`compress_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImagePolicy {
    /// Keep image samples intact.
    #[default]
    Lossless,
    /// Re-encode eligible eight-bit grayscale and RGB image streams.
    Jpeg {
        /// Longest edge in pixels, 1 through 16384.
        max_edge: u32,
        /// Encoder quality, 1 through 100.
        quality: u8,
    },
    /// Re-encode images at the largest per-axis resolution needed across all placements.
    Dpi {
        /// Resolution in dots per inch, 1 through 2400.
        dpi: u16,
        /// Encoder quality, 1 through 100.
        quality: u8,
    },
}

/// Options for [`compress_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompressOptions {
    /// Image compression policy.
    pub images: ImagePolicy,
    /// Font deduplication and subsetting policy.
    pub fonts: FontPolicy,
}

/// Output of [`compress_with`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compressed {
    /// Compressed PDF bytes, or the original input if it was smaller.
    pub bytes: Vec<u8>,
    /// Summary of font deduplication and subsetting.
    pub fonts: FontReport,
}

#[derive(Clone, Copy, Debug)]
enum StreamPolicy {
    Lossless,
    JpegMaxEdge {
        max_edge: u32,
        quality: u8,
    },
    JpegSize {
        width: u32,
        height: u32,
        quality: u8,
    },
}

const MAX_STREAM: usize = 64 << 20;
pub(crate) const MAX_PLACEMENT_OPS: u32 = 2_000_000;
const MAX_GRAPH_STEPS: usize = 2_000_000;

/// Rewrites reachable streams, keeping the original file if it is smaller.
/// Unsupported stream encodings are copied verbatim.
///
/// # Errors
/// Rejects malformed supported streams, invalid policies, protected files
/// and inputs that exhaust the aggregate decode budget.
pub fn compress(input: &[u8], policy: Policy) -> Result<Vec<u8>> {
    let images = match policy {
        Policy::Lossless => ImagePolicy::Lossless,
        Policy::Jpeg { max_edge, quality } => ImagePolicy::Jpeg { max_edge, quality },
    };
    let options = CompressOptions {
        images,
        fonts: FontPolicy::default(),
    };
    Ok(optimize(input, &options)?.bytes)
}

/// Re-encodes images at the largest per-axis resolution needed across all page
/// and form placements. Unpainted images, images with unknown uses (such as
/// annotation appearances or patterns), images with degenerate transforms,
/// masks, images with custom `/Decode` arrays, and images already at or below
/// the requested density retain their samples.
///
/// # Errors
/// Rejects unsupported page content, invalid DPI (`1..=2400`) or quality
/// (`1..=100`), protected files and excessive work.
pub fn compress_at_dpi(input: &[u8], dpi: u16, quality: u8) -> Result<Vec<u8>> {
    let options = CompressOptions {
        images: ImagePolicy::Dpi { dpi, quality },
        fonts: FontPolicy::default(),
    };
    Ok(optimize(input, &options)?.bytes)
}

/// Bounds for [`compress_to_size`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetOptions {
    /// Lowest and highest image density tried, `1..=2400` (defaults 72 and 300).
    pub dpi: (u16, u16),
    /// Lowest and highest JPEG quality tried, `1..=100` (defaults 30 and 90).
    pub quality: (u8, u8),
    /// Font handling applied to every attempt (default: dedupe and subset).
    pub fonts: FontPolicy,
    /// Most full rewrites tried, `1..=24` (default 12).
    pub max_attempts: u8,
}

impl Default for TargetOptions {
    fn default() -> Self {
        Self {
            dpi: (72, 300),
            quality: (30, 90),
            fonts: FontPolicy {
                dedupe: true,
                subset: true,
            },
            max_attempts: 12,
        }
    }
}

/// One compression attempt recorded by [`compress_to_size`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt {
    /// Image DPI for this attempt, or `None` for the lossless pass.
    pub dpi: Option<u16>,
    /// JPEG quality for this attempt, or `None` for the lossless pass.
    pub quality: Option<u8>,
    /// Output size in bytes.
    pub bytes: usize,
}

/// Result of [`compress_to_size`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetOutcome {
    /// The chosen output: the best attempt at or under the target, else the smallest attempt.
    pub bytes: Vec<u8>,
    /// Whether `bytes.len() <= target`.
    pub met: bool,
    /// Every attempt in order (at most `max_attempts`).
    pub attempts: Vec<Attempt>,
}

/// Searches image density and JPEG quality for the best output at or under
/// `target` bytes.
///
/// # Errors
/// Invalid bounds (`target == 0`, min > max, values out of range,
/// `max_attempts` outside `1..=24`) and the errors of [`compress_with`].
pub fn compress_to_size(
    input: &[u8],
    target: usize,
    options: &TargetOptions,
) -> Result<TargetOutcome> {
    let (min_dpi, max_dpi) = options.dpi;
    let (min_q, max_q) = options.quality;
    if target == 0
        || min_dpi < 1
        || max_dpi > 2400
        || min_dpi > max_dpi
        || min_q < 1
        || max_q > 100
        || min_q > max_q
        || !(1..=24).contains(&options.max_attempts)
    {
        return Err(Error::Invalid("target compression bounds".into()));
    }

    let max_attempts = usize::from(options.max_attempts);
    let mut attempts = Vec::with_capacity(max_attempts);
    let mut smallest: Option<Vec<u8>> = None;

    let probe = |images: ImagePolicy,
                 dpi: Option<u16>,
                 quality: Option<u8>,
                 attempts: &mut Vec<Attempt>,
                 smallest: &mut Option<Vec<u8>>|
     -> Result<Vec<u8>> {
        let out = compress_with(
            input,
            &CompressOptions {
                images,
                fonts: options.fonts,
            },
        )?;
        attempts.push(Attempt {
            dpi,
            quality,
            bytes: out.bytes.len(),
        });
        if smallest
            .as_ref()
            .is_none_or(|best| out.bytes.len() < best.len())
        {
            *smallest = Some(out.bytes.clone());
        }
        Ok(out.bytes)
    };

    // 1. Lossless pass.
    let lossless = probe(
        ImagePolicy::Lossless,
        None,
        None,
        &mut attempts,
        &mut smallest,
    )?;
    if lossless.len() <= target {
        return Ok(TargetOutcome {
            bytes: lossless,
            met: true,
            attempts,
        });
    }
    if attempts.len() >= max_attempts {
        return Ok(TargetOutcome {
            bytes: smallest.unwrap_or(lossless),
            met: false,
            attempts,
        });
    }

    // 2. Minimum DPI and quality floor.
    let floor = probe(
        ImagePolicy::Dpi {
            dpi: min_dpi,
            quality: min_q,
        },
        Some(min_dpi),
        Some(min_q),
        &mut attempts,
        &mut smallest,
    )?;
    if floor.len() > target {
        return Ok(TargetOutcome {
            bytes: smallest.unwrap_or(floor),
            met: false,
            attempts,
        });
    }
    let mut min_fit = Some(floor);

    // 3. Quality ladder, descending.
    let mut ladder = Vec::with_capacity(5);
    for q in [max_q, 75, 60, 45, min_q] {
        if (min_q..=max_q).contains(&q) && !ladder.contains(&q) {
            ladder.push(q);
        }
    }
    ladder.sort_unstable_by(|a, b| b.cmp(a));

    for q in ladder {
        let mut best_fit = if q == min_q {
            match min_fit.take() {
                Some(bytes) => bytes,
                None => continue,
            }
        } else {
            if attempts.len() >= max_attempts {
                break;
            }
            let bytes = probe(
                ImagePolicy::Dpi {
                    dpi: min_dpi,
                    quality: q,
                },
                Some(min_dpi),
                Some(q),
                &mut attempts,
                &mut smallest,
            )?;
            if bytes.len() > target {
                continue;
            }
            bytes
        };

        // Binary-search largest integer DPI in [min_dpi, max_dpi] that fits at q.
        let mut lo = min_dpi;
        let mut hi = max_dpi;
        while lo < hi && attempts.len() < max_attempts {
            let mid = lo + (hi - lo).div_ceil(2);
            let bytes = probe(
                ImagePolicy::Dpi {
                    dpi: mid,
                    quality: q,
                },
                Some(mid),
                Some(q),
                &mut attempts,
                &mut smallest,
            )?;
            if bytes.len() <= target {
                lo = mid;
                best_fit = bytes;
            } else {
                hi = mid - 1;
            }
        }
        debug_assert!(best_fit.len() <= target);
        return Ok(TargetOutcome {
            bytes: best_fit,
            met: true,
            attempts,
        });
    }

    let bytes = min_fit.unwrap_or_else(|| smallest.unwrap_or_else(|| input.to_vec()));
    let met = bytes.len() <= target;
    Ok(TargetOutcome {
        bytes,
        met,
        attempts,
    })
}

/// Compresses with explicit image and font policies; returns the smaller of the
/// input and the rewrite.
///
/// # Errors
/// As [`compress`] and [`compress_at_dpi`].
pub fn compress_with(input: &[u8], options: &CompressOptions) -> Result<Compressed> {
    optimize(input, options)
}

fn optimize(input: &[u8], options: &CompressOptions) -> Result<Compressed> {
    match options.images {
        ImagePolicy::Lossless => {}
        ImagePolicy::Jpeg { quality, max_edge } => {
            if !(1..=100).contains(&quality) || !(1..=16384).contains(&max_edge) {
                return Err(Error::Invalid("JPEG policy".into()));
            }
        }
        ImagePolicy::Dpi { dpi, quality } => {
            if !(1..=2400).contains(&dpi) {
                return Err(Error::Invalid("image resolution".into()));
            }
            if !(1..=100).contains(&quality) {
                return Err(Error::Invalid("JPEG policy".into()));
            }
        }
    }
    let mut pdf = doc::open_bounded(input)?;
    doc::remove_unused_objects(&mut pdf);
    let mut budget = 192usize << 20;
    let fonts = if options.fonts.dedupe || options.fonts.subset {
        fonts::optimise_fonts(&mut pdf, options.fonts, &mut budget)?
    } else {
        FontReport::default()
    };
    let targets = match options.images {
        ImagePolicy::Dpi { dpi, .. } => Some(placements(&pdf, dpi)?),
        _ => None,
    };
    let mut masks = BTreeSet::new();
    for object in pdf.objects.values() {
        if let Ok(s) = object.as_stream() {
            for key in [b"Mask".as_slice(), b"SMask"] {
                if let Ok(id) = s.dict.get(key).and_then(Object::as_reference) {
                    masks.insert(id);
                }
            }
        }
    }
    for (id, object) in &mut pdf.objects {
        if let Ok(stream) = object.as_stream_mut() {
            let mode = if masks.contains(id) {
                StreamPolicy::Lossless
            } else {
                match (&targets, options.images) {
                    (Some(targets), ImagePolicy::Dpi { quality, .. }) => {
                        targets
                            .get(id)
                            .map_or(StreamPolicy::Lossless, |&(width, height)| {
                                StreamPolicy::JpegSize {
                                    width,
                                    height,
                                    quality,
                                }
                            })
                    }
                    (_, ImagePolicy::Lossless | ImagePolicy::Dpi { .. }) => StreamPolicy::Lossless,
                    (_, ImagePolicy::Jpeg { max_edge, quality }) => {
                        StreamPolicy::JpegMaxEdge { max_edge, quality }
                    }
                }
            };
            rewrite(stream, mode, &mut budget)?;
        }
    }
    doc::rewrite_cost(&pdf)?;
    let output = doc::save(&pdf);
    let bytes = if output.len() < input.len() {
        output
    } else {
        input.to_vec()
    };
    Ok(Compressed { bytes, fonts })
}

fn placements(pdf: &Document<'_>, dpi: u16) -> Result<BTreeMap<ObjectId, (u32, u32)>> {
    use pdfc_content::{Event, Page, WalkBudget, WalkOptions};
    let page_ids = pdf.page_ids();
    let count = page_ids.len();
    if count > 1024 || count.saturating_mul(pdf.objects.len()) > 16_000_000 {
        return Err(Error::Limit("placement page traversal"));
    }
    // The document stays immutable during traversal. Resource aliases resolve
    // to the same stream, even across nested forms and different page names.
    let mut stream_ids = BTreeMap::<*const Stream<'_>, ObjectId>::new();
    let mut form_dict_ids = BTreeMap::<*const Dictionary<'_>, ObjectId>::new();
    let mut image_ids = BTreeSet::<ObjectId>::new();
    for (id, object) in &pdf.objects {
        if let Object::Stream(stream) = object {
            stream_ids.insert(std::ptr::from_ref(stream), *id);
            match stream.dict.get(b"Subtype").and_then(Object::as_name).ok() {
                Some(b"Image") => {
                    image_ids.insert(*id);
                }
                Some(b"Form") => {
                    form_dict_ids.insert(std::ptr::from_ref(&stream.dict), *id);
                }
                _ => {}
            }
        }
    }

    let mut targets = BTreeMap::<ObjectId, (u32, u32)>::new();
    let mut walked_forms = BTreeSet::<ObjectId>::new();
    let mut excluded = BTreeSet::<ObjectId>::new();
    let mut remaining = MAX_PLACEMENT_OPS;
    let walk_budget = WalkBudget::default();

    for index in 0..count {
        let page = Page::new(pdf, (index + 1) as u32)?;
        let user_unit = f64::from(page.user_unit());
        let mut allow = |_: &Object<'_>| Ok(true);
        page.walk_with(
            &walk_budget,
            WalkOptions::default(),
            &mut allow,
            &mut |ctx, event| {
                remaining = remaining
                    .checked_sub(1)
                    .ok_or(pdfc_core::Error::Limit("placement operations"))?;
                match event {
                    Event::Begin(form_dict) => {
                        if let Some(&form_id) = form_dict_ids.get(&std::ptr::from_ref(form_dict)) {
                            walked_forms.insert(form_id);
                        }
                    }
                    Event::Image(stream) => {
                        let Some(&id) = stream_ids.get(&std::ptr::from_ref(stream)) else {
                            return Ok(());
                        };
                        let Some((w, h, _)) = layout(stream) else {
                            return Ok(());
                        };
                        let m = ctx.matrix;
                        let a = f64::from(m.a);
                        let b = f64::from(m.b);
                        let c = f64::from(m.c);
                        let d = f64::from(m.d);
                        let det = a * d - b * c;
                        let len_x = a.hypot(b);
                        let len_y = c.hypot(d);
                        if !det.is_finite()
                            || det.abs() <= 1e-9
                            || !len_x.is_finite()
                            || !len_y.is_finite()
                            || len_x <= 0.0
                            || len_y <= 0.0
                        {
                            excluded.insert(id);
                            return Ok(());
                        }
                        let factor = user_unit * f64::from(dpi) / 72.0;
                        let need_w = (len_x * factor).ceil();
                        let need_h = (len_y * factor).ceil();
                        if !need_w.is_finite() || !need_h.is_finite() {
                            excluded.insert(id);
                            return Ok(());
                        }
                        let tw = need_w.clamp(1.0, w as f64) as u32;
                        let th = need_h.clamp(1.0, h as f64) as u32;
                        let entry = targets.entry(id).or_insert((0, 0));
                        entry.0 = entry.0.max(tw);
                        entry.1 = entry.1.max(th);
                    }
                    _ => {}
                }
                Ok(())
            },
        )?;
    }

    exclude_unknown_uses(
        pdf,
        &page_ids,
        &image_ids,
        b"XObject",
        &walked_forms,
        &mut excluded,
    )?;

    targets.retain(|id, (tw, th)| {
        !excluded.contains(id)
            && pdf.objects[id]
                .as_stream()
                .ok()
                .and_then(layout)
                .is_some_and(|(w, h, _)| {
                    (*tw as usize) <= w
                        && (*th as usize) <= h
                        && ((*tw as usize) < w || (*th as usize) < h)
                        && *tw <= 16384
                        && *th <= 16384
                })
    });
    Ok(targets)
}

pub(crate) fn exclude_unknown_uses(
    pdf: &Document<'_>,
    page_ids: &[ObjectId],
    targets: &BTreeSet<ObjectId>,
    resource_key: &[u8],
    walked_forms: &BTreeSet<ObjectId>,
    excluded: &mut BTreeSet<ObjectId>,
) -> Result<()> {
    let mut known_resource_dicts = BTreeSet::<usize>::new();
    let mut page_tree_ids = BTreeSet::<ObjectId>::new();
    let mut register_resources = |holder: &Dictionary<'_>| {
        if let Ok(res_dict) = holder
            .get_deref(b"Resources", pdf)
            .and_then(Object::as_dict)
            && let Ok(table_dict) = res_dict
                .get_deref(resource_key, pdf)
                .and_then(Object::as_dict)
        {
            known_resource_dicts.insert(std::ptr::from_ref(table_dict) as usize);
        }
    };

    for &page_id in page_ids {
        let mut cursor = page_id;
        let mut found_resources = false;
        for _ in 0..=64 {
            page_tree_ids.insert(cursor);
            let Ok(dict) = pdf.get_dictionary(cursor) else {
                break;
            };
            if !found_resources && dict.has(b"Resources") {
                register_resources(dict);
                found_resources = true;
            }
            let Ok(parent) = dict.get(b"Parent").and_then(Object::as_reference) else {
                break;
            };
            cursor = parent;
        }
    }
    for &form_id in walked_forms {
        if let Ok(stream) = pdf.get_object(form_id).and_then(Object::as_stream) {
            register_resources(&stream.dict);
        }
    }

    // Collect roots representing unwalked painting contexts (annotations,
    // patterns, unwalked forms, soft masks) and any reference to an image or
    // walked form occurring outside a walked page/form /XObject table.
    let mut unknown_roots = Vec::<ObjectId>::new();
    let mut steps = 0usize;

    for (&id, object) in &pdf.objects {
        let unwalked_form = object.as_stream().is_ok_and(|s| {
            s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Form")
                && !walked_forms.contains(&id)
        });
        let unwalked_context = unwalked_form
            || object
                .as_dict()
                .is_ok_and(|d| d.has_type(b"Annot") || d.has(b"AP") || d.has_type(b"Pattern"))
            || object
                .as_stream()
                .is_ok_and(|s| s.dict.has_type(b"Pattern"));
        if unwalked_context {
            unknown_roots.push(id);
        }
        let mut stack = vec![(object, unwalked_context)];
        while let Some((node, in_unknown)) = stack.pop() {
            steps += 1;
            if steps > MAX_GRAPH_STEPS {
                return Err(Error::Limit("placement reference audit"));
            }
            match node {
                Object::Reference(target) => {
                    if in_unknown && !page_tree_ids.contains(target) {
                        if targets.contains(target) {
                            excluded.insert(*target);
                        } else {
                            unknown_roots.push(*target);
                        }
                    }
                }
                Object::Array(items) => {
                    for item in items {
                        stack.push((item, in_unknown));
                    }
                }
                Object::Dictionary(dict) => {
                    let known_here = !in_unknown
                        && known_resource_dicts.contains(&(std::ptr::from_ref(dict) as usize));
                    let force_unknown = in_unknown
                        || dict.has_type(b"Annot")
                        || dict.has_type(b"Pattern")
                        || dict.has(b"AP");
                    for (key, value) in dict.iter() {
                        if matches!(key, b"P" | b"Parent") {
                            continue;
                        }
                        let child_unknown = if known_here {
                            false
                        } else {
                            force_unknown
                                || !(key == b"Resources"
                                    || key == resource_key
                                    || matches!(key, b"Pages" | b"Kids"))
                        };
                        if !known_here
                            && let Object::Reference(target) = value
                            && !page_tree_ids.contains(target)
                        {
                            if targets.contains(target) {
                                excluded.insert(*target);
                            } else if walked_forms.contains(target) || child_unknown {
                                unknown_roots.push(*target);
                            }
                        }
                        stack.push((value, child_unknown));
                    }
                }
                Object::Stream(stream) => {
                    for (key, value) in stream.dict.iter() {
                        if matches!(key, b"P" | b"Parent") {
                            continue;
                        }
                        let child_unknown = in_unknown || key != b"Resources";
                        if let Object::Reference(target) = value
                            && !page_tree_ids.contains(target)
                        {
                            if targets.contains(target) {
                                excluded.insert(*target);
                            } else if walked_forms.contains(target) || child_unknown {
                                unknown_roots.push(*target);
                            }
                        }
                        stack.push((value, child_unknown));
                    }
                }
                _ => {}
            }
        }
    }

    // BFS from every unknown root (annotation appearances, patterns, unwalked
    // forms, or walked forms referenced outside known /XObject dicts) to
    // exclude every image reachable from them, without traversing back into
    // page-tree nodes.
    let mut visited = BTreeSet::<ObjectId>::new();
    let mut bfs_stack = Vec::<&Object<'_>>::new();
    for root_id in unknown_roots {
        if !page_tree_ids.contains(&root_id)
            && visited.insert(root_id)
            && let Ok(obj) = pdf.get_object(root_id)
        {
            bfs_stack.push(obj);
        }
    }
    while let Some(node) = bfs_stack.pop() {
        steps += 1;
        if steps > MAX_GRAPH_STEPS {
            return Err(Error::Limit("placement unknown-use walk"));
        }
        match node {
            Object::Reference(target) => {
                if page_tree_ids.contains(target) {
                    continue;
                }
                if targets.contains(target) {
                    excluded.insert(*target);
                }
                if visited.insert(*target)
                    && let Ok(obj) = pdf.get_object(*target)
                {
                    bfs_stack.push(obj);
                }
            }
            Object::Array(items) => bfs_stack.extend(items.iter()),
            Object::Dictionary(dict) => {
                for (k, v) in dict.iter() {
                    if !matches!(k, b"P" | b"Parent") {
                        bfs_stack.push(v);
                    }
                }
            }
            Object::Stream(stream) => {
                for (k, v) in stream.dict.iter() {
                    if !matches!(k, b"P" | b"Parent") {
                        bfs_stack.push(v);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn rewrite(s: &mut Stream<'_>, policy: StreamPolicy, budget: &mut usize) -> Result<()> {
    if s.dict.has(b"F") || s.dict.has(b"DecodeParms") || s.dict.has_type(b"Metadata") {
        return Ok(());
    }
    let jpeg = match s.dict.get(b"Filter") {
        Err(_) => false,
        Ok(Object::Name(name)) if name == b"FlateDecode" => false,
        Ok(Object::Name(name)) if name == b"DCTDecode" => true,
        _ => return Ok(()),
    };
    let layout = if matches!(
        policy,
        StreamPolicy::JpegMaxEdge { .. } | StreamPolicy::JpegSize { .. }
    ) {
        layout(s)
    } else {
        None
    };
    if jpeg && layout.is_none() {
        return Ok(());
    }
    let limit = MAX_STREAM.min(*budget);
    let raw = if jpeg {
        let Some((w, h, c)) = layout else {
            return Ok(());
        };
        decode_jpeg(s, w, h, c, limit)?
    } else {
        doc::decode_strict(s, limit)?
    };
    *budget = budget
        .checked_sub(raw.len())
        .ok_or(Error::Limit("decoded bytes"))?;
    let target_size = match (layout, policy) {
        (Some((w, h, c)), StreamPolicy::JpegMaxEdge { max_edge, quality }) => {
            let edge = w.max(h);
            let target = edge.min(max_edge as usize);
            Some((
                w,
                h,
                c,
                (w * target / edge).max(1),
                (h * target / edge).max(1),
                quality,
            ))
        }
        (
            Some((w, h, c)),
            StreamPolicy::JpegSize {
                width,
                height,
                quality,
            },
        ) => Some((
            w,
            h,
            c,
            (width as usize).clamp(1, w),
            (height as usize).clamp(1, h),
            quality,
        )),
        _ => None,
    };
    if let Some((w, h, c, tw, th, quality)) = target_size {
        if raw.len() != w * h * c {
            return Err(Error::Invalid("image sample count".into()));
        }
        let samples = if tw == w && th == h {
            raw
        } else {
            shrink(&raw, [w, h], [tw, th], c)
        };
        let format = if c == 1 {
            PixelFormat::Gray8
        } else {
            PixelFormat::Rgb8
        };
        let data = pdfc_jpeg::encode(
            &samples,
            tw as u32,
            th as u32,
            format,
            &pdfc_jpeg::EncodeOptions {
                quality,
                ..Default::default()
            },
        )
        .map_err(|_| Error::Unsupported("JPEG encoding"))?;
        if data.len() < s.content.len() {
            s.dict.set("Width", tw);
            s.dict.set("Height", th);
            replace(s, "DCTDecode", data);
        }
    } else {
        let packed = pdfc_flate::zlib_compress(&raw, 9);
        if packed.len() + 20 < s.content.len() {
            replace(s, "FlateDecode", packed);
        }
    }
    Ok(())
}

fn replace(s: &mut Stream<'_>, filter: &str, data: Vec<u8>) {
    s.dict.set("Filter", Object::name(filter));
    s.dict.remove(b"DL");
    s.set_content(data);
}

fn layout(s: &Stream<'_>) -> Option<(usize, usize, usize)> {
    let d = &s.dict;
    if d.get(b"Subtype").ok()?.as_name().ok()? != b"Image"
        || d.get(b"BitsPerComponent").ok()?.as_i64().ok()? != 8
    {
        return None;
    }
    for key in [
        "Mask",
        "SMask",
        "ImageMask",
        "Decode",
        "SMaskInData",
        "Alternates",
        "OPI",
    ] {
        if d.has(key.as_bytes()) {
            return None;
        }
    }
    let c = match d.get(b"ColorSpace").ok()?.as_name().ok()? {
        b"DeviceGray" => 1,
        b"DeviceRGB" => 3,
        _ => return None,
    };
    let dimension = |key: &[u8]| {
        let n = d.get(key).ok()?.as_i64().ok()?;
        (1..=32768).contains(&n).then_some(n as usize)
    };
    let (w, h) = (dimension(b"Width")?, dimension(b"Height")?);
    (w * h <= 16_000_000).then_some((w, h, c))
}

fn decode_jpeg(s: &Stream<'_>, w: usize, h: usize, c: usize, limit: usize) -> Result<Vec<u8>> {
    if w * h * c > limit {
        return Err(Error::Limit("JPEG pixels"));
    }
    let info = pdfc_jpeg::read_info(&s.content).map_err(|_| Error::Unsupported("JPEG header"))?;
    if (
        usize::from(info.width),
        usize::from(info.height),
        usize::from(info.components),
    ) != (w, h, c)
        || info.bits_per_component != 8
    {
        return Err(Error::Invalid("JPEG layout".into()));
    }
    let mut opts = pdfc_jpeg::DecodeOptions {
        strict: true,
        format: if c == 1 {
            OutputFormat::Gray8
        } else {
            OutputFormat::Rgb8
        },
        ..Default::default()
    };
    opts.limits.max_pixels = (w * h) as u64;
    opts.limits.max_memory_bytes = 192 << 20;
    opts.limits.max_scans = 64;
    Ok(pdfc_jpeg::decode(&s.content, &opts)
        .map_err(|_| Error::Unsupported("JPEG data"))?
        .pixels)
}

fn shrink(src: &[u8], [w, h]: [usize; 2], [tw, th]: [usize; 2], channels: usize) -> Vec<u8> {
    debug_assert!(tw <= w && th <= h && tw > 0 && th > 0);
    debug_assert_eq!(src.len(), w * h * channels);
    let mut out = Vec::with_capacity(tw * th * channels);
    for y in 0..th {
        let (top, bottom) = (y * h / th, (y + 1) * h / th);
        for x in 0..tw {
            let (left, right) = (x * w / tw, (x + 1) * w / tw);
            let count = ((bottom - top) * (right - left)) as u64;
            for c in 0..channels {
                let mut sum = 0u64;
                for row in top..bottom {
                    for col in left..right {
                        sum += u64::from(src[(row * w + col) * channels + c]);
                    }
                }
                out.push(((sum + count / 2) / count) as u8);
            }
        }
    }
    debug_assert_eq!(out.len(), tw * th * channels);
    out
}

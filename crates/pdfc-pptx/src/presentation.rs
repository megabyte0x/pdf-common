//! The presentation: slide size, metadata, masters, slides and sections.

use std::sync::Arc;

use crate::PptxError;
use crate::master::SlideMaster;
use crate::slide::{Background, LayoutId, Object, Slide, TableObject};
use crate::table::{paginate, place, row_heights};
use crate::theme::Theme;
use crate::units::{EMU_PER_INCH, Length};

/// Smallest slide side `PresentationML` allows: 1 inch.
const SLIDE_SIDE_MIN: i64 = 914_400;
/// Largest slide side `PresentationML` allows: 56 inches.
const SLIDE_SIDE_MAX: i64 = 51_206_400;
const _: () = assert!(SLIDE_SIDE_MAX == 56 * EMU_PER_INCH);

/// The size of every slide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlideSize {
    width_emu: i64,
    height_emu: i64,
}

impl SlideSize {
    /// 10 × 5.625 inches (16:9).
    pub const WIDE_16X9: Self = Self::new_unchecked(9_144_000, 5_143_500);
    /// 13.333 × 7.5 inches (16:9 widescreen).
    pub const WIDESCREEN: Self = Self::new_unchecked(12_192_000, 6_858_000);
    /// 10 × 6.25 inches (16:10).
    pub const WIDE_16X10: Self = Self::new_unchecked(9_144_000, 5_715_000);
    /// 10 × 7.5 inches (4:3).
    pub const STANDARD_4X3: Self = Self::new_unchecked(9_144_000, 6_858_000);

    const fn new_unchecked(width_emu: i64, height_emu: i64) -> Self {
        Self {
            width_emu,
            height_emu,
        }
    }

    /// A custom size; each side must be 1 to 56 inches.
    ///
    /// # Errors
    ///
    /// [`PptxError::InvalidSlideSize`] outside that range.
    pub fn custom(width: Length, height: Length) -> Result<Self, PptxError> {
        let (w, h) = (width.to_emu(0), height.to_emu(0));
        let ok = |v: i64| (SLIDE_SIDE_MIN..=SLIDE_SIDE_MAX).contains(&v);
        if !ok(w) || !ok(h) {
            return Err(PptxError::InvalidSlideSize {
                width_emu: w,
                height_emu: h,
            });
        }
        Ok(Self::new_unchecked(w, h))
    }

    /// Width in EMU.
    #[must_use]
    pub fn width_emu(self) -> i64 {
        self.width_emu
    }

    /// Height in EMU.
    #[must_use]
    pub fn height_emu(self) -> i64 {
        self.height_emu
    }

    /// The `type` attribute of `<p:sldSz>`, for the standard sizes.
    pub(crate) fn type_name(self) -> Option<&'static str> {
        match self {
            s if s == Self::WIDE_16X9 => Some("screen16x9"),
            s if s == Self::WIDE_16X10 => Some("screen16x10"),
            s if s == Self::STANDARD_4X3 => Some("screen4x3"),
            _ => None,
        }
    }
}

impl Default for SlideSize {
    fn default() -> Self {
        Self::WIDE_16X9
    }
}

/// A UTC time for the document properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Timestamp {
    /// Year, 1 to 9999.
    pub year: u16,
    /// Month, 1 to 12.
    pub month: u8,
    /// Day, 1 to 31.
    pub day: u8,
    /// Hour, 0 to 23.
    pub hour: u8,
    /// Minute, 0 to 59.
    pub minute: u8,
    /// Second, 0 to 59.
    pub second: u8,
}

impl Timestamp {
    /// W3CDTF form, `YYYY-MM-DDThh:mm:ssZ`, with fields clamped to range.
    pub(crate) fn w3cdtf(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            self.year.clamp(1, 9999),
            self.month.clamp(1, 12),
            self.day.clamp(1, 31),
            self.hour.min(23),
            self.minute.min(59),
            self.second.min(59)
        )
    }
}

/// Document properties.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    /// Title.
    pub title: Option<String>,
    /// Author (creator).
    pub author: Option<String>,
    /// Subject.
    pub subject: Option<String>,
    /// Company.
    pub company: Option<String>,
    /// Keywords.
    pub keywords: Option<String>,
    /// Revision number (1 when unset).
    pub revision: Option<u32>,
    /// Creation and modification time; omitted when unset.
    pub created: Option<Timestamp>,
}

/// Bounds on what a presentation may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Most slides, continuation slides of paged tables included.
    pub max_slides: usize,
    /// Largest single image, in bytes.
    pub max_image_bytes: usize,
    /// Total bytes of images added (before deduplication).
    pub max_media_bytes: usize,
    /// Most cells in one table (rows × grid columns).
    pub max_table_cells: usize,
    /// Most data points in one chart (categories × (series + 1)).
    pub max_chart_points: usize,
    /// Most objects on one slide or master.
    pub max_objects_per_slide: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_slides: 10_000,
            max_image_bytes: 256 << 20,
            max_media_bytes: 1 << 30,
            max_table_cells: 1_000_000,
            max_chart_points: 1_000_000,
            max_objects_per_slide: 100_000,
        }
    }
}

/// A named group of consecutive slides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Section {
    pub(crate) name: String,
    /// Index of its first slide.
    pub(crate) first_slide: usize,
}

/// A presentation under construction.
///
/// # Examples
///
/// ```
/// use pdfc_pptx::{Presentation, Rect, Slide, Styled, TextBody};
///
/// let mut pres = Presentation::new();
/// pres.metadata.title = Some("Quarterly review".into());
/// let mut slide = Slide::new();
/// slide.add_text(Rect::inches(1.0, 1.0, 8.0, 1.0), TextBody::plain("Hello").font_size(32.0).bold());
/// pres.add_slide(slide)?;
/// let bytes = pres.write()?;
/// assert_eq!(&bytes[..2], b"PK");
/// # Ok::<(), pdfc_pptx::PptxError>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct Presentation {
    /// Slide size; set it before adding slides with auto-paged tables.
    pub size: SlideSize,
    /// Document properties.
    pub metadata: Metadata,
    /// Theme fonts and colours.
    pub theme: Theme,
    /// Bounds checked while slides are added and written.
    pub limits: Limits,
    pub(crate) masters: Vec<SlideMaster>,
    pub(crate) slides: Vec<Slide>,
    pub(crate) sections: Vec<Section>,
    media_bytes: usize,
}

impl Presentation {
    /// An empty 16:9 presentation.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty presentation of the given size.
    #[must_use]
    pub fn with_size(size: SlideSize) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }

    /// The slides added so far.
    #[must_use]
    pub fn slides(&self) -> &[Slide] {
        &self.slides
    }

    /// Defines a custom master and returns the layout id that slides use
    /// to be based on it.
    ///
    /// # Errors
    ///
    /// [`PptxError::LimitExceeded`] when its images or objects exceed the
    /// limits, or [`PptxError::InvalidTable`] for a bad table on it.
    pub fn define_master(&mut self, master: SlideMaster) -> Result<LayoutId, PptxError> {
        self.media_bytes =
            self.checked_media_bytes(master.objects(), master.background.as_ref())?;
        self.masters.push(master);
        Ok(LayoutId(self.masters.len()))
    }

    /// Starts a new section; slides added from now on belong to it.
    pub fn add_section(&mut self, name: impl Into<String>) {
        self.sections.push(Section {
            name: name.into(),
            first_slide: self.slides.len(),
        });
    }

    /// Adds a slide and returns its index (0-based). Tables with
    /// [`AutoPage`](crate::AutoPage) that run off the slide continue on new
    /// slides inserted right after it.
    ///
    /// # Errors
    ///
    /// [`PptxError::UnknownLayout`], [`PptxError::LimitExceeded`], and
    /// table or chart validation errors.
    pub fn add_slide(&mut self, mut slide: Slide) -> Result<usize, PptxError> {
        if slide.layout.0 > self.masters.len() {
            return Err(PptxError::UnknownLayout(slide.layout.0));
        }
        let remaining = self.limits.max_slides.saturating_sub(self.slides.len());
        if remaining == 0 {
            return Err(PptxError::LimitExceeded {
                what: "slides",
                limit: self.limits.max_slides as u64,
            });
        }
        let media_bytes = self.checked_media_bytes(&slide.objects, slide.background.as_ref())?;
        let continuations = self.page_tables(&mut slide, remaining)?;
        self.media_bytes = media_bytes;
        let index = self.slides.len();
        self.slides.push(slide);
        self.slides.extend(continuations);
        Ok(index)
    }

    /// Checks images, tables and charts of a slide or master against the limits.
    fn checked_media_bytes(
        &self,
        objects: &[Object],
        bg: Option<&Background>,
    ) -> Result<usize, PptxError> {
        let limits = self.limits;
        let mut media_bytes = self.media_bytes;
        if objects.len() > limits.max_objects_per_slide {
            return Err(PptxError::LimitExceeded {
                what: "objects per slide",
                limit: limits.max_objects_per_slide as u64,
            });
        }
        let mut images = Vec::new();
        if let Some(Background::Image(data)) = bg {
            images.push(data);
        }
        for object in objects {
            match object {
                Object::Image(i) => images.push(&i.data),
                Object::Table(t) => {
                    place(&t.table, limits.max_table_cells)?;
                }
                Object::Chart(c) => c.validate(limits.max_chart_points)?,
                Object::Shape(_) | Object::Placeholder { .. } => {}
            }
        }
        for data in images {
            let size = data.stored_bytes();
            if size > limits.max_image_bytes {
                return Err(PptxError::LimitExceeded {
                    what: "bytes per image",
                    limit: limits.max_image_bytes as u64,
                });
            }
            if size > limits.max_media_bytes.saturating_sub(media_bytes) {
                return Err(PptxError::LimitExceeded {
                    what: "bytes of images",
                    limit: limits.max_media_bytes as u64,
                });
            }
            media_bytes += size;
        }
        Ok(media_bytes)
    }

    /// Splits auto-paged tables; returns the continuation slides.
    fn page_tables(&self, slide: &mut Slide, remaining: usize) -> Result<Vec<Slide>, PptxError> {
        let (sw, sh) = (self.size.width_emu, self.size.height_emu);
        let mut extra: Vec<Slide> = Vec::new();
        for object in &mut slide.objects {
            let Object::Table(t) = object else { continue };
            let Some(auto) = t.table.auto_page else {
                continue;
            };
            let table = Arc::clone(&t.table);
            let grid = place(&table, self.limits.max_table_cells)?;
            let frame = table.rect.resolve(sw, sh);
            let widths = crate::table::column_widths(&table, grid.cols(), frame, sw);
            let heights = row_heights(&table, &grid, &widths, sh);
            let bottom = sh - auto.bottom_margin.to_emu(sh);
            let top_next = auto.continuation_y.map_or(frame.y, |y| y.to_emu(sh));
            let header = (auto.repeat_header_rows as usize).min(heights.len());
            let pages = paginate(&grid, &heights, bottom - frame.y, bottom - top_next, header);
            if pages.len() <= 1 {
                continue;
            }
            if pages.len() > remaining - extra.len() {
                return Err(PptxError::LimitExceeded {
                    what: "slides",
                    limit: self.limits.max_slides as u64,
                });
            }
            t.rows = Some((pages[0].0..pages[0].1).collect());
            for (start, end) in pages.into_iter().skip(1) {
                let rows: Vec<usize> = (0..header).chain(start.max(header)..end).collect();
                let mut next = Slide::with_layout(slide.layout);
                next.background.clone_from(&slide.background);
                next.slide_number.clone_from(&slide.slide_number);
                next.push_object(Object::Table(TableObject {
                    table: Arc::clone(&table),
                    rows: Some(rows),
                    top_emu: Some(top_next),
                }));
                extra.push(next);
            }
        }
        Ok(extra)
    }

    /// Writes the `.pptx` file with default options.
    ///
    /// # Errors
    ///
    /// Errors from validation (unknown placeholders, bad hyperlink targets)
    /// or from the ZIP writer.
    pub fn write(&self) -> Result<Vec<u8>, PptxError> {
        self.write_with(&WriteOptions::default())
    }

    /// Writes the `.pptx` file.
    ///
    /// # Errors
    ///
    /// As [`Presentation::write`].
    pub fn write_with(&self, options: &WriteOptions) -> Result<Vec<u8>, PptxError> {
        crate::package::write_package(self, *options)
    }
}

/// Options for [`Presentation::write_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteOptions {
    /// Compression of the XML parts. Media is always stored as it is
    /// (images are compressed already).
    pub compression: pdfc_zip::Compression,
}

impl Default for WriteOptions {
    /// DEFLATE level 6.
    fn default() -> Self {
        Self {
            compression: pdfc_zip::Compression::Deflate { level: 6 },
        }
    }
}

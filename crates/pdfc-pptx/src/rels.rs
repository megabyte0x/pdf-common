//! Package relationships (ECMA-376 Part 2, 9.3) and the context shared by
//! the writers of one slide, layout or master part.

use crate::PptxError;
use crate::image::{ImageData, MediaTable};
use crate::text::{Hyperlink, HyperlinkTarget};
use crate::xml::Xml;

/// Relationship type URIs.
pub(crate) mod kind {
    macro_rules! rel {
        ($name:ident, $suffix:literal) => {
            pub(crate) const $name: &str = concat!(
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/",
                $suffix
            );
        };
    }
    rel!(OFFICE_DOCUMENT, "officeDocument");
    rel!(EXTENDED_PROPERTIES, "extended-properties");
    rel!(SLIDE, "slide");
    rel!(SLIDE_LAYOUT, "slideLayout");
    rel!(SLIDE_MASTER, "slideMaster");
    rel!(NOTES_SLIDE, "notesSlide");
    rel!(NOTES_MASTER, "notesMaster");
    rel!(THEME, "theme");
    rel!(IMAGE, "image");
    rel!(HYPERLINK, "hyperlink");
    rel!(CHART, "chart");
    rel!(PACKAGE, "package");
    rel!(PRES_PROPS, "presProps");
    rel!(VIEW_PROPS, "viewProps");
    rel!(TABLE_STYLES, "tableStyles");
    /// Core properties live in the package namespace, not the office one.
    pub(crate) const CORE_PROPERTIES: &str =
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
}

/// One relationship of a part.
#[derive(Debug)]
struct Rel {
    kind: &'static str,
    target: String,
    external: bool,
}

/// The relationships of one part; ids are `rId1`, `rId2`, ... in order.
#[derive(Debug, Default)]
pub(crate) struct Rels {
    items: Vec<Rel>,
}

impl Rels {
    /// Adds an internal relationship and returns its number.
    pub(crate) fn add(&mut self, kind: &'static str, target: impl Into<String>) -> u32 {
        self.push(kind, target.into(), false)
    }

    /// Adds an external relationship (`TargetMode="External"`).
    pub(crate) fn add_external(&mut self, kind: &'static str, target: impl Into<String>) -> u32 {
        self.push(kind, target.into(), true)
    }

    fn push(&mut self, kind: &'static str, target: String, external: bool) -> u32 {
        self.items.push(Rel {
            kind,
            target,
            external,
        });
        let id = self.items.len() as u32;
        debug_assert!(id >= 1);
        id
    }

    /// The finished `.rels` part.
    pub(crate) fn to_xml(&self) -> String {
        let mut x = Xml::document(200 + self.items.len() * 160);
        x.raw("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
        for (i, rel) in self.items.iter().enumerate() {
            x.raw("<Relationship Id=\"rId");
            x.int(i as i64 + 1);
            x.raw("\"");
            x.attr("Type", rel.kind);
            x.attr("Target", &rel.target);
            if rel.external {
                x.raw(" TargetMode=\"External\"");
            }
            x.raw("/>");
        }
        x.raw("</Relationships>");
        x.finish()
    }
}

/// Writes ` name="rIdN"`.
pub(crate) fn write_rid(x: &mut Xml, name: &str, id: u32) {
    x.raw(" ");
    x.raw(name);
    x.raw("=\"rId");
    x.int(i64::from(id));
    x.raw("\"");
}

/// A chart found while writing a slide, to be written as its own part.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingChart<'p> {
    /// 1-based number of the chart part.
    pub(crate) number: u32,
    pub(crate) chart: &'p crate::chart::Chart,
}

/// State shared by the writers of one slide, layout or master.
#[derive(Debug)]
pub(crate) struct DrawCtx<'p> {
    pub(crate) rels: Rels,
    pub(crate) slide_width_emu: i64,
    pub(crate) slide_height_emu: i64,
    /// Next free shape id; 1 belongs to the shape tree itself.
    pub(crate) next_shape_id: u32,
    /// Number of slides in the presentation, for checking slide links.
    pub(crate) slide_count: u32,
    /// Path from this part's folder to the slides folder.
    pub(crate) slides_prefix: &'static str,
    pub(crate) media: &'p MediaTable,
    /// Charts met on this part, with their part numbers.
    pub(crate) charts: Vec<PendingChart<'p>>,
    /// Number of the next chart part in the presentation.
    pub(crate) next_chart: u32,
    /// Whether charts may appear on this part.
    pub(crate) charts_allowed: bool,
    /// Number of the slide being written (shown by slide-number fields),
    /// or `None` on layouts and masters.
    pub(crate) current_slide: Option<u32>,
}

impl<'p> DrawCtx<'p> {
    pub(crate) fn new(media: &'p MediaTable, size: (i64, i64), slide_count: u32) -> Self {
        Self {
            rels: Rels::default(),
            slide_width_emu: size.0,
            slide_height_emu: size.1,
            next_shape_id: 2,
            slide_count,
            slides_prefix: "",
            media,
            charts: Vec::new(),
            next_chart: 1,
            charts_allowed: true,
            current_slide: None,
        }
    }

    /// A fresh shape id, unique in this part.
    pub(crate) fn shape_id(&mut self) -> u32 {
        let id = self.next_shape_id;
        self.next_shape_id = id.saturating_add(1);
        id
    }

    /// Adds the relationship for a hyperlink and writes the
    /// `<a:hlinkClick>` element.
    pub(crate) fn write_hlink(&mut self, x: &mut Xml, link: &Hyperlink) -> Result<(), PptxError> {
        let (id, jump) = match &link.target {
            HyperlinkTarget::Url(url) => {
                (self.rels.add_external(kind::HYPERLINK, url.clone()), false)
            }
            HyperlinkTarget::Slide(n) => {
                if *n == 0 || *n > self.slide_count {
                    return Err(PptxError::UnknownSlide(*n));
                }
                let target = format!("{}slide{n}.xml", self.slides_prefix);
                (self.rels.add(kind::SLIDE, target), true)
            }
        };
        x.raw("<a:hlinkClick");
        write_rid(x, "r:id", id);
        if jump {
            x.raw(" action=\"ppaction://hlinksldjump\"");
        }
        if let Some(tip) = &link.tooltip {
            x.attr("tooltip", tip);
        }
        x.raw("/>");
        Ok(())
    }

    /// Adds the image relationship(s) for `data`; returns the ids of the
    /// raster part and, for SVG, of the SVG part.
    pub(crate) fn image_rids(&mut self, data: &ImageData) -> Result<(u32, Option<u32>), PptxError> {
        let entry = self.media.lookup(data).ok_or(PptxError::InvalidImage(
            "image was not registered before writing",
        ))?;
        let raster = self
            .rels
            .add(kind::IMAGE, format!("../media/{}", entry.raster_name));
        let svg = entry
            .svg_name
            .as_ref()
            .map(|name| self.rels.add(kind::IMAGE, format!("../media/{name}")));
        Ok((raster, svg))
    }
}

/// `.rels` part for a package-level list given as (type, target) pairs.
pub(crate) fn simple_rels(items: &[(&'static str, &str)]) -> String {
    let mut rels = Rels::default();
    for (kind, target) in items {
        rels.add(kind, *target);
    }
    rels.to_xml()
}

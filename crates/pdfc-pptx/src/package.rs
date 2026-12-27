//! Assembles the OPC package (ECMA-376 Part 2): content types, package
//! relationships, document properties and every `PresentationML` part.

use pdfc_zip::{Compression, FileOptions, ZipWriter};

use crate::PptxError;
use crate::image::MediaTable;
use crate::master::{CLR_MAP, MASTER_ID, layout_xml, master_xml, write_namespaces};
use crate::presentation::{Presentation, WriteOptions};
use crate::rels::{DrawCtx, PendingChart, Rels, kind, simple_rels};
use crate::slide::{
    Background, Object, SP_TREE_START, Slide, write_background, write_objects,
    write_slide_number_box,
};
use crate::xml::Xml;

/// What the package will contain, worked out before writing.
struct Plan {
    media: MediaTable,
    layouts: usize,
    slides: usize,
    notes: Vec<bool>,
    charts: usize,
}

impl Plan {
    fn new(pres: &Presentation) -> Self {
        let mut media = MediaTable::default();
        let mut charts = 0usize;
        let mut add_objects =
            |media: &mut MediaTable, objects: &[Object], bg: Option<&Background>| {
                if let Some(Background::Image(data)) = bg {
                    media.register(data);
                }
                for o in objects {
                    match o {
                        Object::Image(i) => media.register(&i.data),
                        Object::Chart(_) => charts += 1,
                        _ => {}
                    }
                }
            };
        for m in &pres.masters {
            add_objects(&mut media, m.objects(), m.background.as_ref());
        }
        for s in &pres.slides {
            add_objects(&mut media, s.objects(), s.background.as_ref());
        }
        Self {
            media,
            layouts: pres.masters.len() + 1,
            slides: pres.slides.len(),
            notes: pres.slides.iter().map(|s| s.notes.is_some()).collect(),
            charts,
        }
    }

    fn has_notes(&self) -> bool {
        self.notes.iter().any(|&n| n)
    }
}

/// Content-type prefix of `PresentationML` parts.
const CT_PML: &str = "application/vnd.openxmlformats-officedocument.presentationml.";

fn content_types(plan: &Plan) -> String {
    let mut x = Xml::document(2048 + plan.slides * 260);
    x.raw("<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">");
    x.raw("<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>");
    x.raw("<Default Extension=\"xml\" ContentType=\"application/xml\"/>");
    for f in &plan.media.formats {
        x.raw("<Default");
        x.attr("Extension", f.extension());
        x.attr("ContentType", f.content_type());
        x.raw("/>");
    }
    if plan.charts > 0 {
        x.raw("<Default Extension=\"xlsx\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\"/>");
    }
    let mut over = |part: &str, n: Option<usize>, ct: &str, pml: bool| {
        x.raw("<Override PartName=\"/");
        x.raw(part);
        if let Some(n) = n {
            x.int(n as i64);
        }
        x.raw(".xml\" ContentType=\"");
        if pml {
            x.raw(CT_PML);
        }
        x.raw(ct);
        x.raw("\"/>");
    };
    over("ppt/presentation", None, "presentation.main+xml", true);
    over("ppt/presProps", None, "presProps+xml", true);
    over("ppt/viewProps", None, "viewProps+xml", true);
    over("ppt/tableStyles", None, "tableStyles+xml", true);
    over(
        "ppt/slideMasters/slideMaster",
        Some(1),
        "slideMaster+xml",
        true,
    );
    let theme = "application/vnd.openxmlformats-officedocument.theme+xml";
    over("ppt/theme/theme", Some(1), theme, false);
    for i in 1..=plan.layouts {
        over(
            "ppt/slideLayouts/slideLayout",
            Some(i),
            "slideLayout+xml",
            true,
        );
    }
    for i in 1..=plan.slides {
        over("ppt/slides/slide", Some(i), "slide+xml", true);
    }
    if plan.has_notes() {
        over(
            "ppt/notesMasters/notesMaster",
            Some(1),
            "notesMaster+xml",
            true,
        );
        over("ppt/theme/theme", Some(2), theme, false);
        for (i, _) in plan.notes.iter().enumerate().filter(|(_, n)| **n) {
            over(
                "ppt/notesSlides/notesSlide",
                Some(i + 1),
                "notesSlide+xml",
                true,
            );
        }
    }
    let chart = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
    for i in 1..=plan.charts {
        over("ppt/charts/chart", Some(i), chart, false);
    }
    over(
        "docProps/core",
        None,
        "application/vnd.openxmlformats-package.core-properties+xml",
        false,
    );
    over(
        "docProps/app",
        None,
        "application/vnd.openxmlformats-officedocument.extended-properties+xml",
        false,
    );
    x.raw("</Types>");
    x.finish()
}

fn core_xml(pres: &Presentation) -> String {
    let m = &pres.metadata;
    let mut x = Xml::document(1024);
    x.raw("<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" xmlns:dcmitype=\"http://purl.org/dc/dcmitype/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">");
    let mut element = |tag: &str, value: Option<&str>| {
        if let Some(v) = value {
            x.raw("<");
            x.raw(tag);
            x.raw(">");
            x.text(v);
            x.raw("</");
            x.raw(tag);
            x.raw(">");
        }
    };
    element("dc:title", m.title.as_deref());
    element("dc:subject", m.subject.as_deref());
    element("dc:creator", m.author.as_deref());
    element("cp:keywords", m.keywords.as_deref());
    element("cp:lastModifiedBy", m.author.as_deref());
    x.raw("<cp:revision>");
    x.int(i64::from(m.revision.unwrap_or(1)));
    x.raw("</cp:revision>");
    if let Some(t) = m.created {
        let stamp = t.w3cdtf();
        for tag in ["dcterms:created", "dcterms:modified"] {
            x.raw("<");
            x.raw(tag);
            x.raw(" xsi:type=\"dcterms:W3CDTF\">");
            x.raw(&stamp);
            x.raw("</");
            x.raw(tag);
            x.raw(">");
        }
    }
    x.raw("</cp:coreProperties>");
    x.finish()
}

fn app_xml(pres: &Presentation, plan: &Plan) -> String {
    let mut x = Xml::document(1024);
    x.raw("<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\" xmlns:vt=\"http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes\"><TotalTime>0</TotalTime><Application>pdfc-pptx</Application>");
    x.raw("<PresentationFormat>");
    x.text(match pres.size.type_name() {
        Some("screen16x9") => "On-screen Show (16:9)",
        Some("screen16x10") => "On-screen Show (16:10)",
        Some("screen4x3") => "On-screen Show (4:3)",
        _ => "Custom",
    });
    x.raw("</PresentationFormat><Slides>");
    x.int(plan.slides as i64);
    x.raw("</Slides><Notes>");
    x.int(plan.notes.iter().filter(|&&n| n).count() as i64);
    x.raw("</Notes><HiddenSlides>");
    x.int(pres.slides.iter().filter(|s| s.hidden).count() as i64);
    x.raw("</HiddenSlides>");
    if let Some(c) = &pres.metadata.company {
        x.raw("<Company>");
        x.text(c);
        x.raw("</Company>");
    }
    x.raw("<LinksUpToDate>false</LinksUpToDate><SharedDoc>false</SharedDoc><HyperlinksChanged>false</HyperlinksChanged></Properties>");
    x.finish()
}

/// Relationship ids of presentation.xml: master 1, slides 2.., then the rest.
fn presentation_rels(plan: &Plan) -> Rels {
    let mut rels = Rels::default();
    rels.add(kind::SLIDE_MASTER, "slideMasters/slideMaster1.xml");
    for i in 1..=plan.slides {
        rels.add(kind::SLIDE, format!("slides/slide{i}.xml"));
    }
    if plan.has_notes() {
        rels.add(kind::NOTES_MASTER, "notesMasters/notesMaster1.xml");
    }
    rels.add(kind::PRES_PROPS, "presProps.xml");
    rels.add(kind::VIEW_PROPS, "viewProps.xml");
    rels.add(kind::THEME, "theme/theme1.xml");
    rels.add(kind::TABLE_STYLES, "tableStyles.xml");
    rels
}

/// First slide id (ids below 256 are reserved).
const SLIDE_ID_BASE: i64 = 256;

fn presentation_xml(pres: &Presentation, plan: &Plan) -> String {
    let mut x = Xml::document(2048 + plan.slides * 48);
    x.raw("<p:presentation");
    write_namespaces(&mut x);
    x.raw(" saveSubsetFonts=\"1\"><p:sldMasterIdLst><p:sldMasterId");
    x.attr_int("id", MASTER_ID);
    x.raw(" r:id=\"rId1\"/></p:sldMasterIdLst>");
    if plan.has_notes() {
        x.raw("<p:notesMasterIdLst><p:notesMasterId");
        crate::rels::write_rid(&mut x, "r:id", plan.slides as u32 + 2);
        x.raw("/></p:notesMasterIdLst>");
    }
    if plan.slides > 0 {
        x.raw("<p:sldIdLst>");
        for i in 0..plan.slides {
            x.raw("<p:sldId");
            x.attr_int("id", SLIDE_ID_BASE + i as i64);
            crate::rels::write_rid(&mut x, "r:id", i as u32 + 2);
            x.raw("/>");
        }
        x.raw("</p:sldIdLst>");
    }
    x.raw("<p:sldSz");
    x.attr_int("cx", pres.size.width_emu());
    x.attr_int("cy", pres.size.height_emu());
    if let Some(t) = pres.size.type_name() {
        x.attr("type", t);
    }
    x.raw("/><p:notesSz cx=\"6858000\" cy=\"9144000\"/>");
    crate::theme::write_default_text_style(&mut x);
    write_sections(&mut x, pres);
    x.raw("</p:presentation>");
    x.finish()
}

/// The section list extension (`PowerPoint` 2010 `p14:sectionLst`).
fn write_sections(x: &mut Xml, pres: &Presentation) {
    if pres.sections.is_empty() || pres.slides.is_empty() {
        return;
    }
    x.raw("<p:extLst><p:ext uri=\"{521415D9-36F7-43E2-AB2F-B90AF26B5E84}\"><p14:sectionLst xmlns:p14=\"http://schemas.microsoft.com/office/powerpoint/2010/main\">");
    let mut bounds: Vec<(&str, usize)> = Vec::new();
    if pres.sections[0].first_slide > 0 {
        bounds.push(("Default Section", 0));
    }
    bounds.extend(
        pres.sections
            .iter()
            .map(|s| (s.name.as_str(), s.first_slide)),
    );
    for (i, (name, first)) in bounds.iter().enumerate() {
        let end = bounds.get(i + 1).map_or(pres.slides.len(), |b| b.1);
        x.raw("<p14:section");
        x.attr("name", name);
        x.raw(" id=\"{");
        x.raw(&section_guid(i));
        x.raw("}\"><p14:sldIdLst>");
        for s in *first..end.max(*first) {
            x.raw("<p14:sldId");
            x.attr_int("id", SLIDE_ID_BASE + s as i64);
            x.raw("/>");
        }
        x.raw("</p14:sldIdLst></p14:section>");
    }
    x.raw("</p14:sectionLst></p:ext></p:extLst>");
}

/// A stable GUID for section `i`.
fn section_guid(i: usize) -> String {
    format!("5EC7104E-0000-4000-8000-{:012X}", i as u64 + 1)
}

const PRES_PROPS: &str = "<p:presentationPr xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"/>";
const VIEW_PROPS: &str = "<p:viewPr xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:normalViewPr horzBarState=\"maximized\"><p:restoredLeft sz=\"15611\"/><p:restoredTop sz=\"94610\"/></p:normalViewPr><p:gridSpacing cx=\"76200\" cy=\"76200\"/></p:viewPr>";
/// `def` names the built-in "Medium Style 2 - Accent 1" table style.
const TABLE_STYLES: &str = "<a:tblStyleLst xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" def=\"{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}\"/>";

/// Adds parts to the archive with the chosen compression.
struct Out {
    zip: ZipWriter,
    xml: FileOptions,
    media: FileOptions,
}

impl Out {
    fn part(&mut self, name: &str, xml: &str) -> Result<(), PptxError> {
        Ok(self.zip.add_file(name, xml.as_bytes(), &self.xml)?)
    }

    fn with_decl(&mut self, name: &str, body: &str) -> Result<(), PptxError> {
        let mut s = String::with_capacity(crate::xml::DECLARATION.len() + body.len());
        s.push_str(crate::xml::DECLARATION);
        s.push_str(body);
        self.part(name, &s)
    }
}

/// Writes the whole package.
pub(crate) fn write_package(
    pres: &Presentation,
    options: WriteOptions,
) -> Result<Vec<u8>, PptxError> {
    let plan = Plan::new(pres);
    let mut out = Out {
        zip: ZipWriter::new(),
        xml: FileOptions {
            compression: options.compression,
            ..FileOptions::default()
        },
        media: FileOptions {
            compression: Compression::Stored,
            ..FileOptions::default()
        },
    };
    out.part("[Content_Types].xml", &content_types(&plan))?;
    let root = simple_rels(&[
        (kind::OFFICE_DOCUMENT, "ppt/presentation.xml"),
        (kind::CORE_PROPERTIES, "docProps/core.xml"),
        (kind::EXTENDED_PROPERTIES, "docProps/app.xml"),
    ]);
    out.part("_rels/.rels", &root)?;
    out.part("docProps/core.xml", &core_xml(pres))?;
    out.part("docProps/app.xml", &app_xml(pres, &plan))?;
    out.part("ppt/presentation.xml", &presentation_xml(pres, &plan))?;
    out.part(
        "ppt/_rels/presentation.xml.rels",
        &presentation_rels(&plan).to_xml(),
    )?;
    out.with_decl("ppt/presProps.xml", PRES_PROPS)?;
    out.with_decl("ppt/viewProps.xml", VIEW_PROPS)?;
    out.with_decl("ppt/tableStyles.xml", TABLE_STYLES)?;
    out.part(
        "ppt/theme/theme1.xml",
        &crate::theme::theme_xml(&pres.theme),
    )?;
    write_master_and_layouts(&mut out, pres, &plan)?;
    write_slides(&mut out, pres, &plan)?;
    if plan.has_notes() {
        write_notes_master(&mut out, pres)?;
    }
    write_media(&mut out, &plan)?;
    Ok(out.zip.finish()?)
}

fn size_of(pres: &Presentation) -> (i64, i64) {
    (pres.size.width_emu(), pres.size.height_emu())
}

fn write_master_and_layouts(
    out: &mut Out,
    pres: &Presentation,
    plan: &Plan,
) -> Result<(), PptxError> {
    out.part(
        "ppt/slideMasters/slideMaster1.xml",
        &master_xml(plan.layouts, size_of(pres)),
    )?;
    let mut rels = Rels::default();
    for i in 1..=plan.layouts {
        rels.add(
            kind::SLIDE_LAYOUT,
            format!("../slideLayouts/slideLayout{i}.xml"),
        );
    }
    rels.add(kind::THEME, "../theme/theme1.xml");
    out.part(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        &rels.to_xml(),
    )?;
    for i in 0..plan.layouts {
        let mut ctx = DrawCtx::new(&plan.media, size_of(pres), plan.slides as u32);
        ctx.slides_prefix = "../slides/";
        ctx.charts_allowed = false;
        ctx.rels
            .add(kind::SLIDE_MASTER, "../slideMasters/slideMaster1.xml");
        let master = if i == 0 {
            None
        } else {
            pres.masters.get(i - 1)
        };
        let xml = layout_xml(master, &mut ctx, pres.limits.max_table_cells)?;
        out.part(&format!("ppt/slideLayouts/slideLayout{}.xml", i + 1), &xml)?;
        out.part(
            &format!("ppt/slideLayouts/_rels/slideLayout{}.xml.rels", i + 1),
            &ctx.rels.to_xml(),
        )?;
    }
    Ok(())
}

fn write_slides(out: &mut Out, pres: &Presentation, plan: &Plan) -> Result<(), PptxError> {
    let mut next_chart = 1u32;
    let mut name = String::with_capacity(64);
    for (i, slide) in pres.slides.iter().enumerate() {
        let n = i + 1;
        let mut ctx = DrawCtx::new(&plan.media, size_of(pres), plan.slides as u32);
        ctx.next_chart = next_chart;
        ctx.current_slide = Some(n as u32);
        ctx.rels.add(
            kind::SLIDE_LAYOUT,
            format!("../slideLayouts/slideLayout{}.xml", slide.layout.0 + 1),
        );
        if slide.notes.is_some() {
            ctx.rels.add(
                kind::NOTES_SLIDE,
                format!("../notesSlides/notesSlide{n}.xml"),
            );
        }
        let xml = slide_xml(pres, slide, &mut ctx)?;
        name.clear();
        name.push_str("ppt/slides/slide");
        crate::xml::push_int(&mut name, n as i64);
        name.push_str(".xml");
        out.part(&name, &xml)?;
        name.clear();
        name.push_str("ppt/slides/_rels/slide");
        crate::xml::push_int(&mut name, n as i64);
        name.push_str(".xml.rels");
        out.part(&name, &ctx.rels.to_xml())?;
        if let Some(notes) = &slide.notes {
            write_notes_slide(out, n, notes)?;
        }
        next_chart = ctx.next_chart;
        write_charts(out, &ctx.charts)?;
    }
    Ok(())
}

fn slide_xml<'p>(
    pres: &'p Presentation,
    slide: &'p Slide,
    ctx: &mut DrawCtx<'p>,
) -> Result<String, PptxError> {
    let mut x = Xml::document(2048 + slide.objects().len() * 1024);
    x.raw("<p:sld");
    write_namespaces(&mut x);
    if slide.hidden {
        x.raw(" show=\"0\"");
    }
    x.raw("><p:cSld>");
    if let Some(bg) = &slide.background {
        write_background(&mut x, bg, ctx)?;
    }
    x.raw(SP_TREE_START);
    let master = slide
        .layout
        .0
        .checked_sub(1)
        .and_then(|i| pres.masters.get(i));
    let placeholders = master.map_or(&[][..], |m| m.placeholders.as_slice());
    write_objects(
        &mut x,
        slide.objects(),
        placeholders,
        ctx,
        pres.limits.max_table_cells,
    )?;
    if let Some(m) = master
        && m.slide_number.is_some()
    {
        crate::master::write_slide_number_ph(&mut x, None, ctx)?;
    }
    if let Some(number) = &slide.slide_number {
        write_slide_number_box(&mut x, number, ctx)?;
    }
    x.raw("</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>");
    Ok(x.finish())
}

fn write_charts(out: &mut Out, charts: &[PendingChart<'_>]) -> Result<(), PptxError> {
    for pending in charts {
        let n = pending.number;
        out.part(
            &format!("ppt/charts/chart{n}.xml"),
            &crate::chart::chart_xml(pending.chart),
        )?;
        let rels = simple_rels(&[(kind::PACKAGE, &format!("../embeddings/workbook{n}.xlsx"))]);
        out.part(&format!("ppt/charts/_rels/chart{n}.xml.rels"), &rels)?;
        let book = crate::chart::workbook(pending.chart)?;
        out.zip.add_file(
            &format!("ppt/embeddings/workbook{n}.xlsx"),
            &book,
            &out.media,
        )?;
    }
    Ok(())
}

/// Placeholders of notes pages: the slide image and the notes body.
fn write_notes_placeholders(x: &mut Xml, notes: Option<&str>, master: bool) {
    let (img_xfrm, body_xfrm) = if master {
        (
            "<p:spPr><a:xfrm><a:off x=\"685800\" y=\"1143000\"/><a:ext cx=\"5486400\" cy=\"3086100\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>",
            "<p:spPr><a:xfrm><a:off x=\"685800\" y=\"4400550\"/><a:ext cx=\"5486400\" cy=\"3600450\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>",
        )
    } else {
        ("<p:spPr/>", "<p:spPr/>")
    };
    x.raw("<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Slide Image Placeholder 1\"/><p:cNvSpPr><a:spLocks noGrp=\"1\" noRot=\"1\" noChangeAspect=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"sldImg\"/></p:nvPr></p:nvSpPr>");
    x.raw(img_xfrm);
    x.raw("</p:sp><p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Notes Placeholder 2\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr>");
    x.raw(body_xfrm);
    x.raw("<p:txBody><a:bodyPr/><a:lstStyle/>");
    match notes {
        Some(text) => {
            for line in text.split('\n') {
                x.raw("<a:p><a:r><a:rPr lang=\"en-US\" dirty=\"0\"/><a:t>");
                x.text(line);
                x.raw("</a:t></a:r></a:p>");
            }
        }
        None => x.raw("<a:p><a:endParaRPr lang=\"en-US\" dirty=\"0\"/></a:p>"),
    }
    x.raw("</p:txBody></p:sp>");
}

fn write_notes_slide(out: &mut Out, n: usize, notes: &str) -> Result<(), PptxError> {
    let mut x = Xml::document(1024 + notes.len());
    x.raw("<p:notes");
    write_namespaces(&mut x);
    x.raw("><p:cSld>");
    x.raw(SP_TREE_START);
    write_notes_placeholders(&mut x, Some(notes), false);
    x.raw("</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>");
    out.part(&format!("ppt/notesSlides/notesSlide{n}.xml"), &x.finish())?;
    let rels = simple_rels(&[
        (kind::NOTES_MASTER, "../notesMasters/notesMaster1.xml"),
        (kind::SLIDE, &format!("../slides/slide{n}.xml")),
    ]);
    out.part(
        &format!("ppt/notesSlides/_rels/notesSlide{n}.xml.rels"),
        &rels,
    )
}

fn write_notes_master(out: &mut Out, pres: &Presentation) -> Result<(), PptxError> {
    let mut x = Xml::document(8192);
    x.raw("<p:notesMaster");
    write_namespaces(&mut x);
    x.raw("><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg>");
    x.raw(SP_TREE_START);
    write_notes_placeholders(&mut x, None, true);
    x.raw("</p:spTree></p:cSld><p:clrMap ");
    x.raw(CLR_MAP);
    x.raw("/>");
    crate::theme::write_notes_style(&mut x);
    x.raw("</p:notesMaster>");
    out.part("ppt/notesMasters/notesMaster1.xml", &x.finish())?;
    let rels = simple_rels(&[(kind::THEME, "../theme/theme2.xml")]);
    out.part("ppt/notesMasters/_rels/notesMaster1.xml.rels", &rels)?;
    out.part(
        "ppt/theme/theme2.xml",
        &crate::theme::theme_xml(&pres.theme),
    )
}

fn write_media(out: &mut Out, plan: &Plan) -> Result<(), PptxError> {
    for entry in plan.media.entries() {
        out.zip.add_file(
            &format!("ppt/media/{}", entry.raster_name),
            &entry.raster,
            &out.media,
        )?;
        if let (Some(name), Some(svg)) = (&entry.svg_name, &entry.svg) {
            out.zip
                .add_file(&format!("ppt/media/{name}"), svg, &out.xml)?;
        }
    }
    Ok(())
}

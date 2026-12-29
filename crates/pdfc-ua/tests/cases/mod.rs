//! Tagged documents with one thing wrong in each, made by changing a sound
//! one.

#![allow(dead_code)] // each test uses a part

use pdfc_build::{
    Annotation, Artifact, Builder, Field, FieldKind, LinkTarget, ListNumbering, Role, Scope, UaPart,
};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

#[path = "../../../pdfc-font/tests/common/mod.rs"]
pub(crate) mod font;

const BLACK: [f64; 3] = [0.; 3];

/// A font with the letters `a` to `j`, a space and a bullet.
pub(crate) fn face() -> Vec<u8> {
    let mut face = font::sample_truetype();
    let characters: Vec<char> = ('a'..='j').chain([' ', '•']).collect();
    face.common.cmap = characters.iter().copied().zip(1..).collect();
    face.common.advances = vec![500; characters.len() + 1];
    let square = vec![vec![
        (0, 0, true),
        (0, 500, true),
        (400, 500, true),
        (400, 0, true),
    ]];
    face.glyphs = vec![font::Glyph::Simple(square); characters.len() + 1];
    face.build()
}

/// A document that uses most of what the builder can tag.
pub(crate) fn sound(part: UaPart) -> Vec<u8> {
    let mut pdf = Builder::new();
    let face = pdf.embed_font(&face(), "abcdefghij •").unwrap();
    let root = pdf.start_tagging(part, "Title", "en-US").unwrap();
    let first = pdf.add_page(300., 300.).unwrap();
    let second = pdf.add_page(300., 300.).unwrap();
    let mut y = 290.;
    let mut write = |pdf: &mut Builder, page, tag, text: &str| {
        y -= 9.;
        pdf.select_tag(tag).unwrap();
        pdf.text(page, &face, 8., [10., y], BLACK, text).unwrap();
    };
    let heading = |level, title| Role::Heading { level, title };
    let one = pdf.tag(root, heading(1, "abc")).unwrap();
    write(&mut pdf, first, one, "abc");
    let two = pdf.tag(root, heading(2, "cab")).unwrap();
    write(&mut pdf, first, two, "cab");
    let paragraph = pdf.tag(root, Role::Paragraph).unwrap();
    write(&mut pdf, first, paragraph, "a bad cab");
    let link = pdf.tag(paragraph, Role::Link).unwrap();
    write(&mut pdf, first, link, "bed");
    let target = LinkTarget::Uri("https://example.com/");
    pdf.link(first, link, [10., 250., 20., 9.], target, "Example")
        .unwrap();
    let mark = pdf.tag(paragraph, Role::Label).unwrap();
    write(&mut pdf, first, mark, "f");
    let list = pdf.tag(root, Role::List(ListNumbering::Disc)).unwrap();
    for text in ["ab", "cd"] {
        let item = pdf.tag(list, Role::ListItem).unwrap();
        let label = pdf.tag(item, Role::Label).unwrap();
        write(&mut pdf, first, label, "•");
        let body = pdf.tag(item, Role::ListBody).unwrap();
        write(&mut pdf, first, body, text);
    }
    let table = pdf.tag(root, Role::Table).unwrap();
    let head = pdf.tag(table, Role::TableHead).unwrap();
    let row = pdf.tag(head, Role::Row).unwrap();
    let cell = |scope| Role::HeaderCell {
        scope,
        columns: 1,
        rows: 1,
    };
    for text in ["a", "b", "c"] {
        let cell = pdf.tag(row, cell(Scope::Column)).unwrap();
        write(&mut pdf, first, cell, text);
    }
    let body = pdf.tag(table, Role::TableBody).unwrap();
    for _ in 0..2 {
        let row = pdf.tag(body, Role::Row).unwrap();
        let beside = pdf.tag(row, cell(Scope::Row)).unwrap();
        write(&mut pdf, first, beside, "d");
        for text in ["e", "f"] {
            let role = Role::Cell {
                columns: 1,
                rows: 1,
            };
            let cell = pdf.tag(row, role).unwrap();
            write(&mut pdf, first, cell, text);
        }
    }
    pdf.select_artifact(Artifact::Layout).unwrap();
    pdf.line(first, [0., 5.], [300., 5.], 1., BLACK).unwrap();
    let figure = pdf.tag(root, Role::Figure { alt: "A square" }).unwrap();
    pdf.select_tag(figure).unwrap();
    pdf.rectangle(second, [50., 200., 40., 40.], BLACK, true)
        .unwrap();
    let formula = pdf.tag(root, Role::Formula { alt: "a + b" }).unwrap();
    write(&mut pdf, second, formula, "a b");
    let note = pdf.tag(root, Role::Note).unwrap();
    write(&mut pdf, second, note, "f fig");
    pdf.refer_to_note(mark, note).unwrap();
    let back = pdf.tag(root, Role::Paragraph).unwrap();
    let link = pdf.tag(back, Role::Link).unwrap();
    write(&mut pdf, second, link, "bad");
    pdf.link(
        second,
        link,
        [10., 20., 20., 9.],
        LinkTarget::Tag(one),
        "Up",
    )
    .unwrap();
    pdf.save().unwrap()
}

/// Every form field and annotation the builder can write, unchanged.
fn forms(part: UaPart) -> Vec<u8> {
    let mut pdf = Builder::new();
    let face = pdf.embed_font(&face(), "abcdefghij •").unwrap();
    let root = pdf.start_tagging(part, "Title", "en-US").unwrap();
    let page = pdf.add_page(300., 300.).unwrap();
    let options = ["ab", "cd", "ef"];
    let choice = |menu| FieldKind::Choice {
        options: &options,
        selected: Some(1),
        menu,
    };
    let radio = |option, selected| FieldKind::Radio {
        group: "abc",
        option,
        selected,
    };
    let text = |multiline| FieldKind::Text {
        value: "a bad cab",
        multiline,
        length_max: Some(40),
    };
    let mut y = 290.;
    for (name, kind) in [
        ("a", text(false)),
        ("b", text(true)),
        ("c", FieldKind::CheckBox { checked: true }),
        ("d", FieldKind::CheckBox { checked: false }),
        ("e", radio("a", true)),
        ("e", radio("b", false)),
        ("f", choice(true)),
        ("g", choice(false)),
        ("h", FieldKind::Signature),
    ] {
        y -= 20.;
        let tag = pdf.tag(root, Role::Form).unwrap();
        let field = Field {
            name,
            description: "Abc",
            kind,
            required: true,
            read_only: false,
        };
        pdf.field(page, tag, [10., y, 60., 18.], (&face, 8.), &field)
            .unwrap();
    }
    let data = b"a,b".as_slice();
    for annotation in [
        Annotation::Comment,
        Annotation::Highlight([1., 1., 0.]),
        Annotation::Underline(BLACK),
        Annotation::StrikeOut(BLACK),
        Annotation::Attachment {
            name: "a.csv",
            media_type: "text/csv",
            data,
        },
    ] {
        y -= 18.;
        let tag = pdf.tag(root, Role::Annotation).unwrap();
        pdf.annotate(page, tag, &[[10., y, 16., 16.]], annotation, "Abc")
            .unwrap();
    }
    pdf.save().unwrap()
}

/// A document being changed.
pub(crate) struct Case {
    pub(crate) document: Document<'static>,
    pub(crate) part: UaPart,
}

/// A text string of no characters in UTF-16.
fn only_mark() -> Object<'static> {
    Object::String(vec![0xFE, 0xFF], StringFormat::Hexadecimal)
}

fn text(value: &str) -> Object<'static> {
    Object::String(value.as_bytes().to_vec(), StringFormat::Literal)
}

fn name(value: &str) -> Object<'static> {
    Object::name(value)
}

fn dict<const N: usize>(entries: [(&'static str, Object<'static>); N]) -> Dictionary<'static> {
    Dictionary::from_iter(entries)
}

impl Case {
    pub(crate) fn new(part: UaPart, bytes: &[u8]) -> Self {
        Self {
            document: Document::load(bytes).unwrap().into_owned(),
            part,
        }
    }

    fn set(&mut self, id: ObjectId, key: &str, value: impl Into<Object<'static>>) {
        self.document
            .get_dictionary_mut(id)
            .unwrap()
            .set(key, value);
    }

    fn remove(&mut self, id: ObjectId, key: &str) {
        self.document
            .get_dictionary_mut(id)
            .unwrap()
            .remove(key.as_bytes());
    }

    fn catalog(&self) -> ObjectId {
        self.document
            .trailer
            .get(b"Root")
            .unwrap()
            .as_reference()
            .unwrap()
    }

    fn root(&self) -> ObjectId {
        let catalog = self.document.catalog().unwrap();
        catalog
            .get(b"StructTreeRoot")
            .unwrap()
            .as_reference()
            .unwrap()
    }

    /// The elements whose type is written as `kind`, in file order.
    fn all(&self, kind: &str) -> Vec<ObjectId> {
        self.document
            .objects
            .iter()
            .filter(|(_, object)| {
                object.as_dict().is_ok_and(|dict| {
                    dict.has(b"P")
                        && dict
                            .get(b"S")
                            .and_then(Object::as_name)
                            .is_ok_and(|found| found == kind.as_bytes())
                })
            })
            .map(|(&id, _)| id)
            .collect()
    }

    fn first(&self, kind: &str) -> ObjectId {
        self.all(kind)[0]
    }

    fn page(&self, index: usize) -> ObjectId {
        self.document.page_ids()[index]
    }

    /// Adds an element after the other kids of `parent`.
    fn tag(&mut self, parent: ObjectId, kind: &str) -> ObjectId {
        let mut element = dict([
            ("Type", name("StructElem")),
            ("S", name(kind)),
            ("P", Object::Reference(parent)),
        ]);
        // New elements live in the namespace of the document's own.
        let top = self.first("Document");
        if let Ok(space) = self.document.get_dictionary(top).unwrap().get(b"NS")
            && !matches!(kind, "Note" | "TOC" | "TOCI" | "Quote" | "Code" | "Index")
        {
            element.set("NS", space.clone());
        }
        let id = self.document.add_object(element);
        self.adopt(parent, id);
        id
    }

    fn adopt(&mut self, parent: ObjectId, kid: ObjectId) {
        let parent = self.document.get_dictionary_mut(parent).unwrap();
        let mut kids = match parent.remove(b"K") {
            Some(Object::Array(kids)) => kids,
            Some(one) => vec![one],
            None => Vec::new(),
        };
        kids.push(Object::Reference(kid));
        parent.set("K", Object::Array(kids));
    }

    /// Gives an element content on the first page.
    fn adopt_content(&mut self, id: ObjectId) {
        let page = self.page(0);
        let element = self.document.get_dictionary_mut(id).unwrap();
        element.set("Pg", page);
        let mut kids = match element.remove(b"K") {
            Some(Object::Array(kids)) => kids,
            Some(one) => vec![one],
            None => Vec::new(),
        };
        kids.push(Object::Integer(900));
        element.set("K", Object::Array(kids));
    }

    /// Takes `kid` from its parent.
    fn detach(&mut self, kid: ObjectId) -> ObjectId {
        let parent = self
            .document
            .get_dictionary(kid)
            .unwrap()
            .get(b"P")
            .unwrap()
            .as_reference()
            .unwrap();
        let list = self
            .document
            .get_dictionary_mut(parent)
            .unwrap()
            .get_mut(b"K")
            .unwrap()
            .as_array_mut()
            .unwrap();
        list.retain(|entry| entry != &Object::Reference(kid));
        parent
    }

    fn reverse_kids(&mut self, parent: ObjectId) {
        self.document
            .get_dictionary_mut(parent)
            .unwrap()
            .get_mut(b"K")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .reverse();
    }

    /// Gives an element attributes in place of those it has.
    fn attributes<const N: usize>(
        &mut self,
        id: ObjectId,
        owner: &str,
        entries: [(&'static str, Object<'static>); N],
    ) {
        let mut attributes = dict(entries);
        attributes.set("O", name(owner));
        self.set(id, "A", attributes);
    }

    fn metadata(&mut self, change: impl Fn(String) -> String) {
        let id = self
            .document
            .catalog()
            .unwrap()
            .get(b"Metadata")
            .unwrap()
            .as_reference()
            .unwrap();
        let stream = self.document.get_object(id).unwrap().as_stream().unwrap();
        let packet = pdfc_content::data(stream, 1 << 20).unwrap();
        let packet = change(String::from_utf8(packet).unwrap());
        let mut dict = stream.dict.clone();
        dict.remove(b"Filter");
        self.document
            .objects
            .insert(id, Object::Stream(Stream::new(dict, packet.into_bytes())));
    }

    /// Changes the content of a page.
    fn content(&mut self, index: usize, change: impl Fn(String) -> String) {
        let id = pdfc_ops::doc::content_ids(&self.document, self.page(index))[0];
        let stream = self.document.get_object(id).unwrap().as_stream().unwrap();
        let bytes = pdfc_content::data(stream, 1 << 20).unwrap();
        let content = change(String::from_utf8(bytes).unwrap());
        self.document.objects.insert(
            id,
            Object::Stream(Stream::new(Dictionary::new(), content.into_bytes())),
        );
    }

    fn resource(&mut self, index: usize, category: &str, key: &str, value: Object<'static>) {
        let page = self.page(index);
        let mut resources = self
            .document
            .get_dictionary(page)
            .unwrap()
            .get_deref(b"Resources", &self.document)
            .unwrap()
            .as_dict()
            .unwrap()
            .clone();
        let mut entries = resources
            .get_deref(category.as_bytes(), &self.document)
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default();
        entries.set(key, value);
        resources.set(category, entries);
        self.set(page, "Resources", resources);
    }

    /// Adds an annotation that stands in a new element of type `kind`.
    fn annotation(
        &mut self,
        subtype: &str,
        kind: Option<&str>,
        mut entries: Dictionary<'static>,
    ) -> ObjectId {
        let page = self.page(0);
        entries.set("Type", name("Annot"));
        entries.set("Subtype", name(subtype));
        if !entries.has(b"Rect") {
            entries.set(
                "Rect",
                Object::Array([10, 10, 30, 30].map(Object::Integer).to_vec()),
            );
        }
        let id = self.document.add_object(entries);
        let mut list = self
            .document
            .get_dictionary(page)
            .unwrap()
            .get_deref(b"Annots", &self.document)
            .and_then(Object::as_array)
            .cloned()
            .unwrap_or_default();
        list.push(Object::Reference(id));
        self.set(page, "Annots", Object::Array(list));
        self.set(page, "Tabs", name("S"));
        if let Some(kind) = kind {
            let parent = self.first("P");
            let element = self.tag(parent, kind);
            let reference = dict([
                ("Type", name("OBJR")),
                ("Obj", Object::Reference(id)),
                ("Pg", Object::Reference(page)),
            ]);
            self.set(element, "K", reference);
            self.point(id, "StructParent", Object::Reference(element));
        }
        id
    }

    /// Adds an entry to the parent tree and writes its key into `id`.
    fn point(&mut self, id: ObjectId, key: &str, target: Object<'static>) {
        let root = self.root();
        let old = self
            .document
            .get_dictionary(root)
            .unwrap()
            .get(b"ParentTree")
            .unwrap()
            .clone();
        let mut entries = pdfc_ops::nametree::read_number_tree(&self.document, &old);
        let next = entries.last().map_or(0, |entry| entry.0 + 1);
        entries.push((next, target));
        let entries = entries
            .into_iter()
            .map(|(key, value)| (key, value.into_owned()))
            .collect();
        self.set(
            root,
            "ParentTree",
            pdfc_ops::nametree::build_number_tree(entries),
        );
        match self.document.get_object_mut(id).unwrap() {
            Object::Stream(stream) => stream.dict.set(key, next),
            other => other.as_dict_mut().unwrap().set(key, next),
        }
    }

    /// The composite font of the document, and its CID font.
    fn fonts(&self) -> (ObjectId, ObjectId) {
        let (&id, font) = self
            .document
            .objects
            .iter()
            .find(|(_, object)| {
                object
                    .as_dict()
                    .is_ok_and(|dict| dict.has(b"DescendantFonts"))
            })
            .unwrap();
        let descendant = font
            .as_dict()
            .unwrap()
            .get_deref(b"DescendantFonts", &self.document)
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        (id, descendant)
    }

    fn descriptor(&self) -> ObjectId {
        self.document
            .get_dictionary(self.fonts().1)
            .unwrap()
            .get(b"FontDescriptor")
            .unwrap()
            .as_reference()
            .unwrap()
    }

    fn stream(&mut self, dict: Dictionary<'static>, content: &[u8]) -> Object<'static> {
        Object::Reference(
            self.document
                .add_object(Object::Stream(Stream::new(dict, content.to_vec()))),
        )
    }

    /// Shows `ab` on the first page with a simple TrueType font.
    fn simple_font(
        &mut self,
        flags: i64,
        encoding: Option<Object<'static>>,
        program: &[u8],
        widths: i64,
    ) {
        let file = self.stream(
            dict([("Length1", Object::Integer(program.len() as i64))]),
            program,
        );
        let descriptor = self.document.add_object(dict([
            ("Type", name("FontDescriptor")),
            ("FontName", name("Simple")),
            ("Flags", Object::Integer(flags)),
            (
                "FontBBox",
                Object::Array([0, 0, 500, 500].map(Object::Integer).to_vec()),
            ),
            ("ItalicAngle", Object::Integer(0)),
            ("Ascent", Object::Integer(500)),
            ("Descent", Object::Integer(0)),
            ("CapHeight", Object::Integer(500)),
            ("StemV", Object::Integer(80)),
            ("FontFile2", file),
        ]));
        let mut font = dict([
            ("Type", name("Font")),
            ("Subtype", name("TrueType")),
            ("BaseFont", name("Simple")),
            ("FirstChar", Object::Integer(97)),
            ("LastChar", Object::Integer(98)),
            (
                "Widths",
                Object::Array([widths; 2].map(Object::Integer).to_vec()),
            ),
            ("FontDescriptor", Object::Reference(descriptor)),
        ]);
        if let Some(encoding) = encoding {
            font.set("Encoding", encoding);
        }
        if flags & 4 != 0 {
            let map = self.stream(
                Dictionary::new(),
                b"1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfrange <61> <62> <0061> endbfrange",
            );
            font.set("ToUnicode", map);
        }
        let font = self.document.add_object(font);
        self.resource(0, "Font", "Simple", Object::Reference(font));
        self.content(0, |content| {
            content.replacen("EMC", "BT /Simple 8 Tf 200 200 Td (ab) Tj ET EMC", 1)
        });
    }

    /// Changes what the program of the font of `compact_font` is said to be.
    fn compact_kind(&mut self, kind: Option<&str>) {
        let (&id, _) = self
            .document
            .objects
            .iter()
            .find(|(_, object)| {
                object
                    .as_stream()
                    .is_ok_and(|stream| stream.dict.get(b"Subtype").ok() == Some(&name("Type1C")))
            })
            .unwrap();
        let Ok(Object::Stream(stream)) = self.document.get_object_mut(id) else {
            unreachable!("a font program");
        };
        match kind {
            Some(kind) => stream.dict.set("Subtype", name(kind)),
            None => {
                stream.dict.remove(b"Subtype");
            }
        }
    }

    /// Adds a form `XObject` named `Extra` and draws it `times` times.
    fn form(&mut self, mut entries: Dictionary<'static>, content: &str, times: usize) -> ObjectId {
        entries.set("Type", name("XObject"));
        entries.set("Subtype", name("Form"));
        entries.set(
            "BBox",
            Object::Array([0, 0, 300, 300].map(Object::Integer).to_vec()),
        );
        let form = self.stream(entries, content.as_bytes());
        let id = form.as_reference().unwrap();
        self.resource(0, "XObject", "Extra", form);
        self.content(0, |content| content + &"\n/Extra Do".repeat(times));
        id
    }
}

type Change = fn(&mut Case);

/// Every change, applied to both parts of PDF/UA.
pub(crate) const CHANGES: &[(&str, Change)] = &[
    ("sound", |_| {}),
    // The document.
    ("version-14", |c| c.document.version = "1.4".to_string()),
    ("version-20", |c| c.document.version = "2.0".to_string()),
    ("version-in-catalog", |c| {
        c.document.version = "1.7".to_string();
        let id = c.catalog();
        c.set(id, "Version", name("2.0"));
    }),
    ("not-marked", |c| {
        let id = c.catalog();
        c.remove(id, "MarkInfo");
    }),
    ("marked-false", |c| {
        let id = c.catalog();
        c.set(id, "MarkInfo", dict([("Marked", Object::Boolean(false))]));
    }),
    ("suspects", |c| {
        let id = c.catalog();
        let info = dict([
            ("Marked", Object::Boolean(true)),
            ("Suspects", Object::Boolean(true)),
        ]);
        c.set(id, "MarkInfo", info);
    }),
    ("no-metadata", |c| {
        let id = c.catalog();
        c.remove(id, "Metadata");
    }),
    ("no-identifier", |c| {
        c.metadata(|packet| packet.replace("http://www.aiim.org/pdfua/ns/id/", "http://a/"));
    }),
    ("other-part", |c| {
        c.metadata(|packet| {
            packet
                .replace("part>1<", "part>3<")
                .replace("part>2<", "part>1<")
        });
    }),
    ("identifier-prefix", |c| {
        c.metadata(|packet| packet.replace("pdfuaid", "ua"));
    }),
    ("other-revision", |c| {
        c.metadata(|packet| packet.replace("2024", "2023"));
    }),
    ("no-title", |c| {
        c.metadata(|packet| packet.replace("dc:title", "dc:source"));
    }),
    ("title-not-shown", |c| {
        let id = c.catalog();
        c.remove(id, "ViewerPreferences");
    }),
    ("title-shown-false", |c| {
        let id = c.catalog();
        let wish = dict([("DisplayDocTitle", Object::Boolean(false))]);
        c.set(id, "ViewerPreferences", wish);
    }),
    ("no-language", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
    }),
    ("no-language-but-tagged", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
        let top = c.first("Document");
        c.set(top, "Lang", text("en"));
    }),
    ("bad-language", |c| {
        let id = c.catalog();
        c.set(id, "Lang", text("en_US"));
    }),
    ("bad-element-language", |c| {
        let id = c.first("P");
        c.set(id, "Lang", text("english language"));
    }),
    ("empty-element-language", |c| {
        let id = c.first("P");
        c.set(id, "Lang", text(""));
    }),
    ("no-structure", |c| {
        let id = c.catalog();
        c.remove(id, "StructTreeRoot");
    }),
    ("layers", |c| {
        let id = c.catalog();
        let group = c
            .document
            .add_object(dict([("Type", name("OCG")), ("Name", text("Layer"))]));
        let list = || Object::Array(vec![Object::Reference(group)]);
        let layers = dict([("OCGs", list()), ("D", dict([("Order", list())]).into())]);
        c.set(id, "OCProperties", layers);
    }),
    ("layers-automatic", |c| {
        let id = c.catalog();
        let layers = dict([
            ("OCGs", Object::Array(Vec::new())),
            (
                "D",
                dict([("Name", text("a")), ("AS", Object::Array(Vec::new()))]).into(),
            ),
            (
                "Configs",
                Object::Array(vec![dict([("Name", text(""))]).into()]),
            ),
        ]);
        c.set(id, "OCProperties", layers);
    }),
    ("file-without-names", |c| {
        let id = c.catalog();
        let file = c.stream(dict([("Type", name("EmbeddedFile"))]), b"x");
        let spec = c.document.add_object(dict([
            ("Type", name("Filespec")),
            ("F", text("a.txt")),
            ("EF", dict([("F", file)]).into()),
        ]));
        let names = Object::Array(vec![text("a"), Object::Reference(spec)]);
        let tree = dict([("Names", names)]);
        c.set(id, "Names", dict([("EmbeddedFiles", tree.into())]));
    }),
    ("file-with-names", |c| {
        let id = c.catalog();
        let file = c.stream(dict([("Type", name("EmbeddedFile"))]), b"x");
        let spec = c.document.add_object(dict([
            ("Type", name("Filespec")),
            ("F", text("a.txt")),
            ("UF", text("a.txt")),
            ("Desc", text("A text")),
            ("AFRelationship", name("Data")),
            ("EF", dict([("F", file.clone()), ("UF", file)]).into()),
        ]));
        let names = Object::Array(vec![text("a"), Object::Reference(spec)]);
        let tree = dict([("Names", names)]);
        c.set(id, "Names", dict([("EmbeddedFiles", tree.into())]));
    }),
    ("xfa-static", |c| {
        let id = c.catalog();
        let xfa = c.stream(
            Dictionary::new(),
            b"<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"/>",
        );
        let form = dict([("Fields", Object::Array(Vec::new())), ("XFA", xfa)]);
        c.set(id, "AcroForm", form);
    }),
    ("xfa-dynamic", |c| {
        let id = c.catalog();
        let xfa = c.stream(
            Dictionary::new(),
            b"<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\"><config xmlns=\"http://www.xfa.org/schema/xci/1.0/\"><acrobat><acrobat7><dynamicRender>required</dynamicRender></acrobat7></acrobat></config></xdp:xdp>",
        );
        let form = dict([("Fields", Object::Array(Vec::new())), ("XFA", xfa)]);
        c.set(id, "AcroForm", form);
    }),
    ("open-at-page", |c| {
        let (id, page) = (c.catalog(), c.page(0));
        let target = Object::Array(vec![Object::Reference(page), name("Fit")]);
        c.set(id, "OpenAction", target);
    }),
    ("open-at-element", |c| {
        let (id, element) = (c.catalog(), c.first("P"));
        let target = Object::Array(vec![Object::Reference(element), name("Fit")]);
        c.set(id, "OpenAction", target);
    }),
    ("open-with-action", |c| {
        let (id, page) = (c.catalog(), c.page(0));
        let target = Object::Array(vec![Object::Reference(page), name("Fit")]);
        c.set(id, "OpenAction", dict([("S", name("GoTo")), ("D", target)]));
    }),
    ("bookmark-by-name", |c| {
        let page = c.page(0);
        let target = Object::Array(vec![Object::Reference(page), name("Fit")]);
        let id = c.catalog();
        c.set(id, "Dests", dict([("there", target)]));
        let outlines = c
            .document
            .catalog()
            .unwrap()
            .get(b"Outlines")
            .unwrap()
            .as_reference()
            .unwrap();
        let first = c
            .document
            .get_dictionary(outlines)
            .unwrap()
            .get(b"First")
            .unwrap()
            .as_reference()
            .unwrap();
        c.remove(first, "A");
        c.set(first, "Dest", name("there"));
    }),
    // Types.
    ("no-parent-entry", |c| {
        let id = c.first("H2");
        c.remove(id, "P");
    }),
    ("unknown-type", |c| {
        let parent = c.first("Document");
        c.tag(parent, "Chapter");
    }),
    ("unknown-type-twice", |c| {
        let parent = c.first("Document");
        c.tag(parent, "Chapter");
        c.tag(parent, "Chapter");
        c.tag(parent, "Verse");
    }),
    ("mapped-type", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        c.remove(id, "NS");
        let root = c.root();
        c.set(root, "RoleMap", dict([("Chapter", name("Sect"))]));
    }),
    ("mapped-twice", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        c.remove(id, "NS");
        let root = c.root();
        let map = dict([("Chapter", name("Division")), ("Division", name("Div"))]);
        c.set(root, "RoleMap", map);
    }),
    ("mapped-to-nothing", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        c.remove(id, "NS");
        let root = c.root();
        c.set(root, "RoleMap", dict([("Chapter", name("Division"))]));
    }),
    ("mapped-in-a-circle", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        c.remove(id, "NS");
        let root = c.root();
        let map = dict([("Chapter", name("Division")), ("Division", name("Chapter"))]);
        c.set(root, "RoleMap", map);
    }),
    ("mapped-to-itself", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        c.remove(id, "NS");
        let root = c.root();
        c.set(root, "RoleMap", dict([("Chapter", name("Chapter"))]));
    }),
    ("standard-remapped", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Quote");
        c.remove(id, "NS");
        let root = c.root();
        c.set(root, "RoleMap", dict([("Quote", name("Span"))]));
    }),
    ("standard-mapped-to-itself", |c| {
        standard_mapped(c, &[("Quote", "Quote")]);
    }),
    ("mapped-to-standard-mapped-to-itself", |c| {
        standard_mapped(c, &[("Chapter", "Quote"), ("Quote", "Quote")]);
        let id = c.first("Quote");
        c.set(id, "S", name("Chapter"));
    }),
    ("standard-mapped-in-a-circle", |c| {
        standard_mapped(c, &[("Quote", "Span"), ("Span", "Quote")]);
    }),
    ("standard-mapped-to-a-circle", |c| {
        standard_mapped(c, &[("Quote", "Code"), ("Code", "Code")]);
    }),
    ("standard-mapped-to-own-circle", |c| {
        standard_mapped(c, &[("Quote", "One"), ("One", "Two"), ("Two", "One")]);
    }),
    ("element-without-type", |c| {
        let id = c.first("P");
        c.remove(id, "S");
    }),
    ("standard-remapped-unused", |c| {
        let root = c.root();
        c.set(root, "RoleMap", dict([("Quote", name("Span"))]));
    }),
    ("own-namespace", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        let to = c
            .document
            .get_dictionary(parent)
            .unwrap()
            .get(b"NS")
            .cloned();
        let target = match to {
            Ok(space) => Object::Array(vec![name("Sect"), space]),
            Err(_) => name("Sect"),
        };
        let space = c.document.add_object(dict([
            ("Type", name("Namespace")),
            ("NS", text("http://example.com/own")),
            ("RoleMapNS", dict([("Chapter", target)]).into()),
        ]));
        c.set(id, "NS", Object::Reference(space));
    }),
    ("mapped-within-namespace", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Chapter");
        let space = c.document.new_object_id();
        let own = |to: &str| Object::Array(vec![name(to), Object::Reference(space)]);
        let map = dict([("Chapter", own("Verse")), ("Verse", name("Sect"))]);
        c.document.objects.insert(
            space,
            dict([
                ("Type", name("Namespace")),
                ("NS", text("http://example.com/own")),
                ("RoleMapNS", map.into()),
            ])
            .into(),
        );
        c.set(id, "NS", Object::Reference(space));
    }),
    ("math-outside-formula", |c| {
        let parent = c.first("P");
        let id = c.tag(parent, "math");
        let space = c.document.add_object(dict([
            ("Type", name("Namespace")),
            ("NS", text("http://www.w3.org/1998/Math/MathML")),
        ]));
        c.set(id, "NS", Object::Reference(space));
    }),
    ("math-in-formula", |c| {
        let parent = c.first("Formula");
        let id = c.tag(parent, "math");
        let space = c.document.add_object(dict([
            ("Type", name("Namespace")),
            ("NS", text("http://www.w3.org/1998/Math/MathML")),
        ]));
        c.set(id, "NS", Object::Reference(space));
    }),
    ("two-documents", |c| {
        let root = c.root();
        c.tag(root, "Document");
    }),
    ("top-is-a-section", |c| {
        let top = c.first("Document");
        c.set(top, "S", name("Sect"));
    }),
    // Alternatives.
    ("figure-without-alt", |c| {
        let id = c.first("Figure");
        c.remove(id, "Alt");
    }),
    ("figure-alt-only-mark", |c| {
        let id = c.first("Figure");
        c.set(id, "Alt", only_mark());
    }),
    ("widget-name-only-mark", |c| {
        widget(
            c,
            Some("Form"),
            dict([("TU", only_mark()), ("Contents", text("Name"))]),
        );
    }),
    ("link-contents-only-mark", |c| {
        let id = annotation_of(c, 0);
        c.set(id, "Contents", only_mark());
    }),
    ("figure-empty-alt", |c| {
        let id = c.first("Figure");
        c.set(id, "Alt", text(""));
    }),
    ("figure-actual-text", |c| {
        let id = c.first("Figure");
        c.remove(id, "Alt");
        c.set(id, "ActualText", text("a"));
    }),
    ("formula-without-alt", |c| {
        let id = c.first("Formula");
        c.remove(id, "Alt");
    }),
    ("texts-without-language", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
        let id = c.first("P");
        c.set(id, "E", text("a"));
        c.set(id, "ActualText", text("a"));
        c.set(id, "Alt", text("a"));
        let id = c.first("H1");
        c.set(id, "Lang", text("de"));
        c.set(id, "Alt", text("a"));
    }),
    ("private-use-alt", |c| {
        let id = c.first("Figure");
        c.set(
            id,
            "Alt",
            Object::String(vec![0xFE, 0xFF, 0xE0, 0x01], StringFormat::Literal),
        );
    }),
    ("private-use-actual-text", |c| {
        let id = c.first("P");
        c.set(
            id,
            "ActualText",
            Object::String(vec![0xFE, 0xFF, 0xE0, 0x01], StringFormat::Literal),
        );
    }),
    // Headings.
    ("heading-skipped", |c| {
        let id = c.first("H2");
        c.set(id, "S", name("H3"));
    }),
    ("heading-starts-low", |c| {
        let id = c.first("H1");
        c.set(id, "S", name("H2"));
    }),
    ("heading-returns", |c| {
        let parent = c.first("Document");
        for level in ["H3", "H1", "H3"] {
            c.tag(parent, level);
        }
    }),
    ("heading-seven", |c| {
        let parent = c.first("Document");
        for level in ["H3", "H4", "H5", "H6", "H7"] {
            c.tag(parent, level);
        }
    }),
    ("heading-mixed", |c| {
        let parent = c.first("Document");
        c.tag(parent, "H");
    }),
    ("heading-unnumbered-twice", |c| {
        for kind in ["H1", "H2"] {
            let id = c.first(kind);
            c.set(id, "S", name("H"));
        }
    }),
    // Notes.
    ("note", |c| {
        let parent = c.first("Document");
        c.tag(parent, "Note");
    }),
    ("note-with-id", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Note");
        c.set(id, "ID", text("n"));
    }),
    ("note-empty-id", |c| {
        let parent = c.first("Document");
        let id = c.tag(parent, "Note");
        c.set(id, "ID", text(""));
    }),
    ("notes-same-id", |c| {
        let parent = c.first("Document");
        for _ in 0..3 {
            let id = c.tag(parent, "Note");
            c.set(id, "ID", text("n"));
        }
    }),
    ("note-not-referred-to", |c| {
        if c.part == UaPart::Ua2 {
            let id = c.first("Lbl");
            c.remove(id, "Ref");
        }
    }),
    ("note-not-referring", |c| {
        if c.part == UaPart::Ua2 {
            let id = c.first("FENote");
            c.remove(id, "Ref");
        }
    }),
    ("note-type", |c| {
        if c.part == UaPart::Ua2 {
            let id = c.first("FENote");
            c.attributes(id, "FENote", [("NoteType", name("Sidenote"))]);
        }
    }),
    ("note-type-endnote", |c| {
        if c.part == UaPart::Ua2 {
            let id = c.first("FENote");
            c.attributes(id, "FENote", [("NoteType", name("Endnote"))]);
        }
    }),
    // Lists.
    ("list-holds-paragraph", |c| {
        let id = c.first("L");
        c.tag(id, "P");
    }),
    ("list-late-caption", |c| {
        let id = c.first("L");
        c.tag(id, "Caption");
    }),
    ("list-first-caption", |c| {
        let id = c.first("L");
        c.tag(id, "Caption");
        c.reverse_kids(id);
    }),
    ("list-inner-caption", |c| {
        let id = c.first("L");
        c.tag(id, "Caption");
        c.tag(id, "LI");
    }),
    ("list-in-list", |c| {
        let id = c.first("L");
        c.tag(id, "L");
    }),
    ("item-outside-list", |c| {
        let id = c.first("Document");
        c.tag(id, "LI");
    }),
    ("item-holds-paragraph", |c| {
        let id = c.first("LI");
        c.tag(id, "P");
    }),
    ("item-body-first", |c| {
        let id = c.first("LI");
        c.reverse_kids(id);
    }),
    ("item-holds-div", |c| {
        let id = c.first("LI");
        c.tag(id, "Div");
    }),
    ("body-outside-item", |c| {
        let id = c.first("L");
        c.tag(id, "LBody");
    }),
    ("body-in-div", |c| {
        let id = c.first("LI");
        let div = c.tag(id, "Div");
        c.tag(div, "LBody");
    }),
    ("list-holds-artifact", |c| {
        let id = c.first("L");
        c.tag(id, "Artifact");
    }),
    ("list-through-nonstruct", |c| {
        let id = c.first("L");
        let inner = c.tag(id, "NonStruct");
        c.tag(inner, "LI");
    }),
    ("list-without-numbering", |c| {
        let id = c.first("L");
        c.remove(id, "A");
    }),
    ("list-numbering-none", |c| {
        let id = c.first("L");
        c.attributes(id, "List", [("ListNumbering", name("None"))]);
    }),
    ("list-numbering-in-class", |c| {
        let id = c.first("L");
        c.remove(id, "A");
        c.set(id, "C", name("dots"));
        let class = dict([("O", name("List")), ("ListNumbering", name("Disc"))]);
        let root = c.root();
        c.set(root, "ClassMap", dict([("dots", class.into())]));
    }),
    ("item-holds-content", |c| {
        let id = c.first("LI");
        let kids = c
            .document
            .get_dictionary_mut(id)
            .unwrap()
            .get_mut(b"K")
            .unwrap();
        kids.as_array_mut().unwrap().push(Object::Integer(900));
    }),
    // Tables of contents.
    ("contents", |c| {
        let id = c.first("Document");
        let contents = c.tag(id, "TOC");
        c.tag(contents, "Caption");
        let item = c.tag(contents, "TOCI");
        let reference = c.tag(item, "P");
        let target = c.first("H1");
        c.set(
            reference,
            "Ref",
            Object::Array(vec![Object::Reference(target)]),
        );
    }),
    ("contents-late-caption", |c| {
        let id = c.first("Document");
        let contents = c.tag(id, "TOC");
        c.tag(contents, "TOCI");
        c.tag(contents, "Caption");
    }),
    ("contents-holds-paragraph", |c| {
        let id = c.first("Document");
        let contents = c.tag(id, "TOC");
        c.tag(contents, "P");
    }),
    ("contents-item-outside", |c| {
        let id = c.first("Document");
        c.tag(id, "TOCI");
    }),
    ("contents-item-own-reference", |c| {
        let id = c.first("Document");
        let contents = c.tag(id, "TOC");
        let item = c.tag(contents, "TOCI");
        let target = c.first("H1");
        c.set(item, "Ref", Object::Array(vec![Object::Reference(target)]));
    }),
    ("contents-deep-reference", |c| {
        let id = c.first("Document");
        let contents = c.tag(id, "TOC");
        let item = c.tag(contents, "TOCI");
        let paragraph = c.tag(item, "P");
        let link = c.tag(paragraph, "Link");
        let target = c.first("H1");
        c.set(link, "Ref", Object::Array(vec![Object::Reference(target)]));
    }),
    // Tables.
    ("table-holds-paragraph", |c| {
        let id = c.first("Table");
        c.tag(id, "P");
    }),
    ("table-caption-last", |c| {
        let id = c.first("Table");
        c.tag(id, "Caption");
    }),
    ("table-caption-inside", |c| {
        let id = c.first("Table");
        c.tag(id, "Caption");
        c.tag(id, "TBody");
    }),
    ("table-two-captions", |c| {
        let id = c.first("Table");
        c.tag(id, "Caption");
        c.reverse_kids(id);
        c.tag(id, "Caption");
    }),
    ("table-two-heads", |c| {
        let id = c.first("Table");
        c.tag(id, "THead");
    }),
    ("table-two-feet", |c| {
        let id = c.first("Table");
        c.tag(id, "TFoot");
        c.tag(id, "TFoot");
    }),
    ("table-head-without-body", |c| {
        let id = c.first("TBody");
        c.detach(id);
    }),
    ("table-foot-without-body", |c| {
        let id = c.first("TBody");
        c.set(id, "S", name("TFoot"));
        let id = c.first("THead");
        c.detach(id);
    }),
    ("row-outside-table", |c| {
        let id = c.first("Document");
        let row = c.tag(id, "TR");
        c.tag(row, "TD");
    }),
    ("row-holds-paragraph", |c| {
        let id = c.first("TR");
        c.tag(id, "P");
    }),
    ("groups-outside-table", |c| {
        let id = c.first("Document");
        for kind in ["THead", "TBody", "TFoot"] {
            c.tag(id, kind);
        }
    }),
    ("groups-hold-paragraphs", |c| {
        let table = c.first("Table");
        let foot = c.tag(table, "TFoot");
        for id in [c.first("THead"), c.first("TBody"), foot] {
            c.tag(id, "P");
        }
    }),
    ("cells-outside-row", |c| {
        let id = c.first("Document");
        c.tag(id, "TH");
        c.tag(id, "TD");
    }),
    ("row-short", |c| {
        let id = c.first("TD");
        c.detach(id);
    }),
    ("row-long", |c| {
        let id = c.first("TR");
        let id = c.tag(id, "TH");
        c.attributes(id, "Table", [("Scope", name("Column"))]);
    }),
    ("row-empty", |c| {
        let id = c.first("TBody");
        c.tag(id, "TR");
    }),
    ("span-fits", |c| {
        let row = c.all("TR")[1];
        let cells = c.all("TD");
        c.detach(cells[1]);
        c.attributes(cells[0], "Table", [("ColSpan", Object::Integer(2))]);
        assert_ne!(row, cells[0]);
    }),
    ("span-too-wide", |c| {
        let id = c.all("TD")[1];
        c.attributes(id, "Table", [("ColSpan", Object::Integer(2))]);
    }),
    ("span-down-fits", |c| {
        let cells = c.all("TD");
        c.detach(cells[3]);
        c.attributes(cells[1], "Table", [("RowSpan", Object::Integer(2))]);
    }),
    ("span-below-table", |c| {
        let id = c.all("TD")[3];
        c.attributes(id, "Table", [("RowSpan", Object::Integer(2))]);
    }),
    ("span-whole-row-below-table", |c| {
        for id in [c.all("TD")[2], c.all("TD")[3], c.all("TH")[4]] {
            c.attributes(id, "Table", [("RowSpan", Object::Integer(3))]);
        }
    }),
    ("span-pushes-row", |c| {
        let id = c.all("TD")[0];
        c.attributes(id, "Table", [("RowSpan", Object::Integer(2))]);
    }),
    ("span-overlap", |c| {
        // The last cell of the first body row reaches down; the first cell
        // of the second one is as wide as the table.
        let cells = c.all("TD");
        c.attributes(cells[1], "Table", [("RowSpan", Object::Integer(2))]);
        let below = c.all("TH")[4];
        c.attributes(
            below,
            "Table",
            [("Scope", name("Row")), ("ColSpan", Object::Integer(3))],
        );
        c.detach(cells[2]);
        c.detach(cells[3]);
    }),
    ("span-overlap-reversed", |c| {
        let cells = c.all("TD");
        c.attributes(cells[0], "Table", [("RowSpan", Object::Integer(2))]);
        let below = c.all("TH")[4];
        c.attributes(
            below,
            "Table",
            [("Scope", name("Row")), ("ColSpan", Object::Integer(2))],
        );
        c.detach(cells[3]);
    }),
    ("span-leaves-head", |c| {
        let id = c.all("TH")[0];
        c.attributes(
            id,
            "Table",
            [("Scope", name("Both")), ("RowSpan", Object::Integer(2))],
        );
        let id = c.all("TH")[3];
        c.detach(id);
    }),
    ("span-zero", |c| {
        let id = c.all("TD")[1];
        c.attributes(id, "Table", [("ColSpan", Object::Integer(0))]);
    }),
    ("no-scope", |c| {
        for id in c.all("TH") {
            c.remove(id, "A");
        }
    }),
    ("no-scope-in-wide-header", |c| {
        let heads = c.all("TH");
        for id in &heads[3..] {
            c.set(*id, "S", name("TD"));
        }
        for id in &heads {
            c.remove(*id, "A");
        }
        c.attributes(heads[0], "Table", [("ColSpan", Object::Integer(2))]);
        c.detach(heads[1]);
    }),
    ("no-scope-in-high-header", |c| {
        let heads = c.all("TH");
        for id in &heads[..3] {
            c.set(*id, "S", name("TD"));
        }
        for id in &heads {
            c.remove(*id, "A");
        }
        c.attributes(heads[3], "Table", [("RowSpan", Object::Integer(2))]);
        c.detach(heads[4]);
    }),
    ("no-scope-in-columns", |c| {
        for id in &c.all("TH")[..3] {
            c.remove(*id, "A");
        }
    }),
    ("no-scope-in-rows", |c| {
        for id in &c.all("TH")[3..] {
            c.remove(*id, "A");
        }
    }),
    ("no-scope-in-one-column", |c| {
        for id in &c.all("TH")[1..] {
            c.remove(*id, "A");
        }
    }),
    ("no-header-cells", |c| {
        for id in c.all("TH") {
            c.set(id, "S", name("TD"));
        }
    }),
    ("headers-named", |c| {
        for id in c.all("TH") {
            c.remove(id, "A");
        }
        let head = c.first("TH");
        c.set(head, "ID", text("h"));
        for id in c.all("TD") {
            c.attributes(id, "Table", [("Headers", Object::Array(vec![text("h")]))]);
        }
    }),
    ("headers-unknown", |c| {
        let id = c.first("TD");
        c.attributes(
            id,
            "Table",
            [("Headers", Object::Array(vec![text("none")]))],
        );
    }),
    ("headers-empty", |c| {
        for id in c.all("TH") {
            c.remove(id, "A");
        }
        for id in c.all("TD") {
            c.attributes(id, "Table", [("Headers", Object::Array(Vec::new()))]);
        }
    }),
    ("rows-without-groups", |c| {
        let table = c.first("Table");
        let rows = c.all("TR");
        for group in [c.first("THead"), c.first("TBody")] {
            c.detach(group);
        }
        for row in rows {
            c.set(row, "P", Object::Reference(table));
            c.adopt(table, row);
        }
    }),
    ("list-item-plain-group", |c| {
        for id in c.all("LBody") {
            c.set(id, "S", name("NonStruct"));
        }
    }),
    ("list-item-nested-group", |c| {
        let id = c.first("LBody");
        c.set(id, "S", name("NonStruct"));
        let parent = c.detach(id);
        let group = c.tag(parent, "NonStruct");
        c.adopt(group, id);
    }),
    ("list-item-division", |c| {
        let id = c.first("LBody");
        c.set(id, "S", name("Div"));
    }),
    ("list-item-link", |c| {
        let id = c.first("LBody");
        c.set(id, "S", name("NonStruct"));
        let parent = c.detach(id);
        let group = c.tag(parent, "Span");
        c.adopt(group, id);
    }),
    ("table-empty", |c| {
        let parent = c.first("Document");
        c.tag(parent, "Table");
    }),
    // Content.
    ("untagged-text", |c| {
        c.content(1, |content| content + "\nBT /F1 8 Tf 10 10 Td <0001> Tj ET");
    }),
    ("untagged-path", |c| {
        c.content(1, |content| content + "\n0 0 10 10 re f");
    }),
    ("untagged-clip", |c| {
        c.content(1, |content| content + "\nq 0 0 10 10 re W n Q");
    }),
    ("untagged-in-plain-mark", |c| {
        c.content(1, |content| content + "\n/P BMC 0 0 10 10 re f EMC");
    }),
    ("unknown-mcid", |c| {
        c.content(1, |content| {
            content + "\n/P <</MCID 900>> BDC 0 0 10 10 re f EMC"
        });
    }),
    ("parent-tree-in-place", |c| {
        let root = c.root();
        let tree = c.document.get_dictionary(root).unwrap();
        let tree = tree.get_deref(b"ParentTree", &c.document).unwrap().clone();
        let kids = Object::Array(vec![tree]);
        c.set(root, "ParentTree", dict([("Kids", kids)]));
    }),
    ("content-outside-tree", |c| {
        let id = c.first("P");
        c.detach(id);
    }),
    ("artifact-outside-tree", |c| {
        let id = c.first("H1");
        c.detach(id);
        c.content(0, |content| format!("/Artifact BMC {content} EMC"));
    }),
    ("artifact-in-content", |c| {
        c.content(0, |content| {
            content.replacen("EMC", "/Artifact BMC 0 0 9 9 re f EMC EMC", 1)
        });
    }),
    ("content-in-artifact", |c| {
        c.content(0, |content| format!("/Artifact BMC {content} EMC"));
    }),
    ("span-language", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
        c.content(0, |content| {
            content.replacen(
                "EMC",
                "/Span <</Lang (de) /ActualText (a)>> BDC EMC /Span <</ActualText (a) /Alt (b) /E (c)>> BDC EMC EMC",
                1,
            )
        });
    }),
    ("span-bad-language", |c| {
        c.content(0, |content| {
            content.replacen("EMC", "/Span <</Lang (de_DE)>> BDC EMC EMC", 1)
        });
    }),
    ("form-in-artifact", |c| {
        c.form(Dictionary::new(), "/Artifact BMC 0 0 9 9 re f EMC", 2);
    }),
    ("form-untagged", |c| {
        c.form(Dictionary::new(), "0 0 9 9 re f", 1);
    }),
    ("form-tagged", |c| {
        let form = c.form(Dictionary::new(), "/P <</MCID 0>> BDC 0 0 9 9 re f EMC", 1);
        let element = c.first("H2");
        c.point(
            form,
            "StructParents",
            Object::Array(vec![Object::Reference(element)]),
        );
    }),
    ("form-tagged-twice", |c| {
        let form = c.form(Dictionary::new(), "/P <</MCID 0>> BDC 0 0 9 9 re f EMC", 2);
        let element = c.first("H2");
        c.point(
            form,
            "StructParents",
            Object::Array(vec![Object::Reference(element)]),
        );
    }),
    ("form-reference", |c| {
        let reference = dict([("F", text("a.pdf")), ("Page", Object::Integer(0))]);
        c.form(dict([("Ref", reference.into())]), "/Artifact BMC EMC", 1);
    }),
    // Fonts.
    ("font-not-embedded", |c| {
        let id = c.descriptor();
        c.remove(id, "FontFile2");
    }),
    ("font-not-embedded-invisible", |c| {
        let id = c.descriptor();
        c.remove(id, "FontFile2");
        for page in 0..2 {
            c.content(page, |content| content.replace("BT", "BT 3 Tr"));
        }
    }),
    ("font-standard", |c| {
        let font = c.document.add_object(dict([
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("Helvetica")),
            ("Encoding", name("WinAnsiEncoding")),
        ]));
        c.resource(0, "Font", "Standard", Object::Reference(font));
        c.content(0, |content| {
            content.replacen("EMC", "BT /Standard 8 Tf 9 9 Td (ab) Tj ET EMC", 1)
        });
    }),
    ("glyph-map-missing", |c| {
        let id = c.fonts().1;
        c.remove(id, "CIDToGIDMap");
    }),
    ("glyph-map-stream", |c| {
        let id = c.fonts().1;
        let map: Vec<u8> = (0..20u16)
            .flat_map(|glyph| glyph.min(12).to_be_bytes())
            .collect();
        let map = c.stream(Dictionary::new(), &map);
        c.set(id, "CIDToGIDMap", map);
    }),
    ("no-unicode", |c| {
        let id = c.fonts().0;
        c.remove(id, "ToUnicode");
    }),
    ("unicode-partial", |c| {
        let id = c.fonts().0;
        let map = c.stream(
            Dictionary::new(),
            b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange 3 beginbfchar <0001> <0000> <0002> <FEFF> <0003> <E001> endbfchar 1 beginbfrange <0004> <0009> <0061> endbfrange endcmap end end",
        );
        c.set(id, "ToUnicode", map);
    }),
    ("width-differs", |c| {
        let id = c.fonts().1;
        let widths = Object::Array(vec![
            Object::Integer(1),
            Object::Array([510, 501, 500].map(Object::Integer).to_vec()),
        ]);
        c.set(id, "W", widths);
        c.set(id, "DW", 500);
    }),
    ("width-differs-little", |c| {
        let id = c.fonts().1;
        c.remove(id, "W");
        c.set(id, "DW", Object::Real(500.9));
    }),
    ("glyph-beyond-font", |c| {
        c.content(0, |content| {
            content.replacen("EMC", "BT /F1 8 Tf 9 9 Td <0400> Tj ET EMC", 1)
        });
    }),
    ("notdef-shown", |c| {
        c.content(0, |content| {
            content.replacen("EMC", "BT /F1 8 Tf 9 9 Td <0000> Tj ET EMC", 1)
        });
    }),
    ("notdef-shown-invisible", |c| {
        c.content(0, |content| {
            content.replacen("EMC", "BT 3 Tr /F1 8 Tf 9 9 Td <0000> Tj ET EMC", 1)
        });
    }),
    ("encoding-unknown", |c| {
        let id = c.fonts().0;
        c.set(id, "Encoding", name("Mine-H"));
    }),
    ("encoding-collection", |c| {
        let id = c.fonts().0;
        c.set(id, "Encoding", name("UniJIS-UTF16-H"));
    }),
    ("encoding-embedded", |c| {
        let id = c.fonts().0;
        let info = dict([
            ("Registry", text("Adobe")),
            ("Ordering", text("Identity")),
            ("Supplement", Object::Integer(0)),
        ]);
        let map = c.stream(
            dict([
                ("Type", name("CMap")),
                ("CMapName", name("Own")),
                ("CIDSystemInfo", info.into()),
            ]),
            b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo 3 dict dup begin /Registry (Adobe) def /Ordering (Identity) def /Supplement 0 def end def /CMapName /Own def /CMapType 1 def 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 begincidrange <0000> <FFFF> 0 endcidrange endcmap CMapName currentdict /CMap defineresource pop end end",
        );
        c.set(id, "Encoding", map);
    }),
    ("encoding-embedded-vertical", |c| {
        let id = c.fonts().0;
        let info = dict([
            ("Registry", text("Adobe")),
            ("Ordering", text("Other")),
            ("Supplement", Object::Integer(0)),
        ]);
        let map = c.stream(
            dict([
                ("Type", name("CMap")),
                ("CMapName", name("Own")),
                ("CIDSystemInfo", info.into()),
            ]),
            b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /Base usecmap /CIDSystemInfo 3 dict dup begin /Registry (Adobe) def /Ordering (Other) def /Supplement 0 def end def /CMapName /Own def /CMapType 1 def /WMode 1 def 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 begincidrange <0000> <FFFF> 0 endcidrange endcmap CMapName currentdict /CMap defineresource pop end end",
        );
        c.set(id, "Encoding", map);
    }),
    ("cid-set-incomplete", |c| {
        let descriptor = c.descriptor();
        let set = c.stream(Dictionary::new(), &[0xF0]);
        c.set(descriptor, "CIDSet", set);
    }),
    ("cid-set-complete", |c| {
        let descriptor = c.descriptor();
        let set = c.stream(Dictionary::new(), &[0xFF; 4]);
        c.set(descriptor, "CIDSet", set);
    }),
    ("truetype", |c| {
        c.simple_font(32, Some(name("WinAnsiEncoding")), &face(), 500);
    }),
    ("truetype-width", |c| {
        c.simple_font(32, Some(name("WinAnsiEncoding")), &face(), 520);
    }),
    ("truetype-no-encoding", |c| {
        c.simple_font(32, None, &face(), 500);
    }),
    ("truetype-differences", |c| {
        let encoding = dict([
            ("BaseEncoding", name("WinAnsiEncoding")),
            (
                "Differences",
                Object::Array(vec![Object::Integer(97), name("c"), name("bullet")]),
            ),
        ]);
        c.simple_font(32, Some(encoding.into()), &face(), 500);
    }),
    ("truetype-odd-differences", |c| {
        let encoding = dict([
            ("BaseEncoding", name("WinAnsiEncoding")),
            (
                "Differences",
                Object::Array(vec![Object::Integer(97), name("g99")]),
            ),
        ]);
        c.simple_font(32, Some(encoding.into()), &face(), 500);
    }),
    ("truetype-differences-only", |c| {
        let encoding = dict([(
            "Differences",
            Object::Array(vec![Object::Integer(97), name("c")]),
        )]);
        c.simple_font(32, Some(encoding.into()), &face(), 500);
    }),
    ("truetype-symbolic", |c| {
        c.simple_font(4, None, &symbol_face(), 500);
    }),
    ("truetype-symbolic-encoding", |c| {
        c.simple_font(4, Some(name("WinAnsiEncoding")), &symbol_face(), 500);
    }),
    ("truetype-symbolic-unicode-map", |c| {
        c.simple_font(4, None, &face(), 500);
    }),
    ("truetype-plain-symbol-map", |c| {
        c.simple_font(32, Some(name("WinAnsiEncoding")), &symbol_face(), 500);
    }),
    ("truetype-missing-glyph", |c| {
        c.simple_font(32, Some(name("WinAnsiEncoding")), &face(), 500);
        c.content(0, |content| content.replace("(ab)", "(ay)"));
    }),
    ("compact", |c| {
        compact_font(c, None, Some("WinAnsiEncoding"), 500);
    }),
    ("compact-own-encoding", |c| compact_font(c, None, None, 500)),
    ("compact-width", |c| {
        compact_font(c, None, Some("WinAnsiEncoding"), 400);
    }),
    ("compact-names", |c| {
        compact_font(c, Some("/a/b"), Some("WinAnsiEncoding"), 500);
    }),
    ("compact-names-missing", |c| {
        compact_font(c, Some("/a"), Some("WinAnsiEncoding"), 500);
    }),
    ("compact-names-extra", |c| {
        compact_font(c, Some("/a/b/c"), Some("WinAnsiEncoding"), 500);
    }),
    ("compact-names-notdef", |c| {
        compact_font(c, Some("/.notdef/a/b"), Some("WinAnsiEncoding"), 500);
    }),
    ("compact-missing-glyph", |c| {
        compact_font(c, None, Some("WinAnsiEncoding"), 500);
        c.content(0, |content| content.replace("(ab)", "(ac)"));
    }),
    // What real files showed.
    ("title-plain", |c| {
        c.metadata(|packet| retitle(&packet, "T"));
    }),
    ("title-without-language", |c| {
        c.metadata(|packet| retitle(&packet, "<rdf:Alt><rdf:li>T</rdf:li></rdf:Alt>"));
    }),
    ("title-in-bag", |c| {
        c.metadata(|packet| retitle(&packet, "<rdf:Bag><rdf:li>T</rdf:li></rdf:Bag>"));
    }),
    ("widget-place-description", |c| {
        let described = dict([("Contents", text("Name")), ("TU", text("Name"))]);
        let id = widget(c, Some("Form"), described);
        c.remove(id, "FT");
        c.remove(id, "T");
        let field = c.document.add_object(dict([
            ("FT", name("Tx")),
            ("T", text("name")),
            ("Kids", Object::Array(vec![Object::Reference(id)])),
        ]));
        c.set(id, "Parent", Object::Reference(field));
    }),
    ("popup-beside-page", |c| {
        let rect = Object::Array([300, 10, 330, 30].map(Object::Integer).to_vec());
        c.annotation("Popup", None, dict([("Rect", rect)]));
    }),
    ("span-covers-row", |c| {
        // The last row has no cell of its own.
        let cells = c.all("TD");
        let heads = c.all("TH");
        for id in [cells[2], cells[3], heads[4]] {
            c.detach(id);
        }
        for id in [cells[0], cells[1], heads[3]] {
            c.attributes(id, "Table", [("RowSpan", Object::Integer(2))]);
        }
        c.attributes(
            heads[3],
            "Table",
            [("Scope", name("Row")), ("RowSpan", Object::Integer(2))],
        );
    }),
    ("standard-font-own-encoding", |c| {
        unembedded(c, "Helvetica", None, "ab");
    }),
    ("standard-font-differences", |c| {
        unembedded(c, "Courier", Some(differences(98, "minus")), "ab");
    }),
    ("standard-font-control-code", |c| {
        unembedded(c, "Times-Roman", None, "a\\011");
    }),
    ("other-font-own-encoding", |c| {
        unembedded(c, "Arial", None, "ab");
    }),
    ("standard-font-symbols", |c| {
        unembedded(c, "ZapfDingbats", None, "ab");
    }),
    ("name-by-rule", |c| {
        unembedded(c, "Helvetica", Some(differences(98, "uni0062")), "ab");
    }),
    ("name-with-ending", |c| {
        unembedded(c, "Helvetica", Some(differences(98, "b.alt")), "ab");
    }),
    ("name-of-ligature", |c| {
        unembedded(c, "Helvetica", Some(differences(98, "f_i")), "ab");
    }),
    ("name-of-dingbat", |c| {
        unembedded(c, "Helvetica", Some(differences(98, "a10")), "ab");
    }),
    ("compact-control-code", |c| {
        compact_font(c, None, Some("WinAnsiEncoding"), 500);
        c.content(0, |content| content.replace("(ab)", "(a\\011)"));
    }),
    ("compact-without-kind", |c| {
        compact_font(c, None, Some("WinAnsiEncoding"), 500);
        c.compact_kind(None);
    }),
    ("compact-of-other-kind", |c| {
        compact_font(c, None, Some("WinAnsiEncoding"), 500);
        c.compact_kind(Some("CIDFontType0C"));
    }),
    ("type-3-other-code", |c| {
        let font = type_3(c, b"9 0 d0 0 0 9 9 re f").as_reference().unwrap();
        c.set(font, "LastChar", 98);
        let widths = Object::Array([9, 9].map(Object::Integer).to_vec());
        c.set(font, "Widths", widths);
        c.content(0, |content| content.replace("(a)", "(b)"));
    }),
    ("private-use-artifact", |c| {
        let id = c.fonts().0;
        let map = c.stream(
            Dictionary::new(),
            b"1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0001> <0014> <0061> endbfrange 1 beginbfchar <000B> <F0B7> endbfchar",
        );
        c.set(id, "ToUnicode", map);
        c.content(0, |content| {
            content.replacen(
                "/Artifact",
                "/Artifact BMC BT /F1 8 Tf 9 9 Td <000B> Tj ET EMC /Artifact",
                1,
            )
        });
    }),
    // Annotations.
    ("no-tab-order", |c| {
        let id = c.page(0);
        c.remove(id, "Tabs");
    }),
    ("tab-order-rows", |c| {
        let id = c.page(0);
        c.set(id, "Tabs", name("R"));
    }),
    ("tab-order-widgets", |c| {
        let id = c.page(0);
        c.set(id, "Tabs", name("W"));
    }),
    ("link-without-contents", |c| {
        let id = annotation_of(c, 0);
        c.remove(id, "Contents");
    }),
    ("link-not-in-structure", |c| {
        let id = annotation_of(c, 0);
        c.remove(id, "StructParent");
    }),
    ("link-hidden", |c| {
        let id = annotation_of(c, 0);
        c.remove(id, "StructParent");
        c.remove(id, "Contents");
        c.set(id, "F", 2);
    }),
    ("link-off-page", |c| {
        let id = annotation_of(c, 0);
        c.remove(id, "StructParent");
        c.remove(id, "Contents");
        let off = [400, 400, 420, 420].map(Object::Integer).to_vec();
        c.set(id, "Rect", Object::Array(off));
    }),
    ("link-in-paragraph", |c| {
        let id = c.first("Link");
        c.set(id, "S", name("Span"));
    }),
    ("link-to-page", |c| {
        let (id, page) = (annotation_of(c, 1), c.page(0));
        c.remove(id, "A");
        let target = Object::Array(vec![Object::Reference(page), name("Fit")]);
        c.set(id, "Dest", target);
    }),
    ("text-annotation", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("a"))]));
    }),
    ("text-annotation-bare", |c| {
        c.annotation("Text", None, Dictionary::new());
    }),
    ("text-annotation-in-span", |c| {
        c.annotation("Text", Some("Span"), dict([("Contents", text("a"))]));
    }),
    ("text-annotation-alt", |c| {
        c.annotation("Text", Some("Annot"), Dictionary::new());
        let id = *c.all("Annot").last().unwrap();
        c.set(id, "Alt", text("a"));
    }),
    ("annotation-described-twice", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("a"))]));
        let id = *c.all("Annot").last().unwrap();
        c.set(id, "Alt", text("b"));
    }),
    ("annotation-without-language", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("a"))]));
        let id = c.catalog();
        c.remove(id, "Lang");
    }),
    ("popup", |c| {
        c.annotation("Popup", None, Dictionary::new());
    }),
    ("popup-tagged", |c| {
        c.annotation("Popup", Some("Annot"), dict([("Contents", text("a"))]));
    }),
    ("printer-mark", |c| {
        c.annotation("PrinterMark", None, dict([("Contents", text("a"))]));
    }),
    ("printer-mark-tagged", |c| {
        c.annotation(
            "PrinterMark",
            Some("Annot"),
            dict([("Contents", text("a"))]),
        );
    }),
    ("trap-net", |c| {
        c.annotation("TrapNet", Some("Annot"), dict([("Contents", text("a"))]));
    }),
    ("sound-and-movie", |c| {
        c.annotation("Sound", Some("Annot"), dict([("Contents", text("a"))]));
        c.annotation("Movie", Some("Annot"), dict([("Contents", text("a"))]));
    }),
    ("widget", |c| {
        widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
    }),
    ("widget-bare", |c| {
        widget(c, None, Dictionary::new());
    }),
    ("widget-without-description", |c| {
        widget(c, Some("Form"), Dictionary::new());
    }),
    ("widget-alt", |c| {
        widget(c, Some("Form"), Dictionary::new());
        let id = c.first("Form");
        c.set(id, "Alt", text("Name"));
    }),
    ("widget-in-span", |c| {
        widget(
            c,
            Some("Span"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
    }),
    ("widget-parent-description", |c| {
        let id = widget(c, Some("Form"), dict([("Contents", text("Name"))]));
        c.remove(id, "FT");
        c.remove(id, "T");
        let field = c.document.add_object(dict([
            ("FT", name("Tx")),
            ("T", text("name")),
            ("TU", text("Name")),
            ("Kids", Object::Array(vec![Object::Reference(id)])),
        ]));
        c.set(id, "Parent", Object::Reference(field));
    }),
    ("widget-without-language", |c| {
        widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        let id = c.catalog();
        c.remove(id, "Lang");
    }),
    ("form-element-empty", |c| {
        let parent = c.first("P");
        c.tag(parent, "Form");
    }),
    ("form-element-with-role", |c| {
        let parent = c.first("P");
        let id = c.tag(parent, "Form");
        c.attributes(id, "PrintField", [("Role", name("cb"))]);
    }),
    ("form-element-with-label", |c| {
        widget(c, Some("Form"), dict([("TU", text("Name"))]));
        let id = c.first("Form");
        c.tag(id, "Lbl");
    }),
    ("form-element-two-widgets", |c| {
        let entries = || dict([("TU", text("Name")), ("Contents", text("Name"))]);
        widget(c, Some("Form"), entries());
        let second = widget(c, None, entries());
        let id = c.first("Form");
        c.point(second, "StructParent", Object::Reference(id));
        let first = c
            .document
            .get_dictionary(id)
            .unwrap()
            .get(b"K")
            .unwrap()
            .clone();
        let page = c.page(0);
        let other = dict([
            ("Type", name("OBJR")),
            ("Obj", Object::Reference(second)),
            ("Pg", Object::Reference(page)),
        ]);
        c.set(id, "K", Object::Array(vec![first, other.into()]));
    }),
    ("media-clip", |c| {
        let clip = dict([
            ("Type", name("MediaClip")),
            ("S", name("MCD")),
            ("D", text("a.mp4")),
        ]);
        let rendition = dict([("S", name("MR")), ("C", clip.into())]);
        let action = dict([
            ("S", name("Rendition")),
            ("OP", Object::Integer(0)),
            ("R", rendition.into()),
        ]);
        let entries = dict([("Contents", text("a")), ("A", action.into())]);
        c.annotation("Screen", Some("Annot"), entries);
    }),
    // Grouping that stands between.
    ("list-through-part", |c| {
        let id = c.first("L");
        let inner = c.tag(id, "Part");
        c.tag(inner, "LI");
    }),
    ("list-through-private", |c| {
        let id = c.first("L");
        let inner = c.tag(id, "Private");
        c.remove(inner, "NS");
        c.tag(inner, "LI");
    }),
    ("list-through-section", |c| {
        let id = c.first("L");
        let inner = c.tag(id, "Sect");
        c.tag(inner, "LI");
    }),
    ("list-through-two", |c| {
        let id = c.first("L");
        let inner = c.tag(id, "NonStruct");
        let inner = c.tag(inner, "Div");
        c.tag(inner, "LI");
    }),
    ("list-through-to-paragraph", |c| {
        let id = c.first("L");
        let inner = c.tag(id, "NonStruct");
        c.tag(inner, "P");
    }),
    ("table-through-nonstruct", |c| {
        let table = c.first("Table");
        let body = c.first("TBody");
        c.detach(body);
        let inner = c.tag(table, "NonStruct");
        c.set(body, "P", Object::Reference(inner));
        c.adopt(inner, body);
    }),
    ("table-wrong-through-nonstruct", |c| {
        let table = c.first("Table");
        let body = c.first("TBody");
        let cell = c.first("TD");
        c.detach(cell);
        c.detach(body);
        let inner = c.tag(table, "NonStruct");
        c.set(body, "P", Object::Reference(inner));
        c.adopt(inner, body);
    }),
    ("headings-through-div", |c| {
        let id = c.first("Document");
        let inner = c.tag(id, "Div");
        c.tag(inner, "H");
        c.tag(id, "H");
    }),
    ("widget-through-nonstruct", |c| {
        widget(
            c,
            Some("NonStruct"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        let id = c.first("P");
        c.set(id, "S", name("Form"));
    }),
    // Scopes that lead nowhere.
    ("scope-misses-cells", |c| {
        let heads = c.all("TH");
        for id in &heads[..3] {
            c.attributes(*id, "Table", [("Scope", name("Row"))]);
        }
        for id in &heads[3..] {
            c.set(*id, "S", name("TD"));
            c.remove(*id, "A");
        }
    }),
    ("scope-misses-one-column", |c| {
        let heads = c.all("TH");
        c.set(heads[2], "S", name("TD"));
        for id in &heads[3..] {
            c.set(*id, "S", name("TD"));
            c.remove(*id, "A");
        }
    }),
    ("scope-below", |c| {
        // Headers of columns in the last row, none beside the cells.
        let heads = c.all("TH");
        let cells = c.all("TD");
        for id in &heads {
            c.set(*id, "S", name("TD"));
            c.remove(*id, "A");
        }
        for id in [cells[2], cells[3], heads[4]] {
            c.set(id, "S", name("TH"));
            c.attributes(id, "Table", [("Scope", name("Column"))]);
        }
    }),
    ("scope-both", |c| {
        for id in c.all("TH") {
            c.attributes(id, "Table", [("Scope", name("Both"))]);
        }
    }),
    ("scope-unknown-value", |c| {
        for id in c.all("TH") {
            c.attributes(id, "Table", [("Scope", name("Col"))]);
        }
    }),
    ("header-in-the-middle", |c| {
        // Only one header, without a scope, amid the others.
        let id = c.all("TD")[0];
        for id in c.all("TH") {
            c.set(id, "S", name("TD"));
            c.remove(id, "A");
        }
        c.set(id, "S", name("TH"));
    }),
    ("header-added-in-the-middle", |c| {
        let id = c.all("TD")[0];
        c.set(id, "S", name("TH"));
    }),
    ("header-at-the-end", |c| {
        let id = c.all("TD")[3];
        for id in c.all("TH") {
            c.set(id, "S", name("TD"));
            c.remove(id, "A");
        }
        c.set(id, "S", name("TH"));
    }),
    ("header-row-below", |c| {
        // The last row holds the headers.
        for id in c.all("TH") {
            c.set(id, "S", name("TD"));
            c.remove(id, "A");
        }
        let row = c.all("TR")[2];
        let ids: Vec<ObjectId> = c
            .document
            .get_dictionary(row)
            .unwrap()
            .get(b"K")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_reference().unwrap())
            .collect();
        for id in ids {
            c.set(id, "S", name("TH"));
        }
    }),
    ("header-in-corner", |c| {
        // Only one header, without a scope, in the first row and column.
        for id in c.all("TH") {
            c.set(id, "S", name("TD"));
            c.remove(id, "A");
        }
        let id = c.all("TD")[0];
        c.set(id, "S", name("TH"));
    }),
    ("headers-unknown-without-scope", |c| {
        for id in c.all("TH") {
            c.remove(id, "A");
        }
        let id = c.first("TD");
        c.attributes(
            id,
            "Table",
            [("Headers", Object::Array(vec![text("none")]))],
        );
    }),
    ("headers-unknown-alone", |c| {
        for id in c.all("TH") {
            c.remove(id, "A");
        }
        let head = c.first("TH");
        c.set(head, "ID", text("h"));
        for (at, id) in c.all("TD").into_iter().enumerate() {
            let named = text(if at == 0 { "none" } else { "h" });
            c.attributes(id, "Table", [("Headers", Object::Array(vec![named]))]);
        }
    }),
    ("headers-name-data-cell", |c| {
        for id in c.all("TH") {
            c.remove(id, "A");
        }
        let cells = c.all("TD");
        c.set(cells[0], "ID", text("h"));
        for id in cells {
            c.attributes(id, "Table", [("Headers", Object::Array(vec![text("h")]))]);
        }
    }),
    ("rows-uneven-at-end", |c| {
        let id = c.all("TD")[3];
        c.detach(id);
        let id = c.all("TD")[2];
        c.attributes(id, "Table", [("RowSpan", Object::Integer(4))]);
    }),
    // Languages around annotations.
    ("link-own-language", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
        let id = c.first("Link");
        c.set(id, "Lang", text("en"));
    }),
    ("link-annotation-language", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
        let id = annotation_of(c, 0);
        c.set(id, "Lang", text("en"));
    }),
    ("link-paragraph-language", |c| {
        let id = c.catalog();
        c.remove(id, "Lang");
        let id = c.first("P");
        c.set(id, "Lang", text("en"));
    }),
    ("cid-set-exact", |c| {
        let descriptor = c.descriptor();
        let set = c.stream(Dictionary::new(), &[0xFF, 0xF8]);
        c.set(descriptor, "CIDSet", set);
    }),
    ("label-with-content", |c| {
        widget(c, Some("Form"), dict([("TU", text("Name"))]));
        let id = c.first("Form");
        let label = c.tag(id, "Lbl");
        c.set(label, "K", 900);
    }),
    // What veraPDF tests beyond the clauses above (PDF/UA-2), and fonts in
    // patterns, glyphs, Type 1 programs and predefined CMaps.
    ("private-use-bookmark", |c| {
        let id = bookmark(c);
        c.set(id, "Title", pdfc_ops::text::text_object("a\u{E001}"));
    }),
    ("private-use-contents", |c| {
        let id = c.annotation("Text", Some("Annot"), Dictionary::new());
        c.set(id, "Contents", pdfc_ops::text::text_object("a\u{E001}"));
    }),
    ("private-use-span", |c| {
        c.content(0, |ops| {
            ops.replacen("/P <</MCID", "/P <</ActualText <FEFFE001> /MCID", 1)
        });
    }),
    ("flag-invisible", |c| {
        let id = c.annotation("Text", Some("Annot"), dict([("Contents", text("abc"))]));
        c.set(id, "F", 1);
    }),
    ("flag-invisible-artifact", |c| {
        let id = c.annotation("Text", None, dict([("Contents", text("abc"))]));
        c.set(id, "F", 1);
    }),
    ("flag-no-view", |c| {
        let id = c.annotation("Text", Some("Annot"), dict([("Contents", text("abc"))]));
        c.set(id, "F", 32);
    }),
    ("flag-no-view-toggled", |c| {
        let id = c.annotation("Text", Some("Annot"), dict([("Contents", text("abc"))]));
        c.set(id, "F", 288);
    }),
    ("rich-contents-same", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("abc")), ("RC", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>abc</p></body>"))]));
    }),
    ("rich-contents-differs", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("abc")), ("RC", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>abd</p></body>"))]));
    }),
    ("rich-contents-spaces", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("abc")), ("RC", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p> abc </p></body>"))]));
    }),
    ("rich-contents-nested", |c| {
        c.annotation("Text", Some("Annot"), dict([("Contents", text("abc")), ("RC", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>a<b>b</b>c</p></body>"))]));
    }),
    ("rich-contents-alone", |c| {
        c.annotation("Text", Some("Annot"), dict([("RC", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>abc</p></body>"))]));
    }),
    ("rich-contents-stream-same", |c| {
        let rc = c.stream(Dictionary::new(), b"<body><p>abc</p></body>");
        c.annotation(
            "Text",
            Some("Annot"),
            dict([("Contents", text("abc")), ("RC", rc)]),
        );
    }),
    ("stamp-bare", |c| {
        c.annotation("Stamp", Some("Annot"), Dictionary::new());
    }),
    ("stamp-named", |c| {
        c.annotation("Stamp", Some("Annot"), dict([("Name", name("Approved"))]));
    }),
    ("ink-bare", |c| {
        c.annotation("Ink", Some("Annot"), Dictionary::new());
    }),
    ("ink-bare-artifact", |c| {
        c.annotation("Ink", None, Dictionary::new());
    }),
    ("ink-described", |c| {
        c.annotation("Ink", Some("Annot"), dict([("Contents", text("abc"))]));
    }),
    ("screen-bare", |c| {
        c.annotation("Screen", Some("Annot"), Dictionary::new());
    }),
    ("3d-bare", |c| {
        c.annotation("3D", Some("Annot"), Dictionary::new());
    }),
    ("richmedia-bare", |c| {
        c.annotation("RichMedia", Some("Annot"), Dictionary::new());
    }),
    ("watermark-in-span", |c| {
        c.annotation("Watermark", Some("Span"), dict([("Contents", text("abc"))]));
    }),
    ("watermark-described", |c| {
        c.annotation(
            "Watermark",
            Some("Annot"),
            dict([("Contents", text("abc"))]),
        );
    }),
    ("attachment-related", |c| {
        c.annotation(
            "FileAttachment",
            Some("Annot"),
            dict([
                ("Contents", text("abc")),
                (
                    "FS",
                    Object::Dictionary(dict([
                        ("Type", name("Filespec")),
                        ("F", text("a.b")),
                        ("UF", text("a.b")),
                        ("AFRelationship", name("Data")),
                    ])),
                ),
            ]),
        );
    }),
    ("attachment-unrelated", |c| {
        c.annotation(
            "FileAttachment",
            Some("Annot"),
            dict([
                ("Contents", text("abc")),
                (
                    "FS",
                    Object::Dictionary(dict([
                        ("Type", name("Filespec")),
                        ("F", text("a.b")),
                        ("UF", text("a.b")),
                    ])),
                ),
            ]),
        );
    }),
    ("attachment-plain-name", |c| {
        c.annotation(
            "FileAttachment",
            Some("Annot"),
            dict([("Contents", text("abc")), ("FS", text("a.b"))]),
        );
    }),
    ("attachment-without-file", |c| {
        c.annotation(
            "FileAttachment",
            Some("Annot"),
            dict([("Contents", text("abc"))]),
        );
    }),
    ("widget-empty", |c| {
        let id = widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(
            id,
            "Rect",
            Object::Array([10, 10, 10, 10].map(Object::Integer).to_vec()),
        );
    }),
    ("widget-empty-artifact", |c| {
        let id = widget(
            c,
            None,
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(
            id,
            "Rect",
            Object::Array([10, 10, 10, 10].map(Object::Integer).to_vec()),
        );
    }),
    ("widget-thin", |c| {
        let id = widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(
            id,
            "Rect",
            Object::Array([10, 10, 10, 30].map(Object::Integer).to_vec()),
        );
    }),
    ("widget-actions", |c| {
        let id = widget(c, Some("Form"), dict([("TU", text("Name"))]));
        let label = c.first("Form");
        let label = c.tag(label, "Lbl");
        c.set(label, "K", 900);
        c.set(id, "AA", Dictionary::new());
    }),
    ("widget-actions-described", |c| {
        let id = widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(id, "AA", Dictionary::new());
    }),
    ("rich-value-same", |c| {
        let id = widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(id, "V", text("abc"));
        c.set(id, "RV", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>abc</p></body>"));
    }),
    ("rich-value-differs", |c| {
        let id = widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(id, "V", text("abc"));
        c.set(id, "RV", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>abd</p></body>"));
    }),
    ("rich-value-alone", |c| {
        let id = widget(
            c,
            Some("Form"),
            dict([("TU", text("Name")), ("Contents", text("Name"))]),
        );
        c.set(id, "RV", text("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>abc</p></body>"));
    }),
    ("link-element-same-targets", |c| {
        second_link(
            c,
            Object::Dictionary(dict([
                ("S", name("URI")),
                ("URI", text("https://example.com/")),
            ])),
        );
    }),
    ("link-element-other-targets", |c| {
        second_link(
            c,
            Object::Dictionary(dict([
                ("S", name("URI")),
                ("URI", text("https://example.com/b")),
            ])),
        );
    }),
    ("standard-type-mapped-away", |c| {
        let root = c.root();
        c.set(root, "RoleMap", dict([("P", name("Foo"))]));
        let id = c.first("Document");
        let id = c.tag(id, "P");
        c.remove(id, "NS");
    }),
    ("pattern-in-type-3", |c| {
        let font = type_3(c, b"9 0 d0 /Pattern cs /P1 scn 0 0 9 9 re f");
        let pattern = tiling(c, b"BT /F1 9 Tf <0000> Tj ET");
        let font = font.as_reference().unwrap();
        c.set(
            font,
            "Resources",
            dict([("Pattern", Object::Dictionary(dict([("P1", pattern)])))]),
        );
    }),
    ("type-3-glyph-text", |c| {
        let (inner, _) = c.fonts();
        let font = type_3(c, b"9 0 d0 BT /F1 9 Tf <0000> Tj ET");
        let font = font.as_reference().unwrap();
        c.set(
            font,
            "Resources",
            dict([(
                "Font",
                Object::Dictionary(dict([("F1", Object::Reference(inner))])),
            )]),
        );
    }),
    ("private-use-span-alt", |c| {
        c.content(0, |ops| {
            ops.replacen("/P <</MCID", "/P <</Alt <FEFFE001> /MCID", 1)
        });
    }),
    ("rich-contents-entity", |c| {
        c.annotation(
            "Text",
            Some("Annot"),
            dict([
                ("Contents", text("a&b")),
                ("RC", text("<body><p>a&amp;b</p></body>")),
            ]),
        );
    }),
    ("rich-contents-broken", |c| {
        c.annotation(
            "Text",
            Some("Annot"),
            dict([
                ("Contents", text("abc")),
                ("RC", text("<body><p>abc</body>")),
            ]),
        );
    }),
    ("rich-value-choice", |c| {
        let id = widget(c, Some("Form"), dict([("Contents", text("abc"))]));
        c.set(id, "FT", name("Ch"));
        c.set(id, "V", text("abc"));
        c.set(id, "RV", text("<body><p>abd</p></body>"));
    }),
    ("link-element-destination", |c| {
        let d = {
            let page = c.page(0);
            let first = c.first("H1");
            let _ = page;
            Object::Array(vec![Object::Reference(first), name("Fit")])
        };
        second_link_direct(c, "Dest", d);
    }),
    ("link-element-two-destinations", |c| {
        let d = Object::Array(vec![Object::Reference(c.first("H1")), name("Fit")]);
        let e = Object::Array(vec![Object::Reference(c.first("H2")), name("Fit")]);
        second_link_direct(c, "Dest", d);
        second_link_direct(c, "Dest", e);
    }),
    ("link-element-two-jumps", |c| {
        let d = c.first("H1");
        let e = c.first("H2");
        for id in [d, e] {
            let sd = Object::Array(vec![Object::Reference(id), name("Fit")]);
            second_link_direct(
                c,
                "A",
                Object::Dictionary(dict([("S", name("GoTo")), ("SD", sd)])),
            );
        }
    }),
    ("namespace-chain", |c| {
        custom(c, "P", 2);
    }),
    ("namespace-without-roles", |c| {
        custom(c, "", 0);
    }),
    ("pattern-text", |c| {
        pattern(c, b"BT /F1 9 Tf <0000> Tj ET");
    }),
    ("pattern-paint", |c| {
        pattern(c, b"0 0 5 5 re f");
    }),
    ("grouping-link-object", |c| {
        c.annotation("Link", Some("Link"), dict([("Contents", text("abc"))]));
        let id = *c.all("Link").last().unwrap();
        c.tag(id, "P");
    }),
    ("grouping-link-division-span", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        let k = c.tag(id, "Div");
        c.tag(k, "Span");
    }),
    ("grouping-link-captions", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "Caption");
        c.tag(id, "Caption");
        c.tag(id, "P");
    }),
    ("grouping-link-caption-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "Caption");
        c.adopt_content(id);
    }),
    ("grouping-note-captions", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "FENote");
        c.tag(id, "Caption");
        c.tag(id, "Caption");
        c.tag(id, "P");
    }),
    ("grouping-form-table-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Form");
        let k = c.tag(id, "Table");
        c.set(k, "Alt", text("abc"));
        c.adopt_content(id);
    }),
    ("grouping-form-list-object", |c| {
        widget(c, Some("Form"), dict([("Contents", text("abc"))]));
        let id = c.first("Form");
        let k = c.tag(id, "L");
        c.set(k, "Alt", text("abc"));
    }),
    ("grouping-annot", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Annot");
        c.tag(id, "P");
    }),
    ("grouping-annot-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Annot");
        c.tag(id, "P");
        c.adopt_content(id);
    }),
    ("grouping-link", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
    }),
    ("grouping-link-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        c.adopt_content(id);
    }),
    ("grouping-reference", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Reference");
        c.tag(id, "P");
    }),
    ("grouping-reference-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Reference");
        c.tag(id, "P");
        c.adopt_content(id);
    }),
    ("grouping-fenote", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "FENote");
        c.tag(id, "DocumentFragment");
    }),
    ("grouping-fenote-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "FENote");
        c.tag(id, "DocumentFragment");
        c.adopt_content(id);
    }),
    ("grouping-caption", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Caption");
        c.tag(id, "DocumentFragment");
    }),
    ("grouping-caption-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Caption");
        c.tag(id, "DocumentFragment");
        c.adopt_content(id);
    }),
    ("grouping-code", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Code");
        c.tag(id, "DocumentFragment");
    }),
    ("grouping-code-text", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Code");
        c.tag(id, "DocumentFragment");
        c.adopt_content(id);
    }),
    ("grouping-figure-sub", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Sect");
        let id = c.tag(id, "Figure");
        c.tag(id, "Sub");
    }),
    ("grouping-link-beside-span", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        let k = c.tag(id, "Span");
        seven(c, k, "Span");
    }),
    ("grouping-link-beside-lbl", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        let k = c.tag(id, "Lbl");
        seven(c, k, "Lbl");
    }),
    ("grouping-link-beside-ruby", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        let k = c.tag(id, "Ruby");
        seven(c, k, "Ruby");
    }),
    ("grouping-link-beside-div", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        let k = c.tag(id, "Div");
        seven(c, k, "Div");
    }),
    ("grouping-link-beside-link", |c| {
        let id = c.first("Document");
        let id = c.tag(id, "Link");
        c.tag(id, "P");
        let k = c.tag(id, "Link");
        seven(c, k, "Link");
    }),
    ("type-1", |c| {
        type_1(c, |_, _| {});
    }),
    ("type-1-hex", |c| {
        type_1(c, |_, font| font.hex = true);
    }),
    ("type-1-width", |c| {
        type_1(c, |c, font| {
            c.set(font.id, "Widths", Object::Array(vec![Object::Integer(777)]));
        });
    }),
    ("type-1-own-encoding", |c| {
        type_1(c, |c, font| {
            font.encoding =
                "256 array 0 1 255 {1 index exch /.notdef put} for\ndup 65 /A put readonly def";
            c.remove(font.id, "Encoding");
        });
    }),
    ("type-1-own-encoding-other", |c| {
        type_1(c, |c, font| {
            font.encoding =
                "256 array 0 1 255 {1 index exch /.notdef put} for\ndup 66 /A put readonly def";
            c.remove(font.id, "Encoding");
        });
    }),
    ("type-1-glyph-missing", |c| {
        type_1(c, |_, font| font.glyph = "B");
    }),
    ("type-1-charset-right", |c| {
        type_1(c, |c, font| {
            let descriptor = c
                .document
                .get_dictionary(font.id)
                .unwrap()
                .get(b"FontDescriptor")
                .unwrap()
                .as_reference()
                .unwrap();
            c.set(font.id, "BaseFont", name("ABCDEF+T"));
            c.set(descriptor, "FontName", name("ABCDEF+T"));
            c.set(descriptor, "CharSet", text("/A"));
        });
    }),
    ("type-1-charset-short", |c| {
        type_1(c, |c, font| {
            let descriptor = c
                .document
                .get_dictionary(font.id)
                .unwrap()
                .get(b"FontDescriptor")
                .unwrap()
                .as_reference()
                .unwrap();
            c.set(font.id, "BaseFont", name("ABCDEF+T"));
            c.set(descriptor, "FontName", name("ABCDEF+T"));
            c.set(descriptor, "CharSet", text("/.notdef"));
        });
    }),
    ("type-1-charset-extra", |c| {
        type_1(c, |c, font| {
            let descriptor = c
                .document
                .get_dictionary(font.id)
                .unwrap()
                .get(b"FontDescriptor")
                .unwrap()
                .as_reference()
                .unwrap();
            c.set(font.id, "BaseFont", name("ABCDEF+T"));
            c.set(descriptor, "FontName", name("ABCDEF+T"));
            c.set(descriptor, "CharSet", text("/A/B"));
        });
    }),
    ("type-1-charset-other", |c| {
        type_1(c, |c, font| {
            let descriptor = c
                .document
                .get_dictionary(font.id)
                .unwrap()
                .get(b"FontDescriptor")
                .unwrap()
                .as_reference()
                .unwrap();
            c.set(font.id, "BaseFont", name("ABCDEF+T"));
            c.set(descriptor, "FontName", name("ABCDEF+T"));
            c.set(descriptor, "CharSet", text("/B"));
        });
    }),
    ("predefined-cmap-sjis", |c| {
        predefined_cmap(c, "90ms-RKSJ-H", "Japan1", "<889F>");
    }),
    ("predefined-cmap-sjis-vertical", |c| {
        predefined_cmap(c, "90ms-RKSJ-V", "Japan1", "<889F>");
    }),
    ("predefined-cmap-gb", |c| {
        predefined_cmap(c, "GB-EUC-H", "GB1", "<B0A1>");
    }),
    ("predefined-cmap-mixed", |c| {
        predefined_cmap(c, "90ms-RKSJ-H", "Japan1", "<41889F42>");
    }),
    ("predefined-cmap-beyond", |c| {
        predefined_cmap(c, "90ms-RKSJ-H", "Japan1", "<FF>");
    }),
    ("predefined-cmap-unassigned", |c| {
        predefined_cmap(c, "90ms-RKSJ-H", "Japan1", "<84BF>");
    }),
    ("predefined-cmap-no-table", |c| {
        predefined_cmap(c, "GBpc-EUC-H", "GB1", "<B0A1>");
    }),
    // Containment (PDF/UA-2).
    ("paragraph-in-paragraph", |c| {
        let id = c.first("P");
        c.tag(id, "P");
    }),
    ("title-and-aside", |c| {
        let id = c.first("Document");
        c.tag(id, "Title");
        let aside = c.tag(id, "Aside");
        c.tag(aside, "P");
        c.tag(aside, "Span");
    }),
    ("strong-in-document", |c| {
        let id = c.first("Document");
        c.tag(id, "Strong");
    }),
    ("ruby", |c| {
        let id = c.first("P");
        let ruby = c.tag(id, "Ruby");
        c.tag(ruby, "RB");
        c.tag(ruby, "RT");
    }),
    ("ruby-incomplete", |c| {
        let id = c.first("P");
        let ruby = c.tag(id, "Ruby");
        c.tag(ruby, "RB");
    }),
    ("warichu", |c| {
        let id = c.first("P");
        let warichu = c.tag(id, "Warichu");
        for kind in ["WP", "WT", "WP"] {
            c.tag(warichu, kind);
        }
    }),
    ("warichu-incomplete", |c| {
        let id = c.first("P");
        let warichu = c.tag(id, "Warichu");
        c.tag(warichu, "WT");
    }),
];

/// Uses the PDF 1.7 namespace for types that PDF 2.0 leaves out.
/// A quote, with a role map for standard types.
fn standard_mapped(c: &mut Case, pairs: &[(&'static str, &'static str)]) {
    let parent = c.first("Document");
    let id = c.tag(parent, "Quote");
    c.remove(id, "NS");
    let root = c.root();
    let map: Dictionary<'static> = pairs.iter().map(|&(from, to)| (from, name(to))).collect();
    c.set(root, "RoleMap", map);
}

fn seven(c: &mut Case, id: ObjectId, kind: &str) {
    if matches!(
        kind,
        "NonStruct" | "BibEntry" | "Quote" | "Reference" | "Note" | "Code"
    ) {
        c.remove(id, "NS");
    }
}

fn custom(c: &mut Case, to: &str, how: u8) {
    let top = c.first("Document");
    let modern = c.document.get_dictionary(top).unwrap().get(b"NS").cloned();
    let mut space = dict([("Type", name("Namespace")), ("NS", text("http://a.b/"))]);
    let mut roles = Dictionary::new();
    if !to.is_empty() {
        let target = match (how, modern) {
            (0, Ok(modern)) => Object::Array(vec![name(to), modern]),
            _ => name(to),
        };
        roles.set("Foo", target);
        space.set("RoleMapNS", roles);
    }
    let space = c.document.add_object(space);
    let space = if how == 2 {
        let outer = Dictionary::from_iter([(
            "Foo",
            Object::Array(vec![name("Foo"), Object::Reference(space)]),
        )]);
        c.document.add_object(dict([
            ("Type", name("Namespace")),
            ("NS", text("http://c.d/")),
            ("RoleMapNS", Object::Dictionary(outer)),
        ]))
    } else {
        space
    };
    let element = c.tag(top, "Foo");
    c.set(element, "NS", space);
}

/// Fills a square with a tiling pattern that draws `ops`.
fn pattern(c: &mut Case, ops: &[u8]) {
    let pattern = tiling(c, ops);
    c.resource(0, "Pattern", "P1", pattern);
    c.content(0, |ops| {
        format!("{ops}\n/Artifact BMC /Pattern cs /P1 scn 0 0 20 20 re f EMC\n")
    });
}

/// A tiling pattern with the font of the document as `F1`.
fn tiling(c: &mut Case, ops: &[u8]) -> Object<'static> {
    let (font, _) = c.fonts();
    let square = || Object::Array([0, 0, 9, 9].map(Object::Integer).to_vec());
    let fonts = Dictionary::from_iter([("F1", Object::Reference(font))]);
    let resources = Dictionary::from_iter([("Font", fonts)]);
    c.stream(
        dict([
            ("Type", name("Pattern")),
            ("PatternType", Object::Integer(1)),
            ("PaintType", Object::Integer(1)),
            ("TilingType", Object::Integer(1)),
            ("BBox", square()),
            ("XStep", Object::Integer(9)),
            ("YStep", Object::Integer(9)),
            ("Resources", Object::Dictionary(resources)),
        ]),
        ops,
    )
}

fn second_link_direct(c: &mut Case, key: &str, action: Object<'static>) {
    let id = c.annotation("Link", None, dict([("Contents", text("abc"))]));
    c.set(id, key, action);
    let element = c.first("Link");
    let page = c.page(0);
    c.point(id, "StructParent", Object::Reference(element));
    let kid = dict([
        ("Type", name("OBJR")),
        ("Obj", Object::Reference(id)),
        ("Pg", Object::Reference(page)),
    ]);
    let element = c.document.get_dictionary_mut(element).unwrap();
    let mut kids = match element.remove(b"K") {
        Some(Object::Array(kids)) => kids,
        Some(one) => vec![one],
        None => Vec::new(),
    };
    kids.push(Object::Dictionary(kid));
    element.set("K", Object::Array(kids));
}

/// The first bookmark.
fn bookmark(c: &Case) -> ObjectId {
    let catalog = c.document.catalog().unwrap();
    let outline = catalog.get_deref(b"Outlines", &c.document).unwrap();
    let first = outline.as_dict().unwrap().get(b"First").unwrap();
    first.as_reference().unwrap()
}

/// Declares an optional content group with this name.
fn layer(c: &mut Case, name_of: Object<'static>) {
    let group = c.document.add_object(Dictionary::from_iter([
        ("Type", name("OCG")),
        ("Name", name_of),
    ]));
    let groups = Object::Array(vec![Object::Reference(group)]);
    let config = dict([("Name", text("abc")), ("Order", groups.clone())]);
    let catalog = c.catalog();
    let entries = dict([("OCGs", groups), ("D", Object::Dictionary(config))]);
    c.set(catalog, "OCProperties", entries);
}

/// Puts a second link annotation into the first Link element.
fn second_link(c: &mut Case, action: Object<'static>) {
    let id = c.annotation("Link", None, dict([("Contents", text("abc"))]));
    c.set(id, "A", action);
    let element = c.first("Link");
    let page = c.page(0);
    c.point(id, "StructParent", Object::Reference(element));
    let kid = c.document.add_object(dict([
        ("Type", name("OBJR")),
        ("Obj", Object::Reference(id)),
        ("Pg", Object::Reference(page)),
    ]));
    c.adopt(element, kid);
}

fn annotation_of(c: &Case, page: usize) -> ObjectId {
    c.document
        .get_dictionary(c.page(page))
        .unwrap()
        .get_deref(b"Annots", &c.document)
        .unwrap()
        .as_array()
        .unwrap()[0]
        .as_reference()
        .unwrap()
}

fn widget(c: &mut Case, kind: Option<&str>, mut entries: Dictionary<'static>) -> ObjectId {
    entries.set("FT", name("Tx"));
    entries.set("T", text("name"));
    let id = c.annotation("Widget", kind, entries);
    let catalog = c.catalog();
    let mut fields = c
        .document
        .catalog()
        .unwrap()
        .get(b"AcroForm")
        .and_then(|form| form.as_dict()?.get(b"Fields")?.as_array())
        .cloned()
        .unwrap_or_default();
    fields.push(Object::Reference(id));
    c.set(
        catalog,
        "AcroForm",
        dict([("Fields", Object::Array(fields))]),
    );
    id
}

/// The letters `a` and `b` in a symbol character map.
fn symbol_face() -> Vec<u8> {
    let tables: Vec<_> = font::tables_of(&face())
        .into_iter()
        .map(|(tag, data)| {
            if &tag == b"cmap" {
                (tag, font::cmap(&[('\u{F061}', 1), ('\u{F062}', 2)], true))
            } else {
                (tag, data)
            }
        })
        .collect();
    font::sfnt(0x0001_0000, &tables)
}

/// The metadata with other content in its title.
fn retitle(packet: &str, title: &str) -> String {
    let (before, rest) = packet.split_once("<dc:title>").unwrap();
    let (_, after) = rest.split_once("</dc:title>").unwrap();
    format!("{before}<dc:title>{title}</dc:title>{after}")
}

fn differences(code: i64, glyph: &str) -> Object<'static> {
    let list = Object::Array(vec![Object::Integer(code), name(glyph)]);
    dict([("Differences", list)]).into()
}

/// Shows `codes` with a Type 1 font that is not embedded.
fn unembedded(c: &mut Case, font: &str, encoding: Option<Object<'static>>, codes: &str) {
    let mut entries = dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name(font)),
    ]);
    if let Some(encoding) = encoding {
        entries.set("Encoding", encoding);
    }
    let font = c.document.add_object(entries);
    c.resource(0, "Font", "Plain", Object::Reference(font));
    c.content(0, |content| {
        let show = format!("BT /Plain 8 Tf 200 200 Td ({codes}) Tj ET EMC");
        content.replacen("EMC", &show, 1)
    });
}

/// Shows `ab` with a font of three glyphs in a bare CFF program, each 500
/// wide.
fn compact_font(c: &mut Case, char_set: Option<&str>, encoding: Option<&str>, width: i64) {
    let glyph = || {
        let mut glyph = font::Cs::default();
        glyph
            .args(&[500, 0, 0], font::cs::RMOVETO)
            .args(&[0, 400], font::cs::RLINETO)
            .args(&[300, 0], font::cs::RLINETO)
            .op(font::cs::ENDCHAR);
        glyph.0
    };
    // Standard strings 66 and 67 are `a` and `b`.
    let program = font::cff_table(&[glyph(), glyph(), glyph()], &[66, 67], &[], &[]);
    let file = c.stream(dict([("Subtype", name("Type1C"))]), &program);
    let mut descriptor = dict([
        ("Type", name("FontDescriptor")),
        ("FontName", name("ABCDEF+Compact")),
        ("Flags", Object::Integer(32)),
        (
            "FontBBox",
            Object::Array([0, 0, 500, 500].map(Object::Integer).to_vec()),
        ),
        ("ItalicAngle", Object::Integer(0)),
        ("Ascent", Object::Integer(500)),
        ("Descent", Object::Integer(0)),
        ("CapHeight", Object::Integer(500)),
        ("StemV", Object::Integer(80)),
        ("FontFile3", file),
    ]);
    if let Some(char_set) = char_set {
        descriptor.set("CharSet", text(char_set));
    }
    let descriptor = c.document.add_object(descriptor);
    let mut font = dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("ABCDEF+Compact")),
        ("FirstChar", Object::Integer(97)),
        ("LastChar", Object::Integer(98)),
        (
            "Widths",
            Object::Array(vec![Object::Integer(500), Object::Integer(width)]),
        ),
        ("FontDescriptor", Object::Reference(descriptor)),
    ]);
    if let Some(encoding) = encoding {
        font.set("Encoding", name(encoding));
    }
    let font = c.document.add_object(font);
    c.resource(0, "Font", "Compact", Object::Reference(font));
    c.content(0, |content| {
        content.replacen("EMC", "BT /Compact 8 Tf 200 200 Td (ab) Tj ET EMC", 1)
    });
}

/// Shows `a` with a Type 3 font whose one glyph draws `ops`.
fn type_3(c: &mut Case, ops: &[u8]) -> Object<'static> {
    let glyph = c.stream(Dictionary::new(), ops);
    let glyphs = dict([("a", glyph)]);
    let encoding = dict([(
        "Differences",
        Object::Array(vec![Object::Integer(97), name("a")]),
    )]);
    let square = [0, 0, 9, 9].map(Object::Integer).to_vec();
    let matrix = ["0.1", "0", "0", "0.1", "0", "0"].map(|n| Object::Real(n.parse().unwrap()));
    let font = Object::Reference(c.document.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type3")),
        ("FontBBox", Object::Array(square)),
        ("FontMatrix", Object::Array(matrix.to_vec())),
        ("CharProcs", Object::Dictionary(glyphs)),
        ("Encoding", Object::Dictionary(encoding)),
        ("FirstChar", Object::Integer(97)),
        ("LastChar", Object::Integer(97)),
        ("Widths", Object::Array(vec![Object::Integer(9)])),
    ])));
    c.resource(0, "Font", "Drawn", font.clone());
    c.content(0, |content| {
        content.replacen("EMC", "BT /Drawn 1 Tf 200 200 Td (a) Tj ET EMC", 1)
    });
    font
}

/// A Type 1 font that is about to be written.
struct TypeOne {
    /// The font dictionary.
    id: ObjectId,
    encoding: &'static str,
    /// The name of the one glyph besides `.notdef`.
    glyph: &'static str,
    /// Write the encrypted part as digits.
    hex: bool,
}

fn encrypted(plain: &[u8], mut key: u16) -> Vec<u8> {
    let mut out = Vec::new();
    for &byte in plain {
        let secret = byte ^ (key >> 8) as u8;
        key = key
            .wrapping_add(u16::from(secret))
            .wrapping_mul(52_845)
            .wrapping_add(22_719);
        out.push(secret);
    }
    out
}

/// Shows `A`, 500 wide, with a Type 1 program.
fn type_1(c: &mut Case, change: impl Fn(&mut Case, &mut TypeOne)) {
    let descriptor = c.document.add_object(dict([
        ("Type", name("FontDescriptor")),
        ("FontName", name("T")),
        ("Flags", Object::Integer(32)),
        (
            "FontBBox",
            Object::Array([0, 0, 500, 500].map(Object::Integer).to_vec()),
        ),
        ("ItalicAngle", Object::Integer(0)),
        ("Ascent", Object::Integer(500)),
        ("Descent", Object::Integer(0)),
        ("CapHeight", Object::Integer(500)),
        ("StemV", Object::Integer(80)),
    ]));
    let id = c.document.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("T")),
        ("FirstChar", Object::Integer(65)),
        ("LastChar", Object::Integer(65)),
        ("Widths", Object::Array(vec![Object::Integer(500)])),
        ("Encoding", name("WinAnsiEncoding")),
        ("FontDescriptor", Object::Reference(descriptor)),
    ]));
    let mut font = TypeOne {
        id,
        encoding: "StandardEncoding def",
        glyph: "A",
        hex: false,
    };
    change(c, &mut font);
    let clear = format!(
        "%!PS-AdobeFont-1.0: T 001.000\n11 dict begin\n/FontInfo 1 dict dup begin /version (1) readonly def end readonly def\n/FontName /T def\n/PaintType 0 def\n/FontType 1 def\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding {}\n/FontBBox {{0 0 500 500}} readonly def\ncurrentdict end\ncurrentfile eexec\n",
        font.encoding
    );
    let mut private = b"0000dup /Private 8 dict dup begin\n/RD {string currentfile exch readstring pop} executeonly def\n/ND {noaccess def} executeonly def\n/NP {noaccess put} executeonly def\n/BlueValues [] def\n/MinFeature {16 16} def\n/password 5839 def\n2 index /CharStrings 2 dict dup begin\n".to_vec();
    // `0 500 hsbw`, a square 400 high for the letter, `endchar`.
    let start = [139, 248, 136, 13];
    let square = [139, 22, 239, 7, 239, 6, 39, 7, 9];
    for (glyph, body) in [(".notdef", [].as_slice()), (font.glyph, &square)] {
        let program = [b"0000".as_slice(), &start, body, &[14]].concat();
        let secret = encrypted(&program, 4_330);
        private.extend(format!("/{glyph} {} RD ", secret.len()).bytes());
        private.extend(secret);
        private.extend(b" ND\n");
    }
    private.extend(b"end\nend\nreadonly put\nnoaccess put\ndup /FontName get exch definefont pop\nmark currentfile closefile\n");
    let mut secret = encrypted(&private, 55_665);
    if font.hex {
        secret = secret
            .iter()
            .flat_map(|byte| format!("{byte:02X}").into_bytes())
            .collect();
    }
    let tail = format!("\n{}cleartomark\n", "0".repeat(512));
    let program = [clear.as_bytes(), &secret, tail.as_bytes()].concat();
    let file = c.stream(
        dict([
            ("Length1", Object::Integer(clear.len() as i64)),
            ("Length2", Object::Integer(secret.len() as i64)),
            ("Length3", Object::Integer(tail.len() as i64)),
        ]),
        &program,
    );
    c.set(descriptor, "FontFile", file);
    c.resource(0, "Font", "One", Object::Reference(id));
    c.content(0, |content| {
        content.replacen("EMC", "BT /One 8 Tf 200 200 Td (A) Tj ET EMC", 1)
    });
}

/// Shows codes of a predefined `CMap` with a CID font for `ordering`. Each
/// CID up to 20 000 shows the first letter.
fn predefined_cmap(c: &mut Case, encoding: &str, ordering: &str, codes: &str) {
    let (font, descendant) = c.fonts();
    let mut font = c.document.get_dictionary(font).unwrap().clone();
    let mut descendant = c.document.get_dictionary(descendant).unwrap().clone();
    let info = dict([
        ("Registry", text("Adobe")),
        ("Ordering", text(ordering)),
        ("Supplement", Object::Integer(0)),
    ]);
    descendant.set("CIDSystemInfo", info);
    descendant.remove(b"W");
    descendant.set("DW", Object::Integer(500));
    let mut glyphs = vec![0, 0];
    glyphs.extend([0, 1].repeat(20_000));
    let glyphs = c.stream(Dictionary::new(), &glyphs);
    descendant.set("CIDToGIDMap", glyphs);
    let descendant = c.document.add_object(descendant);
    font.set(
        "DescendantFonts",
        Object::Array(vec![Object::Reference(descendant)]),
    );
    font.remove(b"ToUnicode");
    font.set("Encoding", name(encoding));
    let font = c.document.add_object(font);
    c.resource(0, "Font", "Wide", Object::Reference(font));
    c.content(0, |content| {
        content.replacen(
            "EMC",
            &format!("BT /Wide 8 Tf 200 200 Td {codes} Tj ET EMC"),
            1,
        )
    });
}

/// Every case for `part`, with its name.
pub(crate) fn all(part: UaPart) -> Vec<(&'static str, Vec<u8>)> {
    let bytes = sound(part);
    CHANGES
        .iter()
        .map(|(name, change)| {
            let mut case = Case::new(part, &bytes);
            change(&mut case);
            (*name, case.document.save())
        })
        .chain([("builder-forms", forms(part))])
        .collect()
}

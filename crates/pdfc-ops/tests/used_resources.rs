//! Splitting a document whose pages share lists of resources: a part keeps
//! what its content can name and leaves the rest out.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use common::{Rng, load, mutate};
use pdfc_core::{Document, Object};
use pdfc_ops::split::{PageExtractor, extract_pages};
use pdfc_ops::subset::PageSubsetter;

/// A file written by hand: objects by number. Pages are 10, 11, ...; the
/// pictures that the tests share are 101, 102, ...
struct File(BTreeMap<u32, Vec<u8>>);

impl File {
    /// One page for each of `contents`, which name `resources`.
    fn new(resources: &str, contents: &[&str]) -> Self {
        let mut file = Self(BTreeMap::new());
        let kids = (0..contents.len()).fold(String::new(), |mut kids, page| {
            let _ = write!(kids, "{} 0 R ", 10 + page);
            kids
        });
        file.set(1, "<</Type/Catalog/Pages 2 0 R>>");
        let count = contents.len();
        file.set(
            2,
            &format!("<</Type/Pages/Kids[{kids}]/Count {count}/Resources {resources}>>"),
        );
        for (page, content) in contents.iter().enumerate() {
            let page = page as u32;
            file.page(10 + page, &format!("/Contents {} 0 R", 50 + page));
            file.stream(50 + page, "", content.as_bytes());
        }
        for picture in 1..=9 {
            file.stream(
                100 + picture,
                "/Type/XObject/Subtype/Image/Width 1/Height 1/ColorSpace/DeviceGray/BitsPerComponent 8",
                &[picture as u8],
            );
        }
        file
    }

    fn set(&mut self, id: u32, object: &str) -> &mut Self {
        self.0.insert(id, object.as_bytes().to_vec());
        self
    }

    fn page(&mut self, id: u32, more: &str) -> &mut Self {
        self.set(
            id,
            &format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]{more}>>"),
        )
    }

    fn stream(&mut self, id: u32, dict: &str, content: &[u8]) -> &mut Self {
        let mut object = format!("<<{dict}/Length {}>>stream\n", content.len()).into_bytes();
        object.extend_from_slice(content);
        object.extend_from_slice(b"\nendstream");
        self.0.insert(id, object);
        self
    }

    fn form(&mut self, id: u32, dict: &str, content: &str) -> &mut Self {
        let dict = format!("/Type/XObject/Subtype/Form/BBox[0 0 9 9]{dict}");
        self.stream(id, &dict, content.as_bytes())
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut table = String::new();
        for (id, object) in &self.0 {
            let _ = write!(table, "{id} 1\n{:010} 00000 n \n", out.len());
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            out.extend_from_slice(object);
            out.extend_from_slice(b"\nendobj\n");
        }
        let start = out.len();
        let size = self.0.keys().last().unwrap() + 1;
        let end = format!(
            "xref\n0 1\n0000000000 65535 f \n{table}trailer\n<</Root 1 0 R/Size {size}>>\nstartxref\n{start}\n%%EOF"
        );
        out.extend_from_slice(end.as_bytes());
        out
    }

    /// The pictures in the part that holds `pages`, which both ways to
    /// split agree on.
    fn pictures(&self, pages: &[u32]) -> Vec<u8> {
        let bytes = self.bytes();
        let strict = extract_pages(&bytes, pages).unwrap();
        let pages: Vec<usize> = pages.iter().map(|&page| page as usize).collect();
        let lenient = PageSubsetter::new(&bytes).unwrap().extract(&pages).unwrap();
        let found = pictures(&load(&strict));
        assert_eq!(pictures(&load(&lenient)), found);
        found
    }
}

/// The pictures in `document`, each by its only sample. Checks that no
/// reference leads nowhere and that resources have no empty entries.
fn pictures(document: &Document<'_>) -> Vec<u8> {
    let mut found = BTreeSet::new();
    for object in document.objects.values() {
        if let Object::Stream(stream) = object
            && stream.dict.has(b"Width")
        {
            assert!(found.insert(stream.content[0]), "a picture is there twice");
        }
        let mut pending = vec![object];
        while let Some(node) = pending.pop() {
            match node {
                Object::Reference(id) => assert!(document.objects.contains_key(id)),
                Object::Array(items) => pending.extend(items),
                _ => {
                    if let Ok(dict) = node.as_dict() {
                        for (key, value) in dict.iter() {
                            assert!(!value.is_null(), "/{} null", key.escape_ascii());
                            pending.push(value);
                        }
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

const SHARED: &str = "<</XObject<</A 101 0 R/B 102 0 R/C 103 0 R>>>>";

#[test]
fn each_part_keeps_the_pictures_its_pages_draw() {
    let pages = ["/A Do", "q /B Do Q /A Do", ""];
    let mut file = File::new(SHARED, &pages);
    for _ in 0..3 {
        assert_eq!(file.pictures(&[0]), [1]);
        assert_eq!(file.pictures(&[1]), [1, 2]);
        assert_eq!(file.pictures(&[2]), []);
        assert_eq!(file.pictures(&[0, 2]), [1]);
        assert_eq!(file.pictures(&[1, 0, 1]), [1, 2]);
        // Nothing is left out with every page there.
        assert_eq!(file.pictures(&[0, 1, 2]), [1, 2, 3]);
        // The same again with the dictionaries in objects of their own.
        let kids = "/Kids[10 0 R 11 0 R 12 0 R]/Count 3";
        file.set(2, &format!("<</Type/Pages{kids}/Resources 3 0 R>>"));
        if file.0.contains_key(&3) {
            file.set(3, "<</XObject 4 0 R>>");
            file.set(4, "<</A 101 0 R/B 102 0 R/C 103 0 R>>");
        } else {
            file.set(3, SHARED);
        }
    }
}

#[test]
fn a_merge_keeps_every_resource() {
    let bytes = File::new(SHARED, &["/A Do"]).bytes();
    let merged = pdfc_ops::merge_pdfs(&[&bytes]).unwrap();
    assert_eq!(pictures(&load(&merged)), [1, 2, 3]);
}

#[test]
fn every_kind_of_resource_is_left_out_when_unused() {
    let shared = "<</Font<</F 20 0 R/G 21 0 R>>/ExtGState<</S 22 0 R>>/ColorSpace<</CS 23 0 R>>\
                  /Pattern<</P 24 0 R>>/Shading<</H 25 0 R>>/Properties<</L 26 0 R>>/ProcSet[/PDF]>>";
    let mut file = File::new(shared, &["BT /F 9 Tf ET", ""]);
    for (id, what) in (20..).zip(["F", "G", "S", "CS", "P", "H", "L"]) {
        file.set(id, &format!("<</Mark/{what}/Long(text)>>"));
    }
    let bytes = file.bytes();
    let marks = |page: u32| -> Vec<String> {
        let part = load(&extract_pages(&bytes, &[page]).unwrap());
        let dicts = part
            .objects
            .values()
            .filter_map(|object| object.as_dict().ok());
        dicts
            .filter_map(|dict| dict.get(b"Mark").ok()?.as_name().ok())
            .map(|name| String::from_utf8(name.to_vec()).unwrap())
            .collect()
    };
    assert_eq!(marks(0), ["F"]);
    assert_eq!(marks(1), [""; 0]);
}

#[test]
fn small_resources_stay_up_to_a_limit() {
    let list = (200..240).fold(String::new(), |list, id| format!("{list}/G{id} {id} 0 R"));
    let shared = format!("<</ExtGState<<{list}>>/XObject<</A 101 0 R/G200 102 0 R>>>>");
    let mut file = File::new(&shared, &["/A Do", "/G239 gs"]);
    for id in 200..240 {
        file.set(id, "<</LW 1>>");
    }
    for (page, pictures, widths) in [(0, vec![1], 32), (1, vec![], 33)] {
        // A picture doesn't stay because something small has its name.
        assert_eq!(file.pictures(&[page]), pictures);
        let part = load(&extract_pages(&file.bytes(), &[page]).unwrap());
        let dicts = part
            .objects
            .values()
            .filter_map(|object| object.as_dict().ok());
        assert_eq!(dicts.filter(|dict| dict.has(b"LW")).count(), widths);
    }
}

#[test]
fn content_inside_content_counts() {
    // A form without resources uses those of the page, and one drawn in it
    // does too. A form with a list of its own gives up what it doesn't use.
    let shared = "<</XObject<</X 20 0 R/A 101 0 R/B 102 0 R/C 103 0 R>>>>";
    let mut file = File::new(shared, &["/X Do", "/B Do"]);
    file.form(
        20,
        "/Resources<</XObject<</Y 21 0 R/D 104 0 R/E 105 0 R>>>>",
        "/Y Do /D Do",
    );
    file.form(21, "", "/A Do");
    assert_eq!(file.pictures(&[0]), [1, 4]);
    assert_eq!(file.pictures(&[1]), [2]);
    // A form that shares the list of the page, and draws itself.
    file.form(20, "/Resources 3 0 R", "/X Do /C Do");
    file.set(3, shared);
    file.set(
        2,
        "<</Type/Pages/Kids[10 0 R 11 0 R]/Count 2/Resources 3 0 R>>",
    );
    assert_eq!(file.pictures(&[0]), [3]);
    // A stream that doesn't say it is a form, which some viewers draw.
    file.stream(20, "", b"/A Do");
    assert_eq!(file.pictures(&[0]), [1]);
}

#[test]
fn patterns_glyphs_masks_and_appearances_count() {
    let shared = "<</Pattern<</P 20 0 R/Q 103 0 R>>/Font<</T 21 0 R>>/ExtGState<</M 23 0 R>>\
                  /XObject<</A 101 0 R/B 102 0 R/C 103 0 R/D 104 0 R/E 105 0 R>>>>";
    let pages = [
        "/Pattern cs /P scn",
        "BT /T 9 Tf (a) Tj ET",
        "/M gs",
        "",
        "",
    ];
    let mut file = File::new(shared, &pages);
    file.stream(20, "/PatternType 1/BBox[0 0 9 9]", b"/A Do");
    file.set(21, "<</Type/Font/Subtype/Type3/CharProcs 22 0 R>>");
    file.set(22, "<</a 24 0 R>>");
    file.stream(24, "", b"9 0 0 0 9 9 d1 /B Do");
    file.set(23, "<</SMask<</S/Luminosity/G 25 0 R>>>>");
    file.stream(25, "", b"/C Do");
    let annotation = "<</Type/Annot/Rect[0 0 9 9]/AS/On/AP 26 0 R>>";
    file.page(13, &format!("/Annots[{annotation}]"));
    file.set(26, "<</N<</On 27 0 R/Off 28 0 R>>>>");
    file.stream(27, "", b"/D Do");
    file.stream(28, "", b"/E Do");
    for (page, picture) in [1, 2, 3].into_iter().enumerate() {
        assert_eq!(file.pictures(&[page as u32]), [picture]);
    }
    assert_eq!(file.pictures(&[3]), [4, 5]);
    assert_eq!(file.pictures(&[4]), []);
}

#[test]
fn names_are_found_however_they_are_written() {
    let shared = "<</XObject<</Im#201 101 0 R/B 102 0 R/C#47 103 0 R>>>>";
    let mut file = File::new(
        shared,
        &["/I#6d#201 Do", "/CG Do", "/C#47 Do", "%/B\n(/CG)"],
    );
    assert_eq!(file.pictures(&[0]), [1]);
    assert_eq!(file.pictures(&[1]), [3]);
    assert_eq!(file.pictures(&[2]), [3]);
    // Comments and strings are searched too, to be on the safe side.
    assert_eq!(file.pictures(&[3]), [2, 3]);
    // A name that breaks off where a content stream ends.
    file.page(10, "/Contents[60 0 R 61 0 R 62 0 R 63 0 R]");
    for (id, content) in (60..).zip(["q /I", "", "m#2", "01 Do /", "B Do"]) {
        file.stream(id, "", content.as_bytes());
    }
    assert_eq!(file.pictures(&[0]), [1]);
    // A list of content that two pages share.
    file.set(64, "[60 0 R 61 0 R 62 0 R 63 0 R]");
    file.page(10, "/Contents 64 0 R")
        .page(11, "/Contents 64 0 R");
    assert_eq!(file.pictures(&[0, 1]), [1]);
}

#[test]
fn resources_that_no_content_names_but_viewers_use_stay() {
    // Default color spaces, and a name that a picture uses for its colors.
    let shared = "<</ColorSpace<</DefaultRGB[/ICCBased 20 0 R]/CS[/ICCBased 21 0 R]\
                  /DS[/Indexed/CS 0<00>]/ES[/ICCBased 22 0 R]>>/XObject<</A 23 0 R/B 24 0 R>>>>";
    let mut file = File::new(shared, &["/A Do", "/B Do", ""]);
    for id in 20..=22 {
        file.stream(id, "/N 3/Alternate/DeviceRGB", &[]);
    }
    let picture = "/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace";
    file.stream(23, &format!("{picture}/CS"), &[1]);
    file.stream(24, &format!("{picture}/ES"), &[2]);
    let bytes = file.bytes();
    for (page, profiles) in [(0, 2), (1, 3), (2, 2)] {
        let part = load(&extract_pages(&bytes, &[page]).unwrap());
        let streams = part.objects.values().filter_map(|o| o.as_stream().ok());
        // /DS is written out in the list, and names /CS.
        let found = streams
            .filter(|stream| stream.dict.has(b"Alternate"))
            .count();
        assert_eq!(found, profiles, "page {page}");
    }
}

#[test]
fn content_that_cannot_be_read_keeps_everything() {
    let mut file = File::new(SHARED, &["/A Do", "/A Do"]);
    for (dict, content) in [
        ("/Filter/FlateDecode", b"\x78\x9c\xff\xff\xff".as_slice()),
        ("/Filter/Unheard", b"/A Do"),
        ("/Filter 20 0 R", b"/A Do"),
        ("/Filter[/FlateDecode 20 0 R]", b"/A Do"),
        ("/F(elsewhere)", b"/A Do"),
    ] {
        file.set(20, "/ASCIIHexDecode").stream(50, dict, content);
        assert_eq!(file.pictures(&[0]), [1, 2, 3], "{dict}");
        assert_eq!(file.pictures(&[1]), [1], "{dict}");
    }
    file.set(50, "<</Not/Content>>");
    assert_eq!(file.pictures(&[0]), [1, 2, 3]);
    file.page(10, "/Contents[51 0 R 50 0 R]");
    assert_eq!(file.pictures(&[0]), [1, 2, 3]);
    file.page(10, "/Contents[51 0 R null 99 0 R]");
    assert_eq!(file.pictures(&[0]), [1]);
}

#[test]
fn a_resource_dictionary_used_for_something_else_stays_whole() {
    let mut file = File::new("3 0 R", &["/A Do", "/A Do"]);
    file.set(3, "<</XObject 4 0 R>>");
    file.set(4, "<</A 101 0 R/B 102 0 R/C 103 0 R>>");
    assert_eq!(file.pictures(&[0]), [1]);
    for more in ["/PieceInfo 3 0 R", "/PieceInfo<</Own 4 0 R>>", "/Z[20 0 R]"] {
        // The last one is met only after the list has been looked at.
        file.set(20, "<</Later 21 0 R>>").set(21, "[3 0 R]");
        file.page(10, &format!("/Contents 50 0 R{more}"));
        assert_eq!(file.pictures(&[0]), [1, 2, 3], "{more}");
        assert_eq!(file.pictures(&[1]), [1], "{more}");
    }
    // One dictionary for two kinds of resources.
    file.page(10, "/Contents 50 0 R");
    file.set(3, "<</XObject 4 0 R/Font 4 0 R>>");
    assert_eq!(file.pictures(&[0]), [1, 2, 3]);
}

#[test]
fn tagged_pages_keep_their_tags_and_leave_unused_pictures_out() {
    let contents = ["A", "B"].map(|name| format!("/Figure<</MCID 0>>BDC /{name} Do EMC"));
    let mut file = File::new(SHARED, &[&contents[0], &contents[1]]);
    file.set(
        1,
        "<</Type/Catalog/Pages 2 0 R/MarkInfo<</Marked true>>/StructTreeRoot 30 0 R>>",
    );
    file.set(
        30,
        "<</Type/StructTreeRoot/K 31 0 R/ParentTree<</Nums[0[32 0 R]1[33 0 R]]>>>>",
    );
    file.set(31, "<</S/Document/P 30 0 R/K[32 0 R 33 0 R]>>");
    for page in 0..2 {
        let more = format!("/Contents {} 0 R/StructParents {page}", 50 + page);
        file.page(10 + page, &more);
        let figure = format!("<</S/Figure/P 31 0 R/K 0/Pg {} 0 R>>", 10 + page);
        file.set(32 + page, &figure);
    }
    for page in 0..2 {
        assert_eq!(file.pictures(&[page]), [page as u8 + 1]);
        let part = load(&extract_pages(&file.bytes(), &[page]).unwrap());
        let dicts = part.objects.values().filter_map(|o| o.as_dict().ok());
        let figure = Object::name("Figure");
        let figures = dicts.filter(|dict| dict.get(b"S").is_ok_and(|kind| *kind == figure));
        assert_eq!(figures.count(), 1);
    }
}

#[test]
fn a_part_does_not_depend_on_the_parts_before_it() {
    let shared = "<</XObject<</X 20 0 R/A 101 0 R/B 102 0 R/C 103 0 R>>>>";
    let mut file = File::new(shared, &["/X Do", "/X Do /C Do", "/A Do"]);
    file.form(20, "", "/B Do");
    let bytes = file.bytes();
    let strict = PageExtractor::new(&bytes).unwrap();
    let lenient = PageSubsetter::new(&bytes).unwrap();
    for page in [2_u32, 0, 1, 1, 0, 2] {
        let pages = [page as usize];
        let fresh = extract_pages(&bytes, &[page]).unwrap();
        assert_eq!(strict.extract(&[page]).unwrap(), fresh);
        let fresh = PageSubsetter::new(&bytes).unwrap().extract(&pages).unwrap();
        assert_eq!(lenient.extract(&pages).unwrap(), fresh);
    }
}

#[test]
fn damaged_files_never_panic() {
    let shared = "<</XObject 4 0 R/Font<</T 21 0 R>>/Pattern<</P 23 0 R>>>>";
    let mut file = File::new(shared, &["/X Do /A Do", "BT /T 9 Tf ET", "/B Do"]);
    file.set(4, "<</X 20 0 R/A 101 0 R/B 102 0 R/C 103 0 R/R 4 0 R>>");
    file.form(20, "/Resources<</XObject 4 0 R>>", "/X Do /P scn");
    file.set(
        21,
        "<</Subtype/Type3/CharProcs<</a 24 0 R>>/Resources 21 0 R>>",
    );
    file.stream(23, "/PatternType 1/Resources<</Pattern 23 0 R>>", b"/P scn");
    file.stream(24, "", b"/#4 Do /");
    file.page(11, "/Contents[51 0 R 24 0 R]/AP 4 0 R/Resources 11 0 R");
    let good = file.bytes();
    assert_eq!(file.pictures(&[2]), [2]);
    let mut rng = Rng::new(0x5917_0001);
    let mut made = 0;
    for _ in 0..600 {
        let damaged = mutate(&good, &mut rng);
        if let Ok(source) = PageExtractor::new(&damaged) {
            let all: Vec<u32> = (0..source.page_count() as u32).collect();
            for part in [source.extract(&all), source.extract(&all[..1])] {
                made += usize::from(part.map(|part| load(&part)).is_ok());
            }
        }
        if let Ok(source) = PageSubsetter::new(&damaged) {
            for page in 0..source.page_count() {
                load(&source.extract(&[page]).unwrap());
                made += 1;
            }
        }
    }
    assert!(made > 400, "{made} parts");
}

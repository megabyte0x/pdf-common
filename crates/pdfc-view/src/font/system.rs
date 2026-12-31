//! Fonts installed on this machine, for documents that name one without
//! embedding it. The folders are listed once, and only when that happens;
//! all the files in them are opened only when those called like the font
//! turn out not to hold it, but for the hundreds that come with macOS.
use super::cmap::Collection;
use super::program::Program;
use super::read::{u16_at, u32_at};
use super::substitute::plain;
use crate::sync::lock;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Font files listed.
const FILES_MAX: usize = 8192;
/// Folders inside folders.
const FOLDER_DEPTH_MAX: u32 = 5;
/// Fonts of one collection file.
const COLLECTION_FONTS_MAX: u32 = 64;
/// Bytes of a table directory and of a `name` table.
const NAME_TABLE_BYTES_MAX: usize = 1 << 18;
/// Bytes read at once from the start of a file: more than the header of the
/// largest collection, and as a rule the table directory.
const FIRST_BYTES: usize = 4096;
/// Files worth a thread.
const FILES_EACH_MIN: usize = 8;
/// Letters that the names of a file and of a font start with alike when the
/// file is likely to hold the font.
const LIKELY_LETTERS_MIN: usize = 4;
/// Fonts that come with macOS. Their files are called like the fonts in them,
/// or as [`OTHER_NAMES`] has it.
const MAC_FOLDER: &str = "/System/Library/Fonts";
/// How files there are called, and how the fonts in them.
const OTHER_NAMES: [(&str, &str); 9] = [
    ("ヒラ", "hira"),
    ("STHeiti", "heiti"),
    ("STHeiti", "stheiti"),
    ("Trebuchet MS", "trebuchet"),
    ("Bodoni 72", "bodonisvtytwo"),
    ("Songti", "songti"),
    ("Songti", "stsong"),
    ("ArialHB", "arialhebrew"),
    ("STIXGeneralBolIta", "stixgeneralbolditalic"),
];
/// Bytes of a font file.
const FILE_BYTES_MAX: u64 = 256 << 20;

static ALLOWED: AtomicBool = AtomicBool::new(true);

/// Whether fonts installed on this machine may stand in for fonts that a
/// document names but does not embed (they may by default). Without them
/// such text is drawn with the bundled fonts, the same on every machine.
pub fn allow_system_fonts(allow: bool) {
    ALLOWED.store(allow, Ordering::Relaxed);
}

/// A file and the number of a font in it.
type Place = (u32, u32);

/// The names in a file, each with the number of its font.
type Names = Vec<(String, u32)>;

/// A font file, read when it first matters.
#[derive(Debug)]
struct FontFile {
    path: PathBuf,
    /// Its name without the extension, as names are compared.
    stem: String,
    /// What else its fonts are called.
    others: Vec<&'static str>,
    /// Whether that and the name tell which fonts it holds.
    told: bool,
    names: OnceLock<Names>,
}

impl FontFile {
    fn new(path: PathBuf) -> Self {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let told = path.starts_with(MAC_FOLDER);
        let others = OTHER_NAMES
            .iter()
            .filter(|o| told && stem.starts_with(o.0))
            .map(|o| o.1)
            .collect();
        Self {
            stem: plain(stem.as_bytes()),
            others,
            told,
            path,
            names: OnceLock::new(),
        }
    }

    fn names(&self) -> &Names {
        self.names
            .get_or_init(|| names_of(&self.path).unwrap_or_default())
    }

    /// Whether the file is called much like a font.
    fn likely(&self, name: &str) -> bool {
        std::iter::once(self.stem.as_str())
            .chain(self.others.iter().copied())
            .any(|stem| {
                let shorter = stem.len().min(name.len());
                shorter >= LIKELY_LETTERS_MIN
                    && stem.as_bytes()[..shorter] == name.as_bytes()[..shorter]
            })
    }
}

fn folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = [
        MAC_FOLDER,
        "/Library/Fonts",
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "C:\\Windows\\Fonts",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        for f in ["Library/Fonts", ".fonts", ".local/share/fonts"] {
            out.push(Path::new(&home).join(f));
        }
    }
    out
}

/// Whether an entry is a folder or leads to one. The disk is only asked
/// again about links.
fn is_folder(e: &std::fs::DirEntry) -> bool {
    e.file_type()
        .is_ok_and(|t| t.is_dir() || t.is_symlink() && e.path().is_dir())
}

fn list(folder: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    // In order of name, so that the choice does not depend on the disk.
    let mut entries: Vec<_> = entries.flatten().take(FILES_MAX).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let path = e.path();
        let known = path.extension().and_then(|x| x.to_str()).is_some_and(|x| {
            ["ttf", "ttc", "otf", "otc"].contains(&x.to_ascii_lowercase().as_str())
        });
        if known {
            if out.len() < FILES_MAX {
                out.push(path);
            }
        } else if depth < FOLDER_DEPTH_MAX && is_folder(&e) {
            list(&path, depth + 1, out);
        }
    }
}

fn read_at(f: &mut File, at: u64, len: usize) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut out = Vec::new();
    f.take(len as u64).read_to_end(&mut out).ok()?;
    Some(out)
}

/// Whether a font of that style goes by the name of its family alone.
fn plain_style(style: &str) -> bool {
    ["regular", "roman", "normal", "book", "medium", "w3"].contains(&style)
}

/// The names one font of a file goes by. `first` is how the file begins.
fn names_at(f: &mut File, first: &[u8], start: u64) -> Option<Vec<String>> {
    let mut part = |at: u64, len: usize| {
        let from = at as usize;
        match first.get(from..from.saturating_add(len)) {
            Some(b) => Some(b.to_vec()),
            None => read_at(f, at, len),
        }
    };
    let head = part(start, 12)?;
    let count = usize::from(u16_at(&head, 4)?).min(256);
    let records = part(start + 12, count * 16)?;
    let r = records
        .as_chunks::<16>()
        .0
        .iter()
        .find(|r| r.starts_with(b"name"))?;
    let len = (u32_at(r, 12)? as usize).min(NAME_TABLE_BYTES_MAX);
    let table = part(u64::from(u32_at(r, 8)?), len)?;
    let count = usize::from(u16_at(&table, 2)?);
    let base = usize::from(u16_at(&table, 4)?);
    // Families and styles belong together by the kind of name: that of a
    // style of four, and that of a family of any size.
    let (mut families, mut styles) = ([Vec::new(), Vec::new()], [Vec::new(), Vec::new()]);
    let mut full = Vec::new();
    for i in 0..count {
        let at = 6 + i * 12;
        let Some(id) = u16_at(&table, at + 6) else {
            break;
        };
        if !matches!(id, 1 | 2 | 4 | 6 | 16 | 17) {
            continue;
        }
        let platform = u16_at(&table, at)?;
        let len = usize::from(u16_at(&table, at + 8)?);
        let from = base + usize::from(u16_at(&table, at + 10)?);
        let Some(bytes) = table.get(from..from + len) else {
            continue;
        };
        let text: String = if platform == 1 {
            bytes.iter().map(|&b| char::from(b)).collect()
        } else {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        };
        // Of a name partly in another script the wrong part would be left.
        if !text.is_ascii() {
            continue;
        }
        let name = plain(text.as_bytes());
        if name.len() < 2 {
            continue;
        }
        let of_four = usize::from(id < 16);
        match id {
            1 | 16 => families[of_four].push(name),
            2 | 17 => styles[of_four].push(name),
            _ => full.push(name),
        }
    }
    let of_any_size = &families[0];
    let weighted = styles[0].iter().any(|s| !plain_style(s));
    for (of_four, (families, styles)) in families.iter().zip(&styles).enumerate() {
        for (family, style) in families
            .iter()
            .flat_map(|f| styles.iter().map(move |s| (f, s)))
        {
            // One of many weights can be the regular one of its four, but the
            // family's own name is not for it.
            let light = of_four == 1 && weighted && of_any_size.contains(family);
            if !plain_style(style) {
                full.push(format!("{family}{style}"));
            } else if !light {
                full.push(family.clone());
            }
        }
    }
    full.sort();
    full.dedup();
    Some(full)
}

fn names_of(path: &Path) -> Option<Names> {
    let mut f = File::open(path).ok()?;
    let first = read_at(&mut f, 0, FIRST_BYTES)?;
    let starts: Vec<u64> = if first.starts_with(b"ttcf") {
        let n = u32_at(&first, 8)?.min(COLLECTION_FONTS_MAX);
        (0..n as usize)
            .filter_map(|k| u32_at(&first, 12 + 4 * k).map(u64::from))
            .collect()
    } else {
        vec![0]
    };
    let mut out = Vec::new();
    for (k, &start) in (0..).zip(&starts) {
        let names = names_at(&mut f, &first, start).unwrap_or_default();
        out.extend(names.into_iter().map(|n| (n, k)));
    }
    Some(out)
}

fn files() -> &'static [FontFile] {
    static FILES: OnceLock<Vec<FontFile>> = OnceLock::new();
    FILES.get_or_init(|| {
        let mut paths = Vec::new();
        for f in folders() {
            list(&f, 0, &mut paths);
        }
        paths.into_iter().map(FontFile::new).collect()
    })
}

/// Every font of this machine by name, but for those in files that tell.
fn catalog() -> &'static HashMap<&'static str, Place> {
    static CATALOG: OnceLock<HashMap<&'static str, Place>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let files: Vec<_> = (0..).zip(files()).filter(|(_, f)| !f.told).collect();
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let part = files.len().div_ceil(threads).max(FILES_EACH_MIN);
        std::thread::scope(|s| {
            for files in files.chunks(part) {
                s.spawn(move || {
                    for (_, f) in files {
                        f.names();
                    }
                });
            }
        });
        let mut catalog = HashMap::new();
        for (i, f) in files {
            for (name, k) in f.names() {
                catalog.entry(name.as_str()).or_insert((i, *k));
            }
        }
        catalog
    })
}

/// Where a font is, when a file called like it holds it.
fn at_hand(name: &str) -> Option<Place> {
    (0..).zip(files()).find_map(|(i, f)| {
        let names = f.likely(name).then(|| f.names())?;
        names.iter().find(|(n, _)| n == name).map(|(_, k)| (i, *k))
    })
}

/// The installed font with the first of several plain names that is found.
pub(super) fn find(names: &[&str]) -> Option<Arc<Program>> {
    let place = |n: &&str| at_hand(n).or_else(|| catalog().get(*n).copied());
    allowed()
        .then(|| names.iter().find_map(place))
        .flatten()
        .and_then(load)
}

/// A font of the standard families where the system comes with the real ones.
/// Elsewhere it costs nothing: there is no looking through the folders.
pub(super) fn find_standard(name: &str) -> Option<Arc<Program>> {
    let here = cfg!(any(target_os = "macos", target_os = "windows")) && allowed();
    let find = || {
        twin(name)
            .and_then(|t| at_hand(&t))
            .or_else(|| at_hand(name))
    };
    here.then(find).flatten().and_then(load)
}

/// Arial for Helvetica. Its letters are as wide, and it is the one other
/// viewers take: the Helvetica of macOS has signs, such as that of the euro,
/// that are wider than their place in the text.
fn twin(name: &str) -> Option<String> {
    let style = name.strip_prefix("helvetica")?;
    Some(format!("arial{}", style.replace("oblique", "italic")))
}

fn allowed() -> bool {
    ALLOWED.load(Ordering::Relaxed)
}

fn load(place: Place) -> Option<Arc<Program>> {
    static LOADED: OnceLock<Mutex<HashMap<Place, Option<Arc<Program>>>>> = OnceLock::new();
    let mut loaded = lock(LOADED.get_or_init(Mutex::default));
    loaded
        .entry(place)
        .or_insert_with(|| {
            let path = &files().get(place.0 as usize)?.path;
            if std::fs::metadata(path).ok()?.len() > FILE_BYTES_MAX {
                return None;
            }
            let data = crate::files::read(path).ok()?;
            Program::parse(Arc::new(data), place.1).map(Arc::new)
        })
        .clone()
}

/// An installed font with the characters of a CJK collection.
pub(super) fn cjk(collection: Collection, serif: bool, bold: bool) -> Option<Arc<Program>> {
    use Collection as C;
    let (sans_names, serif_names): (&[&str], &[&str]) = match collection {
        C::Japan1 => (
            &[
                "hiraginosansw3",
                "hiraginosans",
                "hiraginokakugothicpronw3",
                "hiraginokakugothicpron",
                "notosanscjkjp",
                "notosansjp",
                "ipagothic",
                "ipaexgothic",
                "takaogothic",
                "vlgothic",
                "msgothic",
                "yugothic",
            ],
            &[
                "hiraginominchopronw3",
                "hiraginominchopron",
                "notoserifcjkjp",
                "notoserifjp",
                "ipamincho",
                "ipaexmincho",
                "takaomincho",
                "msmincho",
                "yumincho",
            ],
        ),
        C::Gb1 => (
            &[
                "pingfangsc",
                "hiraginosansgbw3",
                "hiraginosansgb",
                "heitisc",
                "heitisclight",
                "stheiti",
                "stheitilight",
                "notosanscjksc",
                "notosanssc",
                "wenquanyizenhei",
                "wenquanyimicrohei",
                "droidsansfallback",
                "microsoftyahei",
                "simhei",
            ],
            &[
                "songtisc",
                "stsong",
                "notoserifcjksc",
                "notoserifsc",
                "arplumingcn",
                "simsun",
            ],
        ),
        C::Cns1 => (
            &[
                "pingfangtc",
                "heititc",
                "heititclight",
                "notosanscjktc",
                "notosanstc",
                "wenquanyizenhei",
                "wenquanyimicrohei",
                "droidsansfallback",
                "microsoftjhenghei",
            ],
            &[
                "songtitc",
                "lisongpro",
                "notoserifcjktc",
                "notoseriftc",
                "arplumingtw",
                "arplumingcn",
                "mingliu",
                "pmingliu",
            ],
        ),
        C::Korea1 => (
            &[
                "applesdgothicneo",
                "applegothic",
                "notosanscjkkr",
                "notosanskr",
                "nanumgothic",
                "undotum",
                "baekmukgulim",
                "wenquanyizenhei",
                "malgungothic",
                "gulim",
            ],
            &[
                "applemyungjo",
                "notoserifcjkkr",
                "notoserifkr",
                "nanummyeongjo",
                "unbatang",
                "baekmukbatang",
                "batang",
            ],
        ),
    };
    let last = [
        "notosanscjkjp",
        "notosanscjksc",
        "wenquanyizenhei",
        "arialunicodems",
        "unifont",
    ];
    let (first, second) = if serif {
        (serif_names, sans_names)
    } else {
        (sans_names, serif_names)
    };
    if bold {
        let names: Vec<String> = first
            .iter()
            .map(|n| format!("{}bold", n.trim_end_matches("w3")))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        if let Some(f) = find(&names) {
            return Some(f);
        }
    }
    find(&[first, second, &last].concat())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    #[test]
    fn names_that_nobody_has_are_not_found() {
        assert!(find(&["nofontiscalledthis"]).is_none());
    }

    #[test]
    fn files_called_like_a_font_hold_the_same_one() {
        for (&name, &place) in catalog() {
            if let Some(found) = at_hand(name) {
                let names = files()[found.0 as usize].names();
                assert!(names.contains(&(name.to_owned(), found.1)), "{name}");
                assert!(found.0 >= place.0 || files()[found.0 as usize].told);
            }
        }
    }

    #[test]
    fn arial_stands_for_helvetica() {
        assert_eq!(
            twin("helveticaboldoblique").as_deref(),
            Some("arialbolditalic")
        );
        assert_eq!(twin("helvetica").as_deref(), Some("arial"));
        assert_eq!(twin("timesroman"), None);
    }

    #[test]
    fn a_file_is_likely_to_hold_the_fonts_called_like_it() {
        let file = |p: &str| FontFile::new(PathBuf::from(p));
        assert!(file("/f/Arial.ttf").likely("arialmt"));
        assert!(file("/f/Times New Roman Bold.ttf").likely("timesnewromanbold"));
        assert!(file("/f/HelveticaNeue.ttc").likely("helvetica"));
        assert!(!file("/f/Arial.ttf").likely("verdana"));
        assert!(!file("/f/SF.ttf").likely("sfpro"));
        let hiragino = format!("{MAC_FOLDER}/ヒラギノ角ゴシック W3.ttc");
        assert!(file(&hiragino).likely("hiraginosansw3"));
        assert!(file(&hiragino).likely("hirakakupronw3"));
        assert!(!file("/f/STHeiti Light.ttc").likely("heititc"));
    }
}

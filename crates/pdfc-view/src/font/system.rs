//! Fonts installed on this machine, for documents that name one without
//! embedding it. The folders are read once, and only when that happens.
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

#[derive(Debug, Default)]
struct Catalog {
    files: Vec<PathBuf>,
    names: HashMap<String, Place>,
}

fn folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = [
        "/System/Library/Fonts",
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
        } else if depth < FOLDER_DEPTH_MAX && path.is_dir() {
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
    let (mut families, mut styles, mut full) = (Vec::new(), Vec::new(), Vec::new());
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
        let name = plain(text.as_bytes());
        // Names in other scripts have no letters to compare.
        if name.len() < 2 {
            continue;
        }
        match id {
            1 | 16 => families.push(name),
            2 | 17 => styles.push(name),
            _ => full.push(name),
        }
    }
    for family in &families {
        for style in &styles {
            full.push(match style.as_str() {
                "regular" | "roman" | "normal" | "book" | "medium" | "w3" => family.clone(),
                s => format!("{family}{s}"),
            });
        }
    }
    full.sort();
    full.dedup();
    Some(full)
}

/// The names in a file, each with the number of its font.
fn names_of(path: &Path) -> Option<Vec<(String, u32)>> {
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

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut c = Catalog::default();
        for f in folders() {
            list(&f, 0, &mut c.files);
        }
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let part = c.files.len().div_ceil(threads).max(FILES_EACH_MIN);
        let read = |files: &[PathBuf]| -> Vec<_> {
            files
                .iter()
                .map(|p| names_of(p).unwrap_or_default())
                .collect()
        };
        let names: Vec<_> = std::thread::scope(|s| {
            let parts: Vec<_> = c
                .files
                .chunks(part)
                .map(|files| s.spawn(move || read(files)))
                .collect();
            parts
                .into_iter()
                .flat_map(|p| p.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                .collect()
        });
        for (i, names) in (0..).zip(names) {
            for (name, k) in names {
                c.names.entry(name).or_insert((i, k));
            }
        }
        c
    })
}

/// The installed font with the first of several plain names that is found.
pub(super) fn find(names: &[&str]) -> Option<Arc<Program>> {
    static LOADED: OnceLock<Mutex<HashMap<Place, Option<Arc<Program>>>>> = OnceLock::new();
    if !ALLOWED.load(Ordering::Relaxed) {
        return None;
    }
    let catalog = catalog();
    let place = *names.iter().find_map(|&n| catalog.names.get(n))?;
    let mut loaded = lock(LOADED.get_or_init(Mutex::default));
    loaded
        .entry(place)
        .or_insert_with(|| {
            let path = catalog.files.get(place.0 as usize)?;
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
                "hiraginosans",
                "hiraginosansw3",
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
                "hiraginosansgb",
                "hiraginosansgbw3",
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
}

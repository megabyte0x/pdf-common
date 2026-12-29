//! `CMap` streams: character codes to CIDs and to Unicode (ISO 32000-2
//! §9.7.5, §9.10.3), and the predefined `CMap` names.

use pdfc_core::content::{ContentLimits, parse_program};
use pdfc_core::{Dictionary, Document, Object, Stream};

/// Largest `CMap`, in decoded bytes.
pub const CMAP_BYTES_MAX: usize = 4 << 20;
/// Most code ranges and mappings of one `CMap`.
pub const CMAP_ENTRIES_MAX: usize = 1 << 18;

/// The character collection a font or `CMap` is made for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Collection {
    pub(crate) registry: Vec<u8>,
    pub(crate) ordering: Vec<u8>,
    pub(crate) supplement: i64,
}

impl Collection {
    pub(crate) fn read(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Self> {
        let info = dict.get_deref(b"CIDSystemInfo", document).ok()?;
        // A CMap may list one per code space; the first counts.
        let info = match info {
            Object::Array(items) => document.dereference(items.first()?),
            other => other,
        };
        Self::of(document, info.as_dict().ok()?)
    }

    fn of(document: &Document<'_>, info: &Dictionary<'_>) -> Option<Self> {
        let text = |key: &[u8]| Some(info.get_deref(key, document).ok()?.as_str().ok()?.to_vec());
        Some(Self {
            registry: text(b"Registry")?,
            ordering: text(b"Ordering")?,
            supplement: info
                .get_deref(b"Supplement", document)
                .and_then(Object::as_i64)
                .ok()?,
        })
    }

    /// One of the collections of Adobe that have a Unicode table of their
    /// own.
    pub(crate) fn has_unicode(&self) -> bool {
        self.registry == b"Adobe"
            && matches!(
                self.ordering.as_slice(),
                b"GB1" | b"CNS1" | b"Japan1" | b"Korea1" | b"KR"
            )
    }
}

/// The names of ISO 32000-1 Table 118 without `-H` and `-V`, by ordering.
const PREDEFINED: [(&[u8], &[&[u8]]); 4] = [
    (
        b"GB1",
        &[
            b"GB-EUC",
            b"GBpc-EUC",
            b"GBK-EUC",
            b"GBKp-EUC",
            b"GBK2K",
            b"UniGB-UCS2",
            b"UniGB-UTF16",
        ],
    ),
    (
        b"CNS1",
        &[
            b"B5pc",
            b"HKscs-B5",
            b"ETen-B5",
            b"ETenms-B5",
            b"CNS-EUC",
            b"UniCNS-UCS2",
            b"UniCNS-UTF16",
        ],
    ),
    (
        b"Japan1",
        &[
            b"83pv-RKSJ",
            b"90ms-RKSJ",
            b"90msp-RKSJ",
            b"90pv-RKSJ",
            b"Add-RKSJ",
            b"EUC",
            b"Ext-RKSJ",
            b"UniJIS-UCS2",
            b"UniJIS-UCS2-HW",
            b"UniJIS-UTF16",
        ],
    ),
    (
        b"Korea1",
        &[
            b"KSC-EUC",
            b"KSCms-UHC",
            b"KSCms-UHC-HW",
            b"KSCpc-EUC",
            b"UniKS-UCS2",
            b"UniKS-UTF16",
        ],
    ),
];

/// What a `CMap` name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Predefined {
    Identity,
    /// Made for this ordering of the Adobe registry.
    Collection(&'static [u8]),
}

pub(crate) fn predefined(name: &[u8]) -> Option<Predefined> {
    if matches!(name, b"H" | b"V") {
        return Some(Predefined::Collection(b"Japan1"));
    }
    let stem = name
        .strip_suffix(b"-H")
        .or_else(|| name.strip_suffix(b"-V"))?;
    if stem == b"Identity" {
        return Some(Predefined::Identity);
    }
    PREDEFINED
        .iter()
        .find(|(_, stems)| stems.contains(&stem))
        .map(|&(ordering, _)| Predefined::Collection(ordering))
}

/// Bytes of a code and its value.
pub(crate) type Code = (u8, u32);

#[derive(Debug)]
enum Target {
    /// UTF-16; the last unit counts up through the range.
    Text(Vec<u16>),
    /// One text per code.
    Texts(Vec<Vec<u16>>),
    Cid(u32),
}

#[derive(Debug)]
struct Run {
    first: Code,
    last: u32,
    target: Target,
}

#[derive(Debug, Default)]
pub(crate) struct CMap {
    spaces: Vec<(Code, u32)>,
    unicode: Vec<Run>,
    cids: Vec<Run>,
    pub(crate) writing_mode: Option<i64>,
    /// The `CMap` this one builds on.
    pub(crate) uses: Option<Vec<u8>>,
}

fn code(object: &Object<'_>) -> Option<Code> {
    let bytes = object.as_str().ok()?;
    if !(1..=4).contains(&bytes.len()) {
        return None;
    }
    let value = bytes
        .iter()
        .fold(0, |value, &byte| value << 8 | u32::from(byte));
    Some((bytes.len() as u8, value))
}

fn utf16(object: &Object<'_>) -> Option<Vec<u16>> {
    let bytes = object.as_str().ok()?;
    // Some writers give one byte for characters below U+0100.
    if let [byte] = bytes {
        return Some(vec![u16::from(*byte)]);
    }
    Some(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_be_bytes(pair))
            .collect(),
    )
}

fn find(runs: &[Run], code: Code) -> Option<&Run> {
    let after = runs.partition_point(|run| run.first <= code);
    // Ranges rarely overlap; when they do, the closest start wins.
    runs[..after]
        .iter()
        .rev()
        .take(16)
        .find(|run| run.first.0 == code.0 && code.1 <= run.last)
}

impl CMap {
    pub(crate) fn read(stream: &Stream<'_>) -> Result<Self, &'static str> {
        let bytes = pdfc_content::data(stream, CMAP_BYTES_MAX)
            .map_err(|_| "a CMap that cannot be decoded")?;
        let limits = ContentLimits {
            max_operations: CMAP_ENTRIES_MAX,
            max_operands: 1 << 16,
            max_nesting: 8,
        };
        let mut objects = 4 * CMAP_ENTRIES_MAX as u32;
        let program = parse_program(&bytes, &limits, &mut objects)
            .map_err(|_| "a CMap that cannot be read")?;
        let mut map = Self::default();
        for operation in &program {
            let operands = operation.operands.as_slice();
            match operation.operator.as_slice() {
                b"usecmap" => {
                    map.uses = operands
                        .last()
                        .and_then(|name| name.as_name().ok())
                        .map(<[u8]>::to_vec);
                }
                b"def" => {
                    if let [.., key, value] = operands
                        && key.as_name().is_ok_and(|key| key == b"WMode")
                    {
                        map.writing_mode = value.as_i64().ok();
                    }
                }
                b"endcodespacerange" => {
                    for pair in operands.as_chunks::<2>().0 {
                        if let (Some(low), Some(high)) = (code(&pair[0]), code(&pair[1]))
                            && low.0 == high.0
                        {
                            map.spaces.push((low, high.1));
                        }
                    }
                }
                b"endbfchar" => {
                    for [from, to] in operands.as_chunks::<2>().0 {
                        if let (Some(first), Some(text)) = (code(from), utf16(to)) {
                            map.unicode.push(Run {
                                first,
                                last: first.1,
                                target: Target::Text(text),
                            });
                        }
                    }
                }
                b"endcidchar" => {
                    for [from, to] in operands.as_chunks::<2>().0 {
                        if let (Some(first), Some(cid)) = (code(from), cid(to)) {
                            map.cids.push(Run {
                                first,
                                last: first.1,
                                target: Target::Cid(cid),
                            });
                        }
                    }
                }
                kind @ (b"endbfrange" | b"endcidrange") => {
                    for [from, until, to] in operands.as_chunks::<3>().0 {
                        let (Some(first), Some(last)) = (code(from), code(until)) else {
                            continue;
                        };
                        let target = if kind == b"endcidrange" {
                            cid(to).map(Target::Cid)
                        } else if let Object::Array(items) = to {
                            Some(Target::Texts(
                                items
                                    .iter()
                                    .map(|item| utf16(item).unwrap_or_default())
                                    .collect(),
                            ))
                        } else {
                            utf16(to).map(Target::Text)
                        };
                        if let Some(target) = target
                            && first.0 == last.0
                            && first.1 <= last.1
                        {
                            let run = Run {
                                first,
                                last: last.1,
                                target,
                            };
                            if kind == b"endcidrange" {
                                map.cids.push(run);
                            } else {
                                map.unicode.push(run);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        map.spaces.sort_unstable();
        map.unicode.sort_by_key(|run| run.first);
        map.cids.sort_by_key(|run| run.first);
        Ok(map)
    }

    /// Splits the next code off `bytes`. Bytes outside every code space are
    /// taken with the shortest length the spaces have.
    pub(crate) fn next(&self, bytes: &[u8]) -> Option<Code> {
        let take = |len: usize| {
            let bytes = bytes.get(..len)?;
            Some((
                len as u8,
                bytes
                    .iter()
                    .fold(0, |value, &byte| value << 8 | u32::from(byte)),
            ))
        };
        for &((len, low), high) in &self.spaces {
            if let Some(code) = take(usize::from(len))
                && (0..u32::from(len)).all(|at| {
                    let byte = |value: u32| value >> (8 * at) & 0xFF;
                    (byte(low)..=byte(high)).contains(&byte(code.1))
                })
            {
                return Some(code);
            }
        }
        let shortest = self.spaces.first().map_or(1, |space| space.0.0);
        take(usize::from(shortest).min(bytes.len()).max(1))
    }

    pub(crate) fn cid(&self, code: Code) -> Option<u32> {
        let run = find(&self.cids, code)?;
        match run.target {
            Target::Cid(first) => Some(first.wrapping_add(code.1 - run.first.1)),
            _ => None,
        }
    }

    /// The UTF-16 text of `code`.
    pub(crate) fn text(&self, code: Code) -> Option<Vec<u16>> {
        let run = find(&self.unicode, code)?;
        let offset = code.1 - run.first.1;
        match &run.target {
            Target::Text(units) => {
                let mut units = units.clone();
                if let Some(last) = units.last_mut() {
                    *last = last.wrapping_add(offset as u16);
                }
                Some(units)
            }
            Target::Texts(texts) => texts.get(offset as usize).cloned(),
            Target::Cid(_) => None,
        }
    }
}

fn cid(object: &Object<'_>) -> Option<u32> {
    u32::try_from(object.as_i64().ok()?).ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(text: &str) -> CMap {
        CMap::read(&Stream::new(Dictionary::new(), text.as_bytes().to_vec())).unwrap()
    }

    #[test]
    fn mappings_are_found() {
        let map = read(
            "/WMode 1 def 2 begincodespacerange <00> <7F> <8140> <9FFC> endcodespacerange \
             1 beginbfchar <41> <0061> endbfchar \
             2 beginbfrange <8140> <8142> <3041> <8150> <8151> [<0062> <00630064>] endbfrange \
             1 begincidrange <8140> <8150> 700 endcidrange",
        );
        assert_eq!(map.writing_mode, Some(1));
        assert_eq!(map.next(b"A\x81\x40"), Some((1, 0x41)));
        assert_eq!(map.next(b"\x81\x40A"), Some((2, 0x8140)));
        assert_eq!(map.next(b"\x81\x20"), Some((1, 0x81)));
        assert_eq!(map.next(b""), None);
        assert_eq!(map.text((1, 0x41)), Some(vec![0x61]));
        assert_eq!(map.text((2, 0x8142)), Some(vec![0x3043]));
        assert_eq!(map.text((2, 0x8151)), Some(vec![0x63, 0x64]));
        assert_eq!(map.text((2, 0x8152)), None);
        assert_eq!(map.text((1, 0x40)), None);
        assert_eq!(map.cid((2, 0x8141)), Some(701));
    }

    #[test]
    fn predefined_names() {
        assert_eq!(predefined(b"Identity-V"), Some(Predefined::Identity));
        assert_eq!(
            predefined(b"UniKS-UTF16-H"),
            Some(Predefined::Collection(b"Korea1"))
        );
        assert_eq!(predefined(b"V"), Some(Predefined::Collection(b"Japan1")));
        assert_eq!(predefined(b"Mine-H"), None);
        assert_eq!(predefined(b"Identity"), None);
    }
}

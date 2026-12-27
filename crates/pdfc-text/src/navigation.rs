use pdfc_content::invalid;
use pdfc_core::{Dictionary, Document, Error, Object, ObjectId, Result};
use pdfc_encoding::pdf::decode_text_string;
use std::collections::{HashMap, HashSet};

/// A local destination with nullable coordinates in PDF order.
#[derive(Clone, Debug, PartialEq)]
pub struct Destination {
    /// One-based page.
    pub page: u32,
    /// XYZ, Fit, `FitH` and related view modes.
    pub view: String,
    /// View parameters, with null preserving the current setting.
    pub parameters: Vec<Option<f64>>,
}
/// A bookmark in preorder.
#[derive(Debug)]
pub struct Outline {
    /// Decoded title.
    pub title: String,
    /// Nesting level starting at zero.
    pub depth: u16,
    /// Local target if present.
    pub target: Option<Destination>,
}
pub(crate) struct Index<'a> {
    doc: &'a Document<'a>,
    pages: HashMap<ObjectId, u32>,
    names: HashMap<&'a [u8], &'a Object<'a>>,
    work: u32,
}
impl<'a> Index<'a> {
    pub(crate) fn new(doc: &'a Document<'a>) -> Result<Self> {
        if doc.objects.len() > 500_000 {
            return Err(Error::Limit("document objects"));
        }
        let pages = doc.get_pages();
        if pages.len() > 100_000 {
            return Err(Error::Limit("navigation pages"));
        }
        let mut index = Self {
            doc,
            pages: pages.into_iter().map(|(n, id)| (id, n)).collect(),
            names: HashMap::new(),
            work: 65536,
        };
        let cat = doc.catalog()?;
        if let Ok(d) = cat.get_deref(b"Dests", doc) {
            for (name, value) in d.as_dict()?.iter() {
                index.add(name, value)?;
            }
        }
        if let Ok(names) = cat.get_deref(b"Names", doc)
            && let Ok(root) = names.as_dict()?.get_deref(b"Dests", doc)
        {
            index.tree(root.as_dict()?, 0)?;
        }
        Ok(index)
    }
    fn charge(&mut self) -> Result<()> {
        self.work = self
            .work
            .checked_sub(1)
            .ok_or(Error::Limit("navigation nodes"))?;
        Ok(())
    }
    fn add(&mut self, key: &'a [u8], value: &'a Object<'a>) -> Result<()> {
        self.charge()?;
        if key.len() > 1024 {
            return Err(Error::Limit("destination name"));
        }
        self.names.insert(key, value);
        Ok(())
    }
    fn tree(&mut self, d: &'a Dictionary<'a>, depth: u8) -> Result<()> {
        self.charge()?;
        if depth >= 32 {
            return Err(Error::Limit("name tree"));
        }
        if let Ok(a) = d.get_deref(b"Names", self.doc) {
            let a = a.as_array()?;
            if a.len() % 2 != 0 {
                return Err(invalid("name pairs"));
            }
            for pair in a.as_chunks::<2>().0 {
                self.add(pair[0].as_str()?, &pair[1])?;
            }
        }
        if let Ok(kids) = d.get_deref(b"Kids", self.doc) {
            for kid in kids.as_array()? {
                self.tree(self.doc.dereference(kid).as_dict()?, depth + 1)?;
            }
        }
        Ok(())
    }
    pub(crate) fn resolve(&self, mut obj: &'a Object<'a>) -> Result<Destination> {
        for _ in 0..8 {
            match self.doc.dereference(obj) {
                Object::Name(k) | Object::String(k, _) if k.len() <= 1024 => {
                    obj = self
                        .names
                        .get(k.as_slice())
                        .ok_or(invalid("unknown destination"))?;
                }
                Object::Dictionary(d) => obj = d.get(b"D")?,
                Object::Array(a) => {
                    let [id, view, args @ ..] = a.as_slice() else {
                        return Err(invalid("destination array"));
                    };
                    let page = *self
                        .pages
                        .get(&id.as_reference()?)
                        .ok_or(invalid("destination page"))?;
                    let mode = view.as_name()?;
                    let count = match mode {
                        b"XYZ" => 3,
                        b"Fit" | b"FitB" => 0,
                        b"FitH" | b"FitV" | b"FitBH" | b"FitBV" => 1,
                        b"FitR" => 4,
                        _ => return Err(invalid("destination mode")),
                    };
                    if args.len() != count {
                        return Err(invalid("destination parameters"));
                    }
                    let parameters = args
                        .iter()
                        .map(|o| {
                            if matches!(o, Object::Null) {
                                Ok(None)
                            } else {
                                o.as_f64().map(Some)
                            }
                        })
                        .collect::<Result<_>>()?;
                    return Ok(Destination {
                        page,
                        view: String::from_utf8_lossy(mode).into_owned(),
                        parameters,
                    });
                }
                _ => return Err(invalid("destination")),
            }
        }
        Err(Error::Limit("destination references"))
    }
}
/// Resolves an explicit or named local destination.
/// # Errors
/// Rejects unknown names, invalid views and excessive nesting.
pub fn destination(doc: &Document<'_>, obj: &Object<'_>) -> Result<Destination> {
    Index::new(doc)?.resolve(obj)
}
/// Reads the outline tree in display order.
/// # Errors
/// Rejects cycles and excessive outline depth, sizes or counts.
pub fn outlines(doc: &Document<'_>) -> Result<Vec<Outline>> {
    let Ok(root) = doc.catalog()?.get_deref(b"Outlines", doc) else {
        return Ok(Vec::new());
    };
    let mut index = Index::new(doc)?;
    let mut pending = Vec::with_capacity(64);
    if let Ok(first) = root.as_dict()?.get(b"First") {
        pending.push((first, 0u16));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(32);
    let mut bytes = 2usize << 20;
    while let Some((item, depth)) = pending.pop() {
        index.charge()?;
        if depth >= 64 || !seen.insert(item.as_reference()?) {
            return Err(Error::Limit("outline depth or cycle"));
        }
        let d = doc.dereference(item).as_dict()?;
        let raw = d.get_deref(b"Title", doc)?.as_str()?;
        bytes = bytes
            .checked_sub(raw.len())
            .ok_or(Error::Limit("outline titles"))?;
        let decoded = decode_text_string(raw);
        if decoded.had_errors {
            return Err(invalid("outline title"));
        }
        let title = decoded.text;
        let mut target = d.get(b"Dest").ok();
        if let Ok(a) = d.get_deref(b"A", doc) {
            let action = a.as_dict()?;
            if action.get(b"S")?.as_name()? == b"GoTo" {
                target = Some(action.get(b"D")?);
            }
        }
        out.push(Outline {
            title,
            depth,
            target: target.map(|o| index.resolve(o)).transpose()?,
        });
        if let Ok(next) = d.get(b"Next") {
            pending.push((next, depth));
        }
        if let Ok(child) = d.get(b"First") {
            pending.push((child, depth + 1));
        }
    }
    Ok(out)
}

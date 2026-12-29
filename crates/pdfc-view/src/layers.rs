//! Optional content: which layers show.
use crate::doc::Document;
use crate::obj::{Dict, Obj};
use std::collections::HashSet;

/// Visibility expressions nested deeper than this count as visible.
const EXPRESSION_DEPTH_MAX: u32 = 32;
/// Parts of one visibility expression looked at; an expression can hold
/// itself many times over.
const EXPRESSION_PARTS_MAX: u32 = 1 << 16;

/// The layers the default configuration turns off.
#[derive(Debug, Default)]
pub(crate) struct Layers {
    off: HashSet<u32>,
    on: HashSet<u32>,
    base_off: bool,
}

impl Layers {
    pub(crate) fn read(doc: &Document) -> Self {
        let mut l = Self::default();
        let Some(root) = doc.root() else {
            return l;
        };
        let props = doc.get(root, b"OCProperties");
        let Some(props) = props.dict() else {
            return l;
        };
        let config = doc.get(props, b"D");
        let Some(config) = config.dict() else {
            return l;
        };
        let refs = |k: &[u8]| -> HashSet<u32> {
            doc.get(config, k).arr().map_or_else(HashSet::new, |a| {
                a.iter()
                    .filter_map(|o| match o {
                        Obj::Ref(n) => Some(*n),
                        _ => None,
                    })
                    .collect()
            })
        };
        l.off = refs(b"OFF");
        l.on = refs(b"ON");
        l.base_off = doc.get(config, b"BaseState").name() == Some(b"OFF");
        l
    }

    fn group(&self, o: &Obj) -> bool {
        match o {
            Obj::Ref(n) => {
                if self.base_off {
                    self.on.contains(n)
                } else {
                    !self.off.contains(n)
                }
            }
            _ => true,
        }
    }

    /// Whether content that belongs to this group or membership shows.
    pub(crate) fn shown(&self, doc: &Document, o: &Obj) -> bool {
        let r = doc.resolve(o);
        let Some(d) = r.dict() else {
            return true;
        };
        if doc.get(d, b"Type").name() == Some(b"OCMD") || d.raw(b"OCGs").is_some() {
            return self.membership(doc, d);
        }
        self.group(o)
    }

    fn membership(&self, doc: &Document, d: &Dict) -> bool {
        if let Obj::Arr(e) = doc.get(d, b"VE") {
            let mut left = EXPRESSION_PARTS_MAX;
            return self.expression(doc, &Obj::Arr(e), 0, &mut left);
        }
        let list: Vec<Obj> = match d.raw(b"OCGs") {
            Some(o @ Obj::Ref(_)) => match doc.resolve(o) {
                Obj::Arr(a) => a.to_vec(),
                Obj::Dict(_) => vec![o.clone()],
                _ => Vec::new(),
            },
            Some(Obj::Arr(a)) => a.to_vec(),
            _ => Vec::new(),
        };
        let states: Vec<bool> = list
            .iter()
            .filter(|o| !doc.resolve(o).is_null())
            .map(|o| self.group(o))
            .collect();
        if states.is_empty() {
            return true;
        }
        match doc.get(d, b"P").name() {
            Some(b"AllOn") => states.iter().all(|s| *s),
            Some(b"AnyOff") => states.iter().any(|s| !*s),
            Some(b"AllOff") => states.iter().all(|s| !*s),
            _ => states.iter().any(|s| *s),
        }
    }

    fn expression(&self, doc: &Document, o: &Obj, depth: u32, left: &mut u32) -> bool {
        let r = doc.resolve(o);
        let Obj::Arr(a) = &r else {
            return self.group(o);
        };
        if depth > EXPRESSION_DEPTH_MAX || a.is_empty() || *left == 0 {
            return true;
        }
        *left -= 1;
        let op = doc.resolve(&a[0]);
        let mut rest = a[1..]
            .iter()
            .map(|e| self.expression(doc, e, depth + 1, left));
        match op.name() {
            Some(b"And") => rest.all(|v| v),
            Some(b"Or") => rest.any(|v| v),
            Some(b"Not") => !rest.next().unwrap_or(false),
            _ => true,
        }
    }
}

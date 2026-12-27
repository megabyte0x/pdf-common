//! Bounded PDF optional content (ISO 32000-1 §8.11) visibility evaluation.

use pdfc_content::invalid;
use pdfc_core::{Dictionary, Document, Error, Object, ObjectId, Result};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

const MAX_OCGS: usize = 4096;
const MAX_AS_ENTRIES: usize = 256;
const MAX_OCMD_ENTRIES: usize = 1024;
const MAX_VE_DEPTH: u8 = 16;
const MAX_VE_OPS: u32 = 1024;
const MAX_OC_CACHE: usize = 4096;
const MAX_OC_WORK: u64 = 262_144;

/// Policy for PDF optional content (layers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OptionalContent {
    /// Reject optional content with [`Error::Unsupported`] (matches [`crate::render_page`]).
    #[default]
    Reject,
    /// Evaluate document `/OCProperties` default view visibility (OCGs and OCMDs).
    DefaultView,
    /// Ignore optional-content guards and render all layers.
    ShowAll,
}

/// Resolved optional-content visibility state for one document render.
pub(super) struct OcState {
    policy: OptionalContent,
    base_on: bool,
    states: HashMap<ObjectId, bool>,
    cache: RefCell<HashMap<ObjectId, bool>>,
    work: Cell<u64>,
    charged: Cell<u64>,
}

impl OcState {
    /// Builds optional-content state from the document catalog's `/OCProperties`.
    pub(super) fn new(doc: &Document<'_>, policy: OptionalContent) -> Result<Self> {
        let mut state = Self {
            policy,
            base_on: true,
            states: HashMap::new(),
            cache: RefCell::new(HashMap::new()),
            work: Cell::new(MAX_OC_WORK),
            charged: Cell::new(0),
        };
        if policy != OptionalContent::DefaultView {
            return Ok(state);
        }
        let Ok(catalog) = doc.catalog() else {
            return Ok(state);
        };
        if !catalog.has(b"OCProperties") {
            return Ok(state);
        }
        let props = catalog.get_deref(b"OCProperties", doc)?.as_dict()?;
        if props.len() > 64 {
            return Err(Error::Limit("OCProperties"));
        }
        if !props.has(b"D") {
            return Ok(state);
        }
        let d = props.get_deref(b"D", doc)?.as_dict()?;
        if d.len() > 64 {
            return Err(Error::Limit("OC default config"));
        }
        if d.has(b"BaseState") {
            match d.get_deref(b"BaseState", doc)?.as_name()? {
                b"ON" | b"Unchanged" => state.base_on = true,
                b"OFF" => state.base_on = false,
                _ => return Err(invalid("OC BaseState")),
            }
        }
        if d.has(b"ON") {
            state.apply_list(d.get_deref(b"ON", doc)?, true)?;
        }
        if d.has(b"OFF") {
            state.apply_list(d.get_deref(b"OFF", doc)?, false)?;
        }
        if d.has(b"AS") {
            state.apply_usage(doc, d.get_deref(b"AS", doc)?)?;
        }
        Ok(state)
    }

    fn apply_list(&mut self, obj: &Object<'_>, visible: bool) -> Result<()> {
        let items = obj.as_array()?;
        if items.len() > MAX_OCGS {
            return Err(Error::Limit("OCG list"));
        }
        for item in items {
            if let Ok(id) = item.as_reference() {
                if self.states.len() >= MAX_OCGS && !self.states.contains_key(&id) {
                    return Err(Error::Limit("OCG count"));
                }
                self.states.insert(id, visible);
            }
        }
        Ok(())
    }

    fn apply_usage(&mut self, doc: &Document<'_>, obj: &Object<'_>) -> Result<()> {
        let entries = obj.as_array()?;
        if entries.len() > MAX_AS_ENTRIES {
            return Err(Error::Limit("OC usage entries"));
        }
        for entry in entries {
            let dict = doc.dereference(entry).as_dict()?;
            let event = dict
                .get_deref(b"Event", doc)
                .ok()
                .and_then(|o| o.as_name().ok());
            if event != Some(b"View") {
                continue;
            }
            let has_view = dict
                .get_deref(b"Category", doc)
                .ok()
                .and_then(|o| o.as_array().ok())
                .is_some_and(|cats| {
                    cats.iter()
                        .any(|c| doc.dereference(c).as_name().ok() == Some(b"View"))
                });
            if !has_view || !dict.has(b"OCGs") {
                continue;
            }
            let ocgs = dict.get_deref(b"OCGs", doc)?.as_array()?;
            if ocgs.len() > MAX_OCGS {
                return Err(Error::Limit("OC usage OCGs"));
            }
            for item in ocgs {
                let Ok(id) = item.as_reference() else {
                    continue;
                };
                let Ok(ocg_dict) = doc.get_dictionary(id) else {
                    continue;
                };
                let view_state = ocg_dict
                    .get_deref(b"Usage", doc)
                    .ok()
                    .and_then(|u| u.as_dict().ok())
                    .and_then(|u| u.get_deref(b"View", doc).ok())
                    .and_then(|v| v.as_dict().ok())
                    .and_then(|v| v.get_deref(b"ViewState", doc).ok())
                    .and_then(|s| s.as_name().ok());
                if let Some(vs) = view_state {
                    let on = match vs {
                        b"ON" => true,
                        b"OFF" => false,
                        _ => continue,
                    };
                    if self.states.len() >= MAX_OCGS && !self.states.contains_key(&id) {
                        return Err(Error::Limit("OCG count"));
                    }
                    self.states.insert(id, on);
                }
            }
        }
        Ok(())
    }

    pub(super) fn allows_oc(&self) -> bool {
        self.policy != OptionalContent::Reject
    }

    pub(super) fn take_work(&self) -> u64 {
        self.charged.replace(0)
    }

    fn charge_work(&self, cost: u64) -> Result<()> {
        let next = self
            .work
            .get()
            .checked_sub(cost)
            .ok_or(Error::Limit("OC work"))?;
        self.work.set(next);
        self.charged.set(self.charged.get().saturating_add(cost));
        Ok(())
    }

    fn ocg_visible(&self, id: ObjectId) -> bool {
        self.states.get(&id).copied().unwrap_or(self.base_on)
    }

    /// Evaluates whether an OCG reference or OCMD dictionary is visible.
    pub(super) fn is_visible(&self, doc: &Document<'_>, obj: &Object<'_>) -> Result<bool> {
        match self.policy {
            OptionalContent::Reject => return Err(Error::Unsupported("optional content")),
            OptionalContent::ShowAll => return Ok(true),
            OptionalContent::DefaultView => {}
        }
        self.charge_work(1)?;
        if let Object::Reference(id) = *obj {
            if let Some(&visible) = self.cache.borrow().get(&id) {
                return Ok(visible);
            }
            let target = doc.get_object(id)?.as_dict()?;
            let kind = target
                .get_deref(b"Type", doc)
                .ok()
                .and_then(|o| o.as_name().ok());
            let visible = if kind == Some(b"OCMD") || target.has(b"VE") || target.has(b"OCGs") {
                self.eval_ocmd(doc, target)?
            } else {
                self.ocg_visible(id)
            };
            let mut cache = self.cache.borrow_mut();
            if cache.len() < MAX_OC_CACHE {
                cache.insert(id, visible);
            }
            return Ok(visible);
        }
        let dict = obj.as_dict()?;
        self.eval_ocmd(doc, dict)
    }

    fn eval_ocmd(&self, doc: &Document<'_>, dict: &Dictionary<'_>) -> Result<bool> {
        if dict.len() > 64 {
            return Err(Error::Limit("OCMD dictionary"));
        }
        if dict.has(b"VE") {
            let mut ops = MAX_VE_OPS;
            let res = self.eval_ve(doc, dict.get_deref(b"VE", doc)?, 0, &mut ops);
            self.charge_work(u64::from(MAX_VE_OPS - ops))?;
            return res;
        }
        let Some(ocgs_raw) = dict.get(b"OCGs").ok() else {
            return Ok(true);
        };
        let mut values = Vec::new();
        match ocgs_raw {
            Object::Reference(id) => {
                // Could be a single OCG reference OR an indirect array of OCG references.
                match doc.get_object(*id)? {
                    Object::Array(items) => {
                        if items.len() > MAX_OCMD_ENTRIES {
                            return Err(Error::Limit("OCMD OCGs"));
                        }
                        self.charge_work(items.len() as u64)?;
                        for item in items {
                            if let Ok(ocg_id) = item.as_reference() {
                                values.push(self.ocg_visible(ocg_id));
                            }
                        }
                    }
                    Object::Dictionary(_) => values.push(self.ocg_visible(*id)),
                    Object::Null => {}
                    _ => return Err(invalid("OCMD OCGs")),
                }
            }
            Object::Array(items) => {
                if items.len() > MAX_OCMD_ENTRIES {
                    return Err(Error::Limit("OCMD OCGs"));
                }
                self.charge_work(items.len() as u64)?;
                for item in items {
                    if let Ok(ocg_id) = item.as_reference() {
                        values.push(self.ocg_visible(ocg_id));
                    }
                }
            }
            Object::Null => {}
            _ => return Err(invalid("OCMD OCGs")),
        }
        if values.is_empty() {
            return Ok(true);
        }
        let policy = if dict.has(b"P") {
            dict.get_deref(b"P", doc)?.as_name()?
        } else {
            b"AnyOn"
        };
        match policy {
            b"AllOn" => Ok(values.iter().all(|&v| v)),
            b"AnyOn" => Ok(values.iter().any(|&v| v)),
            b"AnyOff" => Ok(values.iter().any(|&v| !v)),
            b"AllOff" => Ok(values.iter().all(|&v| !v)),
            _ => Err(invalid("OCMD policy")),
        }
    }

    fn eval_ve(
        &self,
        doc: &Document<'_>,
        obj: &Object<'_>,
        depth: u8,
        ops: &mut u32,
    ) -> Result<bool> {
        if depth > MAX_VE_DEPTH {
            return Err(Error::Limit("OCMD VE depth"));
        }
        *ops = ops.checked_sub(1).ok_or(Error::Limit("OCMD VE work"))?;
        let items = doc.dereference(obj).as_array()?;
        if items.is_empty() {
            return Err(invalid("OCMD VE array"));
        }
        if items.len() > MAX_OCMD_ENTRIES {
            return Err(Error::Limit("OCMD VE entries"));
        }
        let op = doc.dereference(&items[0]).as_name()?;
        let args = &items[1..];
        let mut eval_arg = |arg: &Object<'_>| -> Result<bool> {
            match arg {
                Object::Reference(id) => match doc.get_object(*id)? {
                    Object::Array(_) => self.eval_ve(doc, arg, depth + 1, ops),
                    Object::Dictionary(_) => {
                        *ops = ops.checked_sub(1).ok_or(Error::Limit("OCMD VE work"))?;
                        Ok(self.ocg_visible(*id))
                    }
                    _ => Err(invalid("OCMD VE operand")),
                },
                Object::Array(_) => self.eval_ve(doc, arg, depth + 1, ops),
                _ => Err(invalid("OCMD VE operand")),
            }
        };
        match op {
            b"Not" => {
                let [single] = args else {
                    return Err(invalid("OCMD VE Not arity"));
                };
                Ok(!eval_arg(single)?)
            }
            b"And" => {
                for arg in args {
                    if !eval_arg(arg)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            b"Or" => {
                for arg in args {
                    if eval_arg(arg)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Err(invalid("OCMD VE operator")),
        }
    }
}

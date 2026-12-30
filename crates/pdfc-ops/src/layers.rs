//! Taking layers (optional content, ISO 32000-2 §8.11) along with a page
//! that is imported from another document: which of them exist, which are
//! switched off, and which rules switch them.
//!
//! Without this a viewer knows nothing of the layers of the imported
//! content and shows all of it, also what its own document hides.

use std::collections::HashMap;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::doc::{DictLocation, dictionary_at, locate_dictionary};
use crate::error::OpsResult;
use crate::level::{MERGE_LAYERS_MAX, SourceLayers, read_layers};

/// Deepest nesting of the list of layers shown to the reader.
const ORDER_DEPTH_MAX: usize = 32;

/// Rewrites lists of layers of the source for the target.
struct Mapper<'s, 'd> {
    source: &'s Document<'d>,
    id_map: &'s HashMap<ObjectId, ObjectId>,
    /// Entries that may still be read, against lists that repeat.
    left: usize,
}

impl Mapper<'_, '_> {
    /// The copied layer for a reference to one.
    fn layer(&self, value: &Object<'_>) -> Option<Object<'static>> {
        let id = value.as_reference().ok()?;
        self.id_map.get(&id).map(|&id| Object::Reference(id))
    }

    /// The copied layers among `values`.
    fn list(&self, values: &[Object<'_>]) -> Vec<Object<'static>> {
        values
            .iter()
            .filter_map(|value| self.layer(value))
            .collect()
    }

    /// `values` without the layers that were not copied, and without the
    /// groups and labels that have no layer left.
    fn order(&mut self, values: &[Object<'_>], depth: usize) -> Vec<Object<'static>> {
        let mut out = Vec::new();
        let mut any = false;
        for value in values {
            if self.left == 0 {
                break;
            }
            self.left -= 1;
            if let Some(layer) = self.layer(value) {
                out.push(layer);
                any = true;
                continue;
            }
            match self.source.dereference(value) {
                Object::Array(items) if depth < ORDER_DEPTH_MAX => {
                    let items = self.order(items, depth + 1);
                    if !items.is_empty() {
                        out.push(Object::Array(items));
                        any = true;
                    }
                }
                label @ Object::String(..) if out.is_empty() => {
                    out.push(label.clone().into_owned());
                }
                _ => {}
            }
        }
        if any { out } else { Vec::new() }
    }

    /// A rule that switches layers on an event, for the copied layers.
    fn usage(&self, value: &Object<'_>) -> Option<Object<'static>> {
        let rule = self.source.dereference(value).as_dict().ok()?;
        let layers = rule.get_deref(b"OCGs", self.source).ok()?;
        let layers = self.list(layers.as_array().ok()?);
        if layers.is_empty() {
            return None;
        }
        let mut copy = Dictionary::with_capacity(3);
        copy.set(
            "Event",
            rule.get_deref(b"Event", self.source)
                .ok()?
                .clone()
                .into_owned(),
        );
        let categories = rule
            .get_deref(b"Category", self.source)
            .ok()?
            .as_array()
            .ok()?;
        let categories = categories.iter().filter_map(|name| {
            let name = self.source.dereference(name);
            name.as_name().ok().map(|name| Object::Name(name.to_vec()))
        });
        copy.set("Category", Object::Array(categories.collect()));
        copy.set("OCGs", Object::Array(layers));
        Some(Object::Dictionary(copy))
    }
}

/// Appends `items` to the array under `key` of the dictionary at `place`.
fn append(
    document: &mut Document<'_>,
    place: &DictLocation,
    key: &str,
    items: Vec<Object<'static>>,
) -> OpsResult<()> {
    if items.is_empty() {
        return Ok(());
    }
    let present = dictionary_at(document, place)?
        .get(key.as_bytes())
        .ok()
        .cloned();
    let mut all: Vec<Object<'static>> = present
        .map(|value| document.dereference(&value).clone().into_owned())
        .and_then(|value| match value {
            Object::Array(items) => Some(items),
            _ => None,
        })
        .unwrap_or_default();
    all.extend(items);
    dictionary_at(document, place)?.set(key, Object::Array(all));
    Ok(())
}

/// Lists in `target` the layers of `source` that `id_map` says were copied
/// (source id to target id), in the state they have in `source` when it is
/// opened. Does nothing when no layer was copied.
///
/// # Errors
/// When the catalog of `target` cannot be updated.
pub(crate) fn carry_layers(
    target: &mut Document<'_>,
    source: &Document<'_>,
    id_map: &HashMap<ObjectId, ObjectId>,
) -> OpsResult<()> {
    let Some(layers) = source
        .catalog()
        .ok()
        .and_then(|catalog| read_layers(source, catalog))
    else {
        return Ok(());
    };
    let SourceLayers {
        groups,
        order,
        off,
        usage,
        locked,
        radio,
        ..
    } = layers;
    let mut mapper = Mapper {
        source,
        id_map,
        left: MERGE_LAYERS_MAX,
    };
    let groups = mapper.list(&groups);
    if groups.is_empty() {
        return Ok(());
    }
    let off = mapper.list(&off);
    let locked = mapper.list(&locked);
    let order = mapper.order(&order, 0);
    let usage = usage.iter().filter_map(|rule| mapper.usage(rule)).collect();
    let radio = radio.iter().filter_map(|set| {
        let set = mapper.list(source.dereference(set).as_array().ok()?);
        (set.len() > 1).then_some(Object::Array(set))
    });
    let radio = radio.collect();

    let catalog = crate::doc::catalog_id(target)?;
    let properties = locate_dictionary(target, catalog, b"OCProperties")?;
    let config = locate_dictionary(target, properties.clone(), b"D")?;
    let base = dictionary_at(target, &config)?
        .get(b"BaseState")
        .ok()
        .cloned();
    let base_off = base.is_some_and(|state| {
        let state = target.dereference(&state).as_name();
        state.is_ok_and(|state| state == b"OFF")
    });
    if base_off {
        // The target hides every layer it does not name.
        let on = groups.iter().filter(|group| !off.contains(group));
        let on = on.cloned().collect();
        append(target, &config, "ON", on)?;
    }
    append(target, &properties, "OCGs", groups)?;
    append(target, &config, "OFF", off)?;
    append(target, &config, "Order", order)?;
    append(target, &config, "AS", usage)?;
    append(target, &config, "Locked", locked)?;
    append(target, &config, "RBGroups", radio)
}

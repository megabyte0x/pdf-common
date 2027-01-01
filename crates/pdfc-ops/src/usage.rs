//! Which shared resources the pages of a part use.
//!
//! Pages often share one list of pictures, fonts and other resources. A
//! copy that follows the whole list gives every page file all of them. So
//! while pages are copied for a split or an extract, [`UsedResources`]
//! holds back the entries of resource dictionaries, and releases an entry
//! once something that is copied mentions its name.
//!
//! What counts as a mention is wide on purpose, so that no page changes:
//!
//! - **Any name in any content counts**, whatever it stands for and
//!   wherever it stands (also in strings and in the data of inline
//!   images). The content is that of the pages, and of every form, tiling
//!   pattern, Type 3 glyph, soft mask and annotation appearance that is
//!   copied with them.
//! - **The names of all content in one output count together.** Content
//!   without resources of its own uses those of the page around it, and
//!   some viewers look there too when its own have no such entry.
//! - Names that stand for color spaces in pictures, shadings, groups and
//!   other color spaces count, and so do the names in the default
//!   appearance string of an annotation.
//! - The default color spaces are always kept: nothing names them.
//! - A resource dictionary that is reached in another way as well is
//!   copied whole.
//! - The first few entries that stand for a handful of names and numbers
//!   stay, such as a line width or a standard font: copying them costs less
//!   than looking for them.
//!
//! When some content cannot be read, or reading it passes a limit, the
//! output keeps every entry. An output with every page of its source needs
//! none of this: nothing in it belongs to a page that was left out.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use pdfc_core::{
    DecodeOptions, Decoded, Dictionary, Document, IdMap, IdSet, Object, ObjectId, Stream,
};

/// Most decoded bytes of one content stream that are searched for names.
const MAX_CONTENT_STREAM_BYTES: usize = 64 << 20;
/// Most decoded content bytes searched for one output.
const MAX_CONTENT_OUTPUT_BYTES: usize = 128 << 20;
/// Most different names taken from one content stream.
const MAX_CONTENT_STREAM_NAMES: usize = 1 << 16;
/// Longest name that is looked for. An entry with a longer one is kept.
const MAX_NAME_BYTES: usize = 255;
/// Most names remembered between the outputs of one source.
const MAX_REMEMBERED_NAMES: usize = 1 << 20;
/// References followed from an entry to the object it stands for.
const MAX_REFERENCE_STEPS: usize = 8;
/// Most small resources that one output copies without a mention.
const MAX_SMALL_RESOURCES: usize = 32;
/// Most values in one of them.
const MAX_SMALL_RESOURCE_VALUES: usize = 32;
/// As many references are compared one by one, without a hash set.
const FEW_REFERENCES: usize = 32;

/// The names in one content stream.
#[derive(Debug, Default)]
struct ContentNames {
    /// Each name once, in the order of the content.
    names: Vec<Box<[u8]>>,
    /// The regular characters it starts with. They belong to a name that
    /// the stream before it breaks off, if that is how a viewer joins them.
    head: Vec<u8>,
    /// Nothing but regular characters.
    all_head: bool,
    /// The name at the very end, which the next stream may go on with.
    tail: Option<Vec<u8>>,
    /// Size of the decoded content.
    decoded_bytes: usize,
}

/// The names found in the content streams of one source, kept for its next
/// outputs: the same form or font is often used by many pages. `None`
/// stands for content that cannot be read.
#[derive(Debug, Default)]
pub(crate) struct NameCache {
    found: Mutex<Remembered>,
}

#[derive(Debug, Default)]
struct Remembered {
    streams: IdMap<Option<Arc<ContentNames>>>,
    names_count: usize,
}

impl NameCache {
    fn names(&self, id: ObjectId, stream: &Stream<'_>) -> Option<Arc<ContentNames>> {
        // Nothing can panic while the lock is held, so what it guards is
        // whole even if it were poisoned.
        let known = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(names) = known.streams.get(&id) {
            return names.clone();
        }
        drop(known);
        let names = read_names(stream).map(Arc::new);
        let count = names.as_ref().map_or(0, |found| found.names.len());
        let mut known = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if known.names_count + count <= MAX_REMEMBERED_NAMES {
            known.names_count += count;
            known.streams.insert(id, names.clone());
        }
        names
    }
}

/// What a value is, by the key it stands under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// Anything else.
    Plain,
    /// A page.
    Page,
    /// A resource dictionary.
    Resources,
    /// One kind of resources by name; `drawn` when they can be content
    /// (`XObject` and `Pattern`).
    Entries { drawn: bool },
    /// A list whose names mean something else (glyphs, filters).
    OtherNames,
}

/// A value to walk.
#[derive(Clone, Copy, Debug)]
struct Node<'s, 'a> {
    value: &'s Object<'a>,
    place: Place,
    /// The indirect object it is in.
    holder: ObjectId,
}

/// Where content is found.
#[derive(Clone, Copy, Debug)]
enum Source {
    /// The `/Contents` of a page.
    Page,
    /// A content stream, or that many dictionaries inside one another with
    /// content streams in the innermost.
    Streams { levels: usize },
}

/// An entry that is held back.
#[derive(Debug)]
struct Held<'s, 'a> {
    value: &'s Object<'a>,
    drawn: bool,
    holder: ObjectId,
}

/// A content stream to search.
#[derive(Debug)]
struct Content {
    id: ObjectId,
    /// It goes on where the one before it in the queue ends.
    goes_on: bool,
}

/// Follows the references of copied objects for one output and holds back
/// the resources that nothing mentions.
#[derive(Debug)]
pub(crate) struct UsedResources<'s, 'a> {
    document: &'s Document<'a>,
    cache: &'s NameCache,
    mentioned: HashSet<Box<[u8]>>,
    held: HashMap<&'s [u8], Vec<Held<'s, 'a>>>,
    /// Objects met only as a resource dictionary or as one kind of
    /// resources.
    places: IdMap<Place>,
    /// Such objects that are also met in another way.
    whole: IdSet,
    /// Objects with entries that were held back at some time.
    holders: IdSet,
    /// What leads to more content, looked into when `contents` is empty:
    /// values and what they are.
    sources: VecDeque<(&'s Object<'a>, Source)>,
    /// Content that is still to be searched.
    contents: VecDeque<Content>,
    /// Content that has been queued, and lists of content.
    queued: IdSet,
    /// A name that the content before broke off.
    broken_off: Option<Vec<u8>>,
    bytes_left: usize,
    small_left: usize,
    /// The copier writes the length of a stream itself, so that the number
    /// behind a reference is not copied.
    skips_lengths: bool,
    /// Every entry is kept, because some content could not be read.
    keeps_all: bool,
    /// Empty between walks, which use its room.
    stack: Vec<Node<'s, 'a>>,
}

impl<'s, 'a> UsedResources<'s, 'a> {
    pub(crate) fn new(document: &'s Document<'a>, cache: &'s NameCache) -> Self {
        Self {
            document,
            cache,
            mentioned: HashSet::new(),
            held: HashMap::new(),
            places: IdMap::default(),
            whole: IdSet::default(),
            holders: IdSet::default(),
            sources: VecDeque::new(),
            contents: VecDeque::new(),
            queued: IdSet::default(),
            broken_off: None,
            bytes_left: MAX_CONTENT_OUTPUT_BYTES,
            small_left: MAX_SMALL_RESOURCES,
            skips_lengths: false,
            keeps_all: false,
            stack: Vec::new(),
        }
    }

    /// For a copier that writes the length of every stream itself.
    pub(crate) fn without_lengths(mut self) -> Self {
        self.skips_lengths = true;
        self
    }

    /// Pushes the references in `object`, which is object `id`, that the
    /// copy has to follow. `planned` holds the objects that are copied so
    /// far. The `/Parent` of a page is skipped.
    pub(crate) fn collect(
        &mut self,
        id: ObjectId,
        object: &'s Object<'a>,
        is_page: bool,
        planned: &IdMap<ObjectId>,
        out: &mut Vec<ObjectId>,
    ) {
        let place = if is_page {
            Place::Page
        } else {
            self.places.get(&id).copied().unwrap_or(Place::Plain)
        };
        if let Object::Stream(stream) = object
            && is_content(&stream.dict)
        {
            self.queue_content(id, false);
        }
        let node = Node {
            value: object,
            place,
            holder: id,
        };
        let mut stack = std::mem::take(&mut self.stack);
        stack.push(node);
        self.stack = self.walk(stack, planned, out);
    }

    /// Notes that the copy follows the references in `out`, which were
    /// collected from something that holds no resources, and pushes what
    /// it has to follow because of that.
    pub(crate) fn collected(&mut self, planned: &IdMap<ObjectId>, out: &mut Vec<ObjectId>) {
        let mut stack = Vec::new();
        for &id in &*out {
            self.make_whole(id, &mut stack);
        }
        self.walk(stack, planned, out);
    }

    /// Call when everything that was collected is planned. Searches content
    /// until an entry is released, and pushes the references in it. When it
    /// pushes none, the entries still held back are not used.
    pub(crate) fn release(&mut self, planned: &IdMap<ObjectId>, out: &mut Vec<ObjectId>) {
        debug_assert_eq!(out.as_slice(), []);
        // Every pass takes something from one of the queues or ends.
        while out.is_empty() && !self.held.is_empty() {
            let mut stack = Vec::new();
            if !self.keeps_all {
                if let Some(content) = self.contents.pop_front() {
                    self.keeps_all = !self.search(&content, &mut stack);
                } else if let Some((value, source)) = self.sources.pop_front() {
                    match source {
                        Source::Page => self.queue_page(value),
                        Source::Streams { levels } => self.queue_streams(value, levels),
                    }
                } else {
                    return;
                }
            }
            if self.keeps_all {
                let mut held: Vec<_> = self.held.drain().collect();
                // In an order that does not change from run to run.
                held.sort_unstable_by_key(|&(name, _)| name);
                for entry in held.into_iter().flat_map(|(_, entries)| entries) {
                    self.follow(&entry, &mut stack);
                }
            }
            self.walk(stack, planned, out);
        }
    }

    /// Removes the entries nothing uses from the copy of object `id`, unless
    /// what they stand for is in `planned` anyway. Call when
    /// [`UsedResources::release`] has nothing more to release.
    pub(crate) fn trim(&self, id: ObjectId, copy: &mut Object<'_>, planned: &IdMap<ObjectId>) {
        if self.held.is_empty() || !self.holders.contains(&id) {
            return;
        }
        debug_assert!(!self.keeps_all);
        let place = self.places.get(&id).copied().unwrap_or(Place::Plain);
        let mut stack = vec![(copy, place)];
        // Every node is pushed at most once.
        while let Some((node, place)) = stack.pop() {
            let dict = match node {
                Object::Dictionary(dict) => dict,
                Object::Stream(stream) => &mut stream.dict,
                Object::Array(items) => {
                    stack.extend(items.iter_mut().map(|item| (item, Place::Plain)));
                    continue;
                }
                _ => continue,
            };
            if matches!(place, Place::Entries { .. }) {
                let is_left_out = |id| !planned.contains_key(&id);
                dict.retain(|name, value| self.is_used(name) || !leads_to(value, is_left_out));
            }
            stack.extend(
                dict.iter_mut()
                    .map(|(key, value)| (value, place_below(place, key))),
            );
        }
    }

    /// `true` for an entry that is followed without waiting for a mention.
    fn is_used(&self, name: &[u8]) -> bool {
        self.keeps_all
            || name.len() > MAX_NAME_BYTES
            || matches!(name, b"DefaultGray" | b"DefaultRGB" | b"DefaultCMYK")
            || self.mentioned.contains(name)
    }

    /// Walks what is on `stack` and pushes the references in it. Returns
    /// the stack, which is empty then.
    fn walk(
        &mut self,
        mut stack: Vec<Node<'s, 'a>>,
        planned: &IdMap<ObjectId>,
        out: &mut Vec<ObjectId>,
    ) -> Vec<Node<'s, 'a>> {
        let first = out.len();
        let mut resources: Vec<(ObjectId, Place)> = Vec::new();
        // Each pass but the first walks objects that were met as resources
        // and are now met in another way, which happens once per object.
        while !stack.is_empty() {
            let mark = out.len();
            while let Some(node) = stack.pop() {
                let place = node.place;
                match node.value {
                    Object::Name(name) => self.mention(name, &mut stack),
                    Object::Reference(id) => match place {
                        Place::Resources | Place::Entries { .. } => resources.push((*id, place)),
                        _ => out.push(*id),
                    },
                    Object::Array(items) => {
                        for item in items.iter().rev() {
                            match item {
                                Object::Name(name) if place != Place::OtherNames => {
                                    self.mention(name, &mut stack);
                                }
                                Object::Reference(_) | Object::Array(_) | Object::Dictionary(_) => {
                                    stack.push(Node {
                                        value: item,
                                        place: Place::Plain,
                                        ..node
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    Object::Dictionary(dict) => self.walk_dictionary(dict, node, &mut stack),
                    Object::Stream(stream) => {
                        self.walk_dictionary(&stream.dict, node, &mut stack);
                    }
                    _ => {}
                }
            }
            if !self.places.is_empty() {
                for &id in &out[mark..] {
                    self.make_whole(id, &mut stack);
                }
            }
            self.place(&mut resources, first, planned, out, &mut stack);
        }
        stack
    }

    /// Notes what the references in `resources` stand for and pushes them.
    fn place(
        &mut self,
        resources: &mut Vec<(ObjectId, Place)>,
        first: usize,
        planned: &IdMap<ObjectId>,
        out: &mut Vec<ObjectId>,
        stack: &mut Vec<Node<'s, 'a>>,
    ) {
        if resources.is_empty() {
            return;
        }
        // Looking through a few is faster than hashing them.
        let others = &out[first..];
        let other: IdSet = if others.len() > FEW_REFERENCES {
            others.iter().copied().collect()
        } else {
            IdSet::default()
        };
        let few = others.len().min(FEW_REFERENCES);
        for (id, place) in resources.drain(..) {
            match self.places.get(&id) {
                Some(&known) if known == place => {}
                // Two kinds of resources in one dictionary.
                Some(_) => self.make_whole(id, stack),
                None => {
                    let met = planned.contains_key(&id)
                        || out[first..first + few].contains(&id)
                        || other.contains(&id);
                    if !met && !self.whole.contains(&id) {
                        self.places.insert(id, place);
                    }
                }
            }
            out.push(id);
        }
    }

    /// Notes that object `id` is met in another way than as resources. When
    /// it was taken for resources before, it is walked again in full.
    fn make_whole(&mut self, id: ObjectId, stack: &mut Vec<Node<'s, 'a>>) {
        if self.places.remove(&id).is_some() {
            self.whole.insert(id);
            if let Some(object) = self.document.objects.get(&id) {
                stack.push(Node {
                    value: object,
                    place: Place::Plain,
                    holder: id,
                });
            }
        }
    }

    fn walk_dictionary(
        &mut self,
        dict: &'s Dictionary<'a>,
        node: Node<'s, 'a>,
        stack: &mut Vec<Node<'s, 'a>>,
    ) {
        let Node { place, holder, .. } = node;
        let is_stream = matches!(node.value, Object::Stream(_));
        if let Place::Entries { drawn } = place {
            for (name, value) in dict.iter() {
                let entry = Held {
                    value,
                    drawn,
                    holder,
                };
                if self.is_used(name) || !has_reference(value) {
                    self.follow(&entry, stack);
                } else if self.small_left > 0
                    && self
                        .target(value)
                        .is_some_and(|(_, object)| is_small(object))
                {
                    self.small_left -= 1;
                    self.follow(&entry, stack);
                } else {
                    self.held.entry(name).or_default().push(entry);
                    self.holders.insert(holder);
                }
            }
            return;
        }
        for (key, value) in dict.iter() {
            match key {
                b"Parent" if place == Place::Page => continue,
                b"Length" if is_stream && self.skips_lengths => continue,
                b"Contents" if place == Place::Page => {
                    self.sources.push_back((value, Source::Page));
                }
                // The group of a soft mask, the glyphs of a font, and the
                // appearances of an annotation, which can have states.
                b"G" => self.queue_source(value, 0),
                b"CharProcs" => self.queue_source(value, 1),
                b"AP" => self.queue_source(value, 2),
                b"ColorSpace" | b"CS" => {
                    if let Object::Name(name) = value {
                        self.mention(name, stack);
                    }
                }
                b"DA" => {
                    if let Object::String(text, _) = value {
                        for name in names_in(text).names {
                            self.mention(&name, stack);
                        }
                    }
                }
                _ => {}
            }
            if matches!(
                value,
                Object::Reference(_) | Object::Array(_) | Object::Dictionary(_)
            ) {
                stack.push(Node {
                    value,
                    place: place_below(place, key),
                    holder,
                });
            }
        }
    }

    /// Releases the entries called `name`, now and from here on.
    fn mention(&mut self, name: &[u8], stack: &mut Vec<Node<'s, 'a>>) {
        if name.len() > MAX_NAME_BYTES || self.mentioned.contains(name) {
            return;
        }
        self.mentioned.insert(name.into());
        for entry in self.held.remove(name).unwrap_or_default() {
            self.follow(&entry, stack);
        }
    }

    fn follow(&mut self, entry: &Held<'s, 'a>, stack: &mut Vec<Node<'s, 'a>>) {
        if entry.drawn {
            self.queue_source(entry.value, 0);
        }
        stack.push(Node {
            value: entry.value,
            place: Place::Plain,
            holder: entry.holder,
        });
    }

    /// The object `value` leads to, when it is an indirect one.
    fn target(&self, value: &Object<'_>) -> Option<(ObjectId, &'s Object<'a>)> {
        let mut id = value.as_reference().ok()?;
        for _ in 0..MAX_REFERENCE_STEPS {
            match self.document.objects.get(&id)? {
                Object::Reference(next) => id = *next,
                object => return Some((id, object)),
            }
        }
        None
    }

    /// Queues the content of a page.
    fn queue_page(&mut self, value: &'s Object<'a>) {
        let value = match self.target(value) {
            Some((id, Object::Stream(_))) => return self.queue_content(id, false),
            // A list that many pages share is looked into once.
            Some((id, _)) if !self.queued.insert(id) => return,
            Some((_, object)) => object,
            None => value,
        };
        match value {
            Object::Array(items) => {
                let mut goes_on = false;
                for item in items {
                    match self.target(item) {
                        Some((id, Object::Stream(_))) => {
                            // All of them, also one that is queued already:
                            // it can end a name of the one before.
                            self.queued.insert(id);
                            self.contents.push_back(Content { id, goes_on });
                            goes_on = true;
                        }
                        // Viewers pass over what is missing.
                        Some((_, Object::Null)) | None => {}
                        Some(_) => self.keeps_all = true,
                    }
                }
            }
            Object::Null | Object::Reference(_) => {}
            _ => self.keeps_all = true,
        }
    }

    fn queue_source(&mut self, value: &'s Object<'a>, levels: usize) {
        self.sources.push_back((value, Source::Streams { levels }));
    }

    /// Queues the content streams that `value` leads to, directly or through
    /// up to `levels` dictionaries.
    fn queue_streams(&mut self, value: &'s Object<'a>, levels: usize) {
        let mut pending = vec![(value, levels)];
        // An indirect object is looked into once, a direct one has one
        // place in the file.
        while let Some((value, levels)) = pending.pop() {
            let value = match self.target(value) {
                Some((id, Object::Stream(stream))) => {
                    if !is_picture(&stream.dict) {
                        self.queue_content(id, false);
                    }
                    continue;
                }
                Some((id, object)) => {
                    if levels == 0 || !self.queued.insert(id) {
                        continue;
                    }
                    object
                }
                None => value,
            };
            if levels > 0
                && let Object::Dictionary(dict) = value
            {
                pending.extend(dict.iter().map(|(_, value)| (value, levels - 1)));
            }
        }
    }

    fn queue_content(&mut self, id: ObjectId, goes_on: bool) {
        if self.queued.insert(id) {
            self.contents.push_back(Content { id, goes_on });
        }
    }

    /// Mentions every name in `content`. `false` when it cannot be read.
    fn search(&mut self, content: &Content, stack: &mut Vec<Node<'s, 'a>>) -> bool {
        if self.keeps_all {
            return false;
        }
        let Some(Object::Stream(stream)) = self.document.objects.get(&content.id) else {
            return false;
        };
        let Some(found) = self.cache.names(content.id, stream) else {
            return false;
        };
        let Some(left) = self.bytes_left.checked_sub(found.decoded_bytes) else {
            return false;
        };
        self.bytes_left = left;
        for name in &found.names {
            self.mention(name, stack);
        }
        let mut broken_off = self.broken_off.take().filter(|_| content.goes_on);
        if let Some(mut name) = broken_off.take() {
            name.extend_from_slice(&found.head);
            if found.all_head && name.len() <= MAX_NAME_BYTES {
                // It may go on in the stream after this one.
                broken_off = Some(name.clone());
            }
            for name in spellings(&name) {
                self.mention(&name, stack);
            }
        }
        self.broken_off = broken_off.or_else(|| found.tail.clone());
        true
    }
}

/// What a value under `key` of a dictionary at `place` is.
fn place_below(place: Place, key: &[u8]) -> Place {
    match (place, key) {
        (Place::Resources, b"XObject" | b"Pattern") => Place::Entries { drawn: true },
        (Place::Resources, b"Font" | b"ExtGState" | b"ColorSpace" | b"Shading" | b"Properties") => {
            Place::Entries { drawn: false }
        }
        (Place::Plain | Place::Page, b"Resources") => Place::Resources,
        (_, b"Differences" | b"Filter" | b"ProcSet") => Place::OtherNames,
        _ => Place::Plain,
    }
}

/// `true` for a stream that says itself that it is content: a form, a
/// tiling pattern, or anything else with resources.
fn is_content(dict: &Dictionary<'_>) -> bool {
    let is_form = dict
        .get_optional(b"Subtype")
        .and_then(|subtype| subtype.as_name().ok())
        == Some(b"Form");
    is_form || ((dict.has(b"PatternType") || dict.has(b"Resources")) && !is_picture(dict))
}

fn is_picture(dict: &Dictionary<'_>) -> bool {
    dict.get_optional(b"Subtype")
        .is_some_and(|subtype| subtype.as_name().is_ok_and(|name| name == b"Image"))
}

/// `true` when `value` leads to another object.
fn has_reference(value: &Object<'_>) -> bool {
    leads_to(value, |_| true)
}

/// `true` when `value` holds a reference to one of `targets`.
fn leads_to(value: &Object<'_>, targets: impl Fn(ObjectId) -> bool) -> bool {
    let mut pending = vec![value];
    // Every node is pushed once.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) if targets(*id) => return true,
            Object::Array(items) => pending.extend(items),
            Object::Dictionary(dict) => pending.extend(dict.iter().map(|(_, value)| value)),
            _ => {}
        }
    }
    false
}

/// `true` for a few names and numbers that lead nowhere.
fn is_small(value: &Object<'_>) -> bool {
    let mut pending = vec![value];
    let mut values = 1;
    // Ends with the limit at the latest.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(_) | Object::String(..) | Object::Stream(_) => return false,
            Object::Array(items) => {
                values += items.len();
                pending.extend(items.iter().take(MAX_SMALL_RESOURCE_VALUES));
            }
            Object::Dictionary(dict) => {
                values += dict.len();
                let entries = dict.iter().take(MAX_SMALL_RESOURCE_VALUES);
                pending.extend(entries.map(|(_, value)| value));
            }
            _ => {}
        }
        if values > MAX_SMALL_RESOURCE_VALUES {
            return false;
        }
    }
    true
}

/// The names in the content `stream`, or `None` when it cannot be read.
fn read_names(stream: &Stream<'_>) -> Option<ContentNames> {
    if !is_plainly_coded(&stream.dict) {
        return None;
    }
    let options = DecodeOptions {
        max_output: MAX_CONTENT_STREAM_BYTES,
    };
    let found = if stream.dict.has(b"Filter") {
        match stream.decode(&options).ok()? {
            Decoded::Data(data) => names_in(&data),
            // A picture, which is no content.
            Decoded::Image { .. } => ContentNames::default(),
        }
    } else if stream.content.len() <= MAX_CONTENT_STREAM_BYTES {
        names_in(&stream.content)
    } else {
        return None;
    };
    (found.names.len() <= MAX_CONTENT_STREAM_NAMES).then_some(found)
}

/// `true` when the content is in the file and its filters are given in a
/// form that `Stream::decode` reads.
fn is_plainly_coded(dict: &Dictionary<'_>) -> bool {
    let is_name = |value: &Object<'_>| matches!(value, Object::Name(_));
    let filters = dict
        .get_optional(b"Filter")
        .is_none_or(|value| match value {
            Object::Array(items) => items.iter().all(is_name),
            value => is_name(value) || value.is_null(),
        });
    let keys = [b"DecodeParms".as_slice(), b"DP"];
    let mut parameters = keys.iter().filter_map(|key| dict.get_optional(key));
    filters && !dict.has(b"F") && !parameters.any(has_reference)
}

/// Which bytes can stand in a name: all but white space and delimiters.
const REGULAR: [bool; 256] = {
    let mut regular = [true; 256];
    let special = b"\0\t\n\x0C\r ()<>[]{}/%";
    let mut at = 0;
    while at < special.len() {
        regular[special[at] as usize] = false;
        at += 1;
    }
    regular
};

/// The regular characters that `data` starts with.
fn regular_start(data: &[u8]) -> &[u8] {
    let end = data.iter().position(|&byte| !REGULAR[usize::from(byte)]);
    &data[..end.unwrap_or(data.len())]
}

/// Calls `found` with the place of every slash in `data`.
fn each_slash(data: &[u8], mut found: impl FnMut(usize)) {
    const BLOCK_BYTES: usize = 32;
    const LOW: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let (blocks, rest) = data.as_chunks::<BLOCK_BYTES>();
    for (number, block) in blocks.iter().enumerate() {
        // Without a branch per byte, so that it compiles to vector code.
        if block
            .iter()
            .fold(0, |any, &byte| any | u8::from(byte == b'/'))
            == 0
        {
            continue;
        }
        for (word, bytes) in block.as_chunks::<8>().0.iter().enumerate() {
            let zero_for_slash = u64::from_le_bytes(*bytes) ^ (LOW * b'/' as u64);
            // The high bit of every byte that is zero, and of no other.
            let mut marks = !(((zero_for_slash & !HIGH) + !HIGH) | zero_for_slash) & HIGH;
            while marks != 0 {
                found(number * BLOCK_BYTES + word * 8 + marks.trailing_zeros() as usize / 8);
                marks &= marks - 1;
            }
        }
    }
    let start = data.len() - rest.len();
    for (place, _) in rest.iter().enumerate().filter(|&(_, &byte)| byte == b'/') {
        found(start + place);
    }
}

/// The last different short names, each as one number. Content uses the
/// same few again and again.
#[derive(Default)]
struct Recent {
    names: [u64; 8],
    oldest: usize,
}

impl Recent {
    /// `true` when `name` is among them; otherwise it takes the place of
    /// the oldest one.
    fn has(&mut self, name: &[u8]) -> bool {
        if name.len() > 7 {
            return false;
        }
        // Names of different lengths differ in the last byte, which is
        // never zero.
        let mut number = [0; 8];
        number[..name.len()].copy_from_slice(name);
        number[7] = name.len() as u8 + 1;
        let number = u64::from_le_bytes(number);
        if self.names.contains(&number) {
            return true;
        }
        self.names[self.oldest] = number;
        self.oldest = (self.oldest + 1) % self.names.len();
        false
    }
}

/// Everything in `data` that a viewer could read as a name.
fn names_in(data: &[u8]) -> ContentNames {
    let head = regular_start(data);
    let mut found = ContentNames {
        head: head[..head.len().min(MAX_NAME_BYTES + 1)].to_vec(),
        all_head: head.len() == data.len(),
        decoded_bytes: data.len(),
        ..ContentNames::default()
    };
    let mut seen: HashSet<&[u8]> = HashSet::new();
    let mut recent = Recent::default();
    each_slash(data, |slash| {
        let rest = &data[slash + 1..];
        // One more than the longest name tells that it is too long.
        let name = regular_start(&rest[..rest.len().min(MAX_NAME_BYTES + 1)]);
        if name.len() > MAX_NAME_BYTES {
            return;
        }
        if name.len() == rest.len() {
            found.tail = Some(name.to_vec());
        }
        if !recent.has(name) && seen.len() <= MAX_CONTENT_STREAM_NAMES && seen.insert(name) {
            found.names.extend(spellings(name));
        }
    });
    found
}

/// `name` as it is written, and with its `#xx` escapes decoded if it has any.
fn spellings(name: &[u8]) -> impl Iterator<Item = Box<[u8]>> {
    let decoded = name.contains(&b'#').then(|| decode_escapes(name));
    std::iter::once(name.into()).chain(decoded)
}

fn decode_escapes(name: &[u8]) -> Box<[u8]> {
    let digit = |at: usize| char::from(*name.get(at)?).to_digit(16);
    let mut decoded = Vec::with_capacity(name.len());
    let mut at = 0;
    while let Some(&byte) = name.get(at) {
        if byte == b'#'
            && let (Some(high), Some(low)) = (digit(at + 1), digit(at + 2))
        {
            decoded.push((high * 16 + low) as u8);
            at += 3;
        } else {
            decoded.push(byte);
            at += 1;
        }
    }
    decoded.into()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn names(data: &[u8]) -> Vec<String> {
        let names = names_in(data).names;
        let text = names.iter().map(|name| String::from_utf8_lossy(name));
        text.map(String::from).collect()
    }

    fn plain(content: Vec<u8>) -> Stream<'static> {
        Stream::new(Dictionary::new(), content)
    }

    #[test]
    fn names_end_at_white_space_and_delimiters() {
        let found = names(b"/A/B[/C]/D(/E)/F<</G 1>>/H\0/I\x0C/J%/K\n/L{}/M /A /");
        let expected = [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "",
        ];
        assert_eq!(found, expected);
        assert_eq!(names(b"/a#41#4 /#zz"), ["a#41#4", "aA#4", "#zz", "#zz"]);
        assert_eq!(names(b"nothing here"), [""; 0]);
    }

    #[test]
    fn names_are_found_at_every_place_in_a_block() {
        for start in 0..200 {
            let mut data = vec![b' '; start];
            data.extend_from_slice(b"/Name1 /Name2");
            assert_eq!(names(&data), ["Name1", "Name2"], "{start}");
        }
    }

    #[test]
    fn the_ends_of_content_are_noted() {
        let ends = |data: &[u8]| {
            let found = names_in(data);
            (found.head, found.all_head, found.tail)
        };
        assert_eq!(ends(b""), (vec![], true, None));
        assert_eq!(ends(b"ab"), (b"ab".to_vec(), true, None));
        assert_eq!(ends(b"ab /c"), (b"ab".to_vec(), false, Some(b"c".to_vec())));
        assert_eq!(ends(b" /c "), (vec![], false, None));
        assert_eq!(ends(b"/"), (vec![], false, Some(vec![])));
    }

    #[test]
    fn long_names_are_passed_over() {
        let longest = "n".repeat(MAX_NAME_BYTES);
        assert_eq!(names(format!("/{longest}").as_bytes()), [longest.as_str()]);
        assert_eq!(names(format!("/{longest}n").as_bytes()), [""; 0]);
        // And an entry with such a name is kept without a mention.
        let document = Document::with_version("1.7");
        let cache = NameCache::default();
        let used = UsedResources::new(&document, &cache);
        assert!(!used.is_used(longest.as_bytes()));
        assert!(used.is_used(format!("{longest}n").as_bytes()));
    }

    #[test]
    fn content_is_read_up_to_its_limits() {
        let of_names = |count: usize| {
            let list = (0..count).fold(String::new(), |list, number| {
                list + "/" + &number.to_string()
            });
            read_names(&plain(list.into_bytes())).map(|found| found.names.len())
        };
        let most = MAX_CONTENT_STREAM_NAMES;
        assert_eq!(of_names(most), Some(most));
        assert_eq!(of_names(most + 1), None);
        let of_bytes = |count: usize| read_names(&plain(vec![b' '; count])).is_some();
        assert!(of_bytes(MAX_CONTENT_STREAM_BYTES));
        assert!(!of_bytes(MAX_CONTENT_STREAM_BYTES + 1));
        // Packed content is measured unpacked.
        let mut packed = plain(vec![b' '; MAX_CONTENT_STREAM_BYTES + 1]);
        packed.compress(1);
        assert!(packed.content.len() < 1 << 20);
        assert!(read_names(&packed).is_none());
    }

    #[test]
    fn an_output_reads_a_limited_amount() {
        let mut document = Document::with_version("1.7");
        let mut content = plain(vec![b' '; MAX_CONTENT_STREAM_BYTES]);
        content.compress(1);
        let most = MAX_CONTENT_OUTPUT_BYTES / MAX_CONTENT_STREAM_BYTES;
        let ids: Vec<ObjectId> = (0..=most)
            .map(|_| document.add_object(content.clone()))
            .collect();
        let cache = NameCache::default();
        let mut used = UsedResources::new(&document, &cache);
        for (place, &id) in ids.iter().enumerate() {
            let content = Content { id, goes_on: false };
            assert_eq!(used.search(&content, &mut Vec::new()), place < most);
        }
    }

    #[test]
    fn the_cache_stops_growing() {
        let cache = NameCache::default();
        let list = (0..MAX_CONTENT_STREAM_NAMES)
            .fold(String::new(), |list, n| list + "/" + &n.to_string());
        let content = plain(list.into_bytes());
        let most = MAX_REMEMBERED_NAMES / MAX_CONTENT_STREAM_NAMES;
        for id in 0..most as u32 + 2 {
            let found = cache.names((id, 0), &content).unwrap();
            assert_eq!(found.names.len(), MAX_CONTENT_STREAM_NAMES);
        }
        let known = cache.found.lock().unwrap();
        assert_eq!(
            (known.streams.len(), known.names_count),
            (most, MAX_REMEMBERED_NAMES)
        );
    }
}

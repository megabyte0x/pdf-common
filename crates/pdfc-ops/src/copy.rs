//! Copying pages (and everything they reference) into a new document.
//! Shared by [`crate::merge`] and [`crate::split`].

use std::collections::VecDeque;
use std::io::Write;

use pdfc_core::{Dictionary, Document, IdMap, IdSet, IdState, Object, ObjectId, ObjectWriter};

use crate::about::{AboutOutput, opening_destination};
use crate::level::{LevelOutput, NamedUses, SourceLevel, collect_named_uses};
use crate::merge::{MergeError, MergeNoteKind, NamedDestinations};
use crate::part_pages::{self, PartFilter, PartNodes, Rebuilt};
use crate::pdf20::{DeveloperExtension, add_extension, carried_extensions};
use crate::portfolio::Portfolio;
use crate::requirements::{Requirement, add_requirement, read_requirements};
use crate::structure::{SourceEdits, SourceStructure, StructureOutput};
use crate::text::encode_text;
use crate::usage::{NameCache, UsedResources};

const CATALOG_ID: ObjectId = (1, 0);
const PAGES_ID: ObjectId = (2, 0);

/// Which source objects are copied, and under which new ids.
struct CopyPlan {
    /// The selected page ids of the source.
    selected: IdSet,
    /// Source id to output id, for every object copied once.
    id_map: IdMap<ObjectId>,
    /// Extra output ids of pages selected more than once.
    repeats: Vec<(ObjectId, ObjectId)>,
    /// Source ids that stand for objects the output already has.
    shared: IdSet,
}

/// The pages of one source that a plan is made for.
struct Source<'s> {
    /// Every page of the source, once.
    all_pages: &'s [ObjectId],
    /// The pages to copy, in order; a page may repeat.
    selected: &'s [ObjectId],
    /// The document parts, when the pages are marked with them.
    parts: Option<&'s PartNodes>,
}

impl<'s> Source<'s> {
    const fn of(
        all_pages: &'s [ObjectId],
        selected: &'s [ObjectId],
        parts: Option<&'s PartNodes>,
    ) -> Self {
        Self {
            all_pages,
            selected,
            parts,
        }
    }
}

/// The objects copied from one source, under their output ids. They may
/// borrow stream contents from the source file.
pub(crate) type Copied<'s> = Vec<(ObjectId, Object<'s>)>;

/// Plans and copies the pages of one source after another and ends the
/// output document. What it keeps between sources (`'a`) does not borrow
/// from their files.
pub(crate) struct OutputBuilder<'a> {
    /// Copied objects that the end of the output still changes; the others
    /// are written out as soon as their input is copied.
    held: Vec<(ObjectId, Object<'a>)>,
    next_object_number: u32,
    page_ids: Vec<ObjectId>,
    /// Combined tags, when the inputs are tagged.
    structure: Option<StructureOutput<'a>>,
    /// Combined bookmarks, forms and other document-level data of a merge.
    level: Option<LevelOutput<'a>>,
    /// What every source declares about itself, kept for the output.
    declared: Declared,
    /// Metadata and settings for the output as a whole.
    pub(crate) about: AboutOutput<'a>,
    /// The page an extract opens at.
    opening: Option<Object<'a>>,
    /// The collections of several inputs in one.
    portfolio: Option<Portfolio>,
}

/// Declarations of the sources that hold for the pages copied from them:
/// developer extensions, requirements, and whether a source has document
/// parts.
#[derive(Debug, Default)]
struct Declared {
    extensions: Vec<DeveloperExtension>,
    requirements: Vec<Requirement>,
    /// The sources appended so far.
    sources: usize,
    /// Those of them that have document parts, by position.
    with_parts: Vec<usize>,
}

impl Declared {
    /// Takes over what `document` declares. `parts` says whether its
    /// pages are marked with their document parts.
    fn note(&mut self, document: &Document<'_>, parts: bool) {
        for extension in carried_extensions(document) {
            if !self.extensions.contains(&extension) {
                self.extensions.push(extension);
            }
        }
        for requirement in read_requirements(document) {
            if !self.requirements.contains(&requirement) {
                self.requirements.push(requirement);
            }
        }
        if parts {
            self.with_parts.push(self.sources);
        }
        self.sources += 1;
    }

    /// Writes the declarations into the finished `output`, whose pages in
    /// order are `pages`, and returns the sources whose document parts
    /// could not be kept.
    fn write(self, output: &mut Document<'_>, pages: &[ObjectId]) -> Vec<usize> {
        // A declaration the output's version cannot hold is left out.
        for extension in &self.extensions {
            let _ = add_extension(output, extension);
        }
        for requirement in &self.requirements {
            let _ = add_requirement(output, requirement);
        }
        if self.with_parts.is_empty() || part_pages::rebuild(output, pages) != Rebuilt::Removed {
            return Vec::new();
        }
        self.with_parts
    }
}

impl<'a> OutputBuilder<'a> {
    pub(crate) fn new() -> Self {
        Self {
            held: Vec::new(),
            next_object_number: 3,
            page_ids: Vec::new(),
            structure: None,
            level: None,
            declared: Declared::default(),
            about: AboutOutput::default(),
            opening: None,
            portfolio: None,
        }
    }

    /// A builder for a merge of whole documents that carries their
    /// document-level data. `languages` are the catalog languages of the
    /// tagged inputs (empty when none is tagged), `untagged` says whether
    /// other inputs have no tags, and `common_base` is the base address
    /// that all inputs share.
    pub(crate) fn documents(
        languages: &[Option<Vec<u8>>],
        untagged: bool,
        common_base: Option<Vec<u8>>,
    ) -> Result<Self, MergeError> {
        let mut builder = if languages.is_empty() {
            Self::new()
        } else {
            Self::tagged(languages)?
        };
        if untagged && let Some(structure) = &mut builder.structure {
            structure.set_partial();
        }
        let outline = builder.alloc_id()?;
        builder.level = Some(LevelOutput::new(outline, common_base));
        Ok(builder)
    }

    /// Takes over the combined collections of the inputs.
    pub(crate) fn start_portfolio(&mut self, portfolio: Portfolio) {
        if let Some((input, name)) = portfolio.initial() {
            self.level().initial = Some((input, encode_text(&name)));
        }
        self.portfolio = Some(portfolio);
    }

    /// The combined collections of the inputs, if there are several.
    pub(crate) const fn portfolio(&self) -> Option<&Portfolio> {
        self.portfolio.as_ref()
    }

    /// A builder that combines the tags of `languages.len()` tagged inputs,
    /// given the catalog language of each.
    pub(crate) fn tagged(languages: &[Option<Vec<u8>>]) -> Result<Self, MergeError> {
        let mut builder = Self::new();
        let ids = [
            builder.alloc_id()?,
            builder.alloc_id()?,
            builder.alloc_id()?,
        ];
        builder.structure = Some(StructureOutput::new(languages.len(), ids, languages));
        Ok(builder)
    }

    fn alloc_id(&mut self) -> Result<ObjectId, MergeError> {
        let number = self.next_object_number;
        self.next_object_number = number
            .checked_add(1)
            .ok_or_else(|| MergeError::Invalid("merged PDF object ID overflow".to_string()))?;
        Ok((number, 0))
    }

    /// Copies `selected` pages of `document` (in that order; repeats
    /// allowed) with every object they reach. When pages are left out, so
    /// are the resources that the content of the others does not name (see
    /// [`crate::usage`]); `names` keeps what that content names for the next
    /// outputs. `all_pages` lists every page of the source so that
    /// unselected pages are not dragged in through links; references to them
    /// become `null`. `parts` are the document parts of the source, when its
    /// pages are marked with them.
    pub(crate) fn append_used<'s>(
        &mut self,
        document: &Document<'s>,
        all_pages: &[ObjectId],
        selected: &[ObjectId],
        parts: Option<&PartNodes>,
        names: &NameCache,
    ) -> Result<Copied<'s>, MergeError> {
        assert_ne!(selected, []);
        debug_assert!(self.structure.is_none());
        self.declared.note(document, parts.is_some());
        let source = Source::of(all_pages, selected, parts);
        let chosen: IdSet = selected.iter().copied().collect();
        let has_all_pages = all_pages.iter().all(|page| chosen.contains(page));
        let mut used =
            (!has_all_pages).then(|| UsedResources::new(document, names).without_lengths());
        let named = NamedDestinations::Refused;
        let plan = self.plan(document, &source, None, named, None, used.as_mut())?;
        self.opening = opening_destination(document, |page| {
            let copied = plan.selected.contains(&page);
            copied.then(|| plan.id_map.get(&page).copied()).flatten()
        })
        .map(Object::into_owned);
        let copied = plan.id_map.iter().map(|(&o, &n)| (o, n));
        let mut objects = Vec::with_capacity(plan.id_map.len() + plan.repeats.len());
        for (old_id, new_id) in copied.chain(plan.repeats.iter().copied()) {
            if let Some(original) = document.objects.get(&old_id) {
                let mut original = original.clone();
                if let Some(used) = &used {
                    used.trim(old_id, &mut original, &plan.id_map);
                }
                objects.push((new_id, copy_object(&plan, old_id, original)));
            }
        }
        Ok(objects)
    }

    /// Copies `selected` pages of `document` like
    /// [`OutputBuilder::append_used`], but with all their resources, and
    /// moves the objects out of `document` instead of cloning them.
    pub(crate) fn append_pages_owned<'s>(
        &mut self,
        mut document: Document<'s>,
        all_pages: &[ObjectId],
        selected: &[ObjectId],
        named: NamedDestinations,
        parts: Option<&PartNodes>,
    ) -> Result<Copied<'s>, MergeError> {
        assert_ne!(selected, []);
        debug_assert!(self.structure.is_none());
        self.declared.note(&document, parts.is_some());
        let source = Source::of(all_pages, selected, parts);
        let plan = self.plan(&document, &source, None, named, None, None)?;
        let mut objects = Vec::with_capacity(plan.id_map.len() + plan.repeats.len());
        // Repeated pages are clones of an object that is moved below.
        for &(old_id, new_id) in &plan.repeats {
            if let Some(original) = document.objects.get(&old_id) {
                objects.push((new_id, copy_object(&plan, old_id, original.clone())));
            }
        }
        for (&old_id, &new_id) in &plan.id_map {
            if let Some(original) = document.objects.remove(&old_id) {
                objects.push((new_id, copy_object(&plan, old_id, original)));
            }
        }
        Ok(objects)
    }

    /// Copies a whole document of a merge, moving its objects: `selected`
    /// pages in that order (a page may repeat in an untagged document),
    /// the tags in `structure` when it is tagged, and the document-level
    /// data in `level`. `all_pages` lists each page once.
    pub(crate) fn append_document<'s>(
        &mut self,
        mut document: Document<'s>,
        all_pages: &[ObjectId],
        selected: &[ObjectId],
        structure: Option<SourceStructure<'s>>,
        level: SourceLevel<'s>,
        parts: Option<&PartNodes>,
    ) -> Result<Copied<'s>, MergeError> {
        assert_ne!(selected, []);
        assert!(self.level.is_some());
        self.declared.note(&document, parts.is_some());
        let mut uses = NamedUses::default();
        let named = NamedDestinations::Ignored;
        let extras = Some((&level, &mut uses));
        let source = Source::of(all_pages, selected, parts);
        let plan = self.plan(&document, &source, structure.as_ref(), named, extras, None)?;
        if structure.is_some() && !plan.repeats.is_empty() {
            return Err(MergeError::Unsupported(
                "repeating a page of a tagged PDF is not supported by the Rust PDF merger",
            ));
        }
        let mut tags = structure
            .as_ref()
            .map(|source| self.begin_tagged(&document, source, &plan));
        let new_id = |id: ObjectId| plan.id_map.get(&id).copied();
        let edits = self.level().begin_source(&level, uses, new_id);
        let mut objects = Vec::with_capacity(plan.id_map.len() + plan.repeats.len());
        let mut push = |(old_id, new_id): (ObjectId, ObjectId), original: Object<'s>| {
            let mut copy = copy_object(&plan, old_id, original);
            if let Some(tags) = &mut tags {
                StructureOutput::edit(tags, old_id, &mut copy);
            }
            edits.apply(old_id, &mut copy);
            objects.push((new_id, copy));
        };
        // Repeated pages are clones of an object that is moved below.
        for &(old_id, new_id) in &plan.repeats {
            if let Some(original) = document.objects.get(&old_id) {
                push((old_id, new_id), original.clone());
            }
        }
        for (&old_id, &new_id) in &plan.id_map {
            if !plan.shared.contains(&old_id)
                && let Some(original) = document.objects.remove(&old_id)
            {
                push((old_id, new_id), original);
            }
        }
        if let (Some(source), Some(tags)) = (structure, &tags) {
            self.finish_tagged(source, tags, &plan);
        }
        self.level()
            .finish_source(level, &edits, selected.len(), |value| {
                remap_object_references(value, &plan.id_map);
            });
        Ok(objects)
    }

    fn level(&mut self) -> &mut LevelOutput<'a> {
        #[allow(clippy::expect_used)] // Callers use the documents constructor.
        self.level.as_mut().expect("a document-level output")
    }

    fn structure(&mut self) -> &mut StructureOutput<'a> {
        #[allow(clippy::expect_used)] // Callers use the tagged constructor.
        self.structure.as_mut().expect("a tagged output")
    }

    fn begin_tagged(
        &mut self,
        document: &Document<'_>,
        source: &SourceStructure<'_>,
        plan: &CopyPlan,
    ) -> SourceEdits {
        self.structure()
            .begin_source(document, source, |id| plan.id_map.get(&id).copied())
    }

    fn finish_tagged(&mut self, source: SourceStructure<'_>, edits: &SourceEdits, plan: &CopyPlan) {
        self.structure().finish_source(source, edits, |value| {
            remap_object_references(value, &plan.id_map);
        });
    }

    /// Allocates output ids for the selected pages and every object they
    /// reach, validating each reached object. `used` holds back the
    /// resources that the pages do not use.
    fn plan<'d, 's>(
        &mut self,
        document: &'d Document<'s>,
        source: &Source<'_>,
        structure: Option<&SourceStructure<'_>>,
        named: NamedDestinations,
        mut level: Option<(&SourceLevel<'_>, &mut NamedUses)>,
        mut used: Option<&mut UsedResources<'d, 's>>,
    ) -> Result<CopyPlan, MergeError> {
        let (all_pages, selected) = (source.all_pages, source.selected);
        let selected_set: IdSet = selected.iter().copied().collect();
        // Document parts without a selected page stay behind.
        let filter = source.parts.map(|parts| parts.filter(document, selected));
        let filter = filter.as_ref();
        let mut excluded = collect_excluded_ids(document, all_pages);
        excluded.extend(all_pages.iter().filter(|id| !selected_set.contains(id)));

        let mut id_map: IdMap<ObjectId> =
            IdMap::with_capacity_and_hasher(document.objects.len(), IdState::default());
        let mut queue: VecDeque<ObjectId> = VecDeque::new();
        let mut repeats: Vec<(ObjectId, ObjectId)> = Vec::new();
        for &page_id in selected {
            let new_id = self.alloc_id()?;
            self.page_ids.push(new_id);
            if let std::collections::hash_map::Entry::Vacant(slot) = id_map.entry(page_id) {
                slot.insert(new_id);
                queue.push_back(page_id);
            } else {
                repeats.push((page_id, new_id));
            }
        }

        let checked = named != NamedDestinations::Ignored;
        let mut shared = IdSet::default();
        let mut referenced = Vec::new();
        let mut pending = Vec::new();
        if let Some(source) = structure {
            if let Some(output) = &self.structure {
                for (old_id, new_id) in output.shared_ids(document, source) {
                    excluded.insert(old_id);
                    shared.insert(old_id);
                    id_map.insert(old_id, new_id);
                }
            }
            referenced.extend(source.extra_roots());
            for value in source.extra_values() {
                if checked {
                    crate::merge::validate_supported_object(document, value, &mut pending)?;
                }
                collect_object_references(value, false, &mut pending, &mut referenced);
            }
            self.enqueue(
                document,
                &referenced,
                (&excluded, filter),
                &mut id_map,
                &mut queue,
            )?;
        }
        if let Some((source, _)) = &level {
            excluded.extend(source.excluded());
            referenced.clear();
            referenced.extend(source.roots());
            for value in source.values() {
                collect_object_references(value, false, &mut pending, &mut referenced);
            }
            self.enqueue(
                document,
                &referenced,
                (&excluded, filter),
                &mut id_map,
                &mut queue,
            )?;
        }
        // The document's own scripts.
        let mut lasting: IdSet = IdSet::default();
        if let Some((source, uses)) = &mut level {
            for event in source.events() {
                collect_named_uses(document, event, uses, false, &mut pending);
            }
            for script in source.scripts() {
                match script {
                    Object::Reference(id) => lasting.insert(*id),
                    direct => {
                        collect_named_uses(document, direct, uses, true, &mut pending);
                        true
                    }
                };
            }
        }
        // Each id is queued at most once (on its first insertion into
        // `id_map`), so the loop runs at most once per source object.
        loop {
            let Some(old_id) = queue.pop_front() else {
                let Some(used) = &mut used else {
                    break;
                };
                referenced.clear();
                used.release(&id_map, &mut referenced);
                if referenced.is_empty() {
                    break;
                }
                self.enqueue(
                    document,
                    &referenced,
                    (&excluded, filter),
                    &mut id_map,
                    &mut queue,
                )?;
                continue;
            };
            let Some(object) = document.objects.get(&old_id) else {
                continue;
            };
            if checked {
                crate::merge::validate_supported_object(document, object, &mut pending)?;
            }
            if let Some((_, uses)) = &mut level {
                let lasting = lasting.contains(&old_id);
                collect_named_uses(document, object, uses, lasting, &mut pending);
            }
            referenced.clear();
            let is_page = selected_set.contains(&old_id);
            if let Some(used) = &mut used {
                used.collect(old_id, object, is_page, &id_map, &mut referenced);
            } else {
                collect_object_references(object, is_page, &mut pending, &mut referenced);
            }
            self.enqueue(
                document,
                &referenced,
                (&excluded, filter),
                &mut id_map,
                &mut queue,
            )?;
        }

        // Every selected page got an id, and at least one was not a repeat.
        debug_assert!(selected.iter().all(|id| id_map.contains_key(id)));
        debug_assert!(repeats.len() < selected.len());
        Ok(CopyPlan {
            selected: selected_set,
            id_map,
            repeats,
            shared,
        })
    }

    /// Gives every new target in `referenced` an output id and queues it.
    fn enqueue(
        &mut self,
        document: &Document<'_>,
        referenced: &[ObjectId],
        (excluded, filter): (&IdSet, Option<&PartFilter<'_>>),
        id_map: &mut IdMap<ObjectId>,
        queue: &mut VecDeque<ObjectId>,
    ) -> Result<(), MergeError> {
        for &target_id in referenced {
            if excluded.contains(&target_id)
                || filter.is_some_and(|filter| filter.drops(target_id))
                || !document.objects.contains_key(&target_id)
            {
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = id_map.entry(target_id) {
                slot.insert(self.alloc_id()?);
                queue.push_back(target_id);
            }
        }
        Ok(())
    }

    /// Serialises `copied`, the only objects of this output, compactly with
    /// the page tree and catalog.
    pub(crate) fn finish(
        mut self,
        copied: Copied<'_>,
        version: String,
    ) -> Result<Vec<u8>, MergeError> {
        let content = |(_, object): &(ObjectId, Object<'_>)| match object {
            Object::Stream(stream) => stream.content.len(),
            _ => 0,
        };
        let content: usize = copied.iter().map(content).sum();
        let mut bytes = Vec::with_capacity(content + copied.len() * 64 + 1024);
        // By reference, as a merge in memory: one copy of the code.
        let mut writer = ObjectWriter::new(&mut bytes, &version).map_err(write_error)?;
        let with_parts = !self.declared.with_parts.is_empty();
        self.write_copied(&mut writer, copied, with_parts)?;
        self.finish_to(writer, version)?;
        Ok(bytes)
    }

    /// Writes the objects copied from one source to `writer`, so that a
    /// merge of many inputs holds the objects of one input at a time.
    /// Streams are written in full and the other objects are packed into
    /// object streams, as [`Document::save_modern`] does.
    ///
    /// The objects that the end of the output still looks at are kept: the
    /// first and last bookmark of every input, which are chained when all
    /// inputs are known, what the document does when it opens, and with
    /// `keep_plain` every object that is not a
    /// stream (the document parts are written again at the end from the
    /// pages and parts of all inputs).
    pub(crate) fn write_copied<W: Write>(
        &mut self,
        writer: &mut ObjectWriter<W>,
        mut copied: Copied<'_>,
        keep_plain: bool,
    ) -> Result<(), MergeError> {
        // The objects were copied in the order of a hash map. Sorted, the
        // same inputs always give the same file.
        copied.sort_unstable_by_key(|(id, _)| *id);
        let chains = self.level.iter().flat_map(LevelOutput::last_chain_ends);
        let tagged = self
            .structure
            .iter()
            .flat_map(StructureOutput::last_chain_ends);
        let events = self.level.iter().flat_map(LevelOutput::event_ids);
        let ends: Vec<ObjectId> = chains.chain(tagged).chain(events).collect();
        debug_assert!(ends.len() <= 6);
        for (id, object) in copied {
            let is_stream = matches!(object, Object::Stream(_));
            if !is_stream && (keep_plain || id.1 != 0 || ends.contains(&id)) {
                self.held.push((id, object.into_owned()));
                continue;
            }
            self.write_out(writer, id, &object)?;
        }
        Ok(())
    }

    /// Writes one finished object: a stream in full, any other object
    /// into the object stream being collected.
    fn write_out<W: Write>(
        &mut self,
        writer: &mut ObjectWriter<W>,
        id: ObjectId,
        object: &Object<'_>,
    ) -> Result<(), MergeError> {
        if id.1 != 0 || matches!(object, Object::Stream(_)) {
            return writer.write_object(id, object).map_err(write_error);
        }
        writer.pack_object(id.0, object).map_err(write_error)?;
        if writer.packed_objects() == ObjectWriter::<W>::PACKED_OBJECTS_MAX {
            let container = self.alloc_id()?;
            writer.flush_packed(container.0).map_err(write_error)?;
        }
        Ok(())
    }

    /// Ends an output written with [`OutputBuilder::write_copied`]: adds the
    /// page tree, the catalog and the document-level data, writes them
    /// with the objects that were kept, and ends the file. `version`
    /// is the one `writer` was started with: which declarations the
    /// catalog may hold depends on it. Returns what changed on the way, by
    /// input.
    pub(crate) fn finish_to<W: Write>(
        mut self,
        mut writer: ObjectWriter<W>,
        version: String,
    ) -> Result<Vec<(usize, MergeNoteKind)>, MergeError> {
        let (merged, notes, next) = self.assemble_parts(version);
        self.next_object_number = next;
        for (&id, object) in &merged.objects {
            self.write_out(&mut writer, id, object)?;
        }
        let container = self.alloc_id()?;
        writer.flush_packed(container.0).map_err(write_error)?;
        let xref = self.alloc_id()?;
        writer
            .finish(&merged.trailer, xref.0)
            .map_err(write_error)?;
        Ok(notes)
    }

    /// The document of everything this builder still holds, with the page
    /// tree, the catalog and the document-level data added; what changed
    /// on the way, by input; and the first object number that is free.
    fn assemble_parts(
        &mut self,
        version: String,
    ) -> (Document<'a>, Vec<(usize, MergeNoteKind)>, u32) {
        let this = std::mem::replace(self, Self::new());
        let (merged, notes) = this.assemble(version);
        let last = merged.objects.keys().next_back().map_or(0, |id| id.0);
        let next = merged.max_id.max(last).saturating_add(1);
        (merged, notes, next)
    }

    fn assemble(self, version: String) -> (Document<'a>, Vec<(usize, MergeNoteKind)>) {
        let mut merged = Document::with_version(version);
        merged.objects.extend(self.held);
        merged.max_id = self.next_object_number.saturating_sub(1);
        let mut pages = Dictionary::with_capacity(3);
        pages.set("Type", Object::name("Pages"));
        pages.set(
            "Kids",
            Object::Array(
                self.page_ids
                    .iter()
                    .copied()
                    .map(Object::Reference)
                    .collect(),
            ),
        );
        pages.set("Count", self.page_ids.len());
        merged.objects.insert(PAGES_ID, Object::Dictionary(pages));
        let mut catalog = Dictionary::with_capacity(2);
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("Pages", Object::Reference(PAGES_ID));
        let identifier = self
            .structure
            .as_ref()
            .and_then(StructureOutput::identifier);
        if let Some(structure) = self.structure {
            structure.write(&mut merged, &mut catalog);
        }
        let mut initial = None;
        let mut notes = match self.level {
            Some(mut level) => {
                initial = level.initial.take();
                level.write(&mut merged, &mut catalog)
            }
            None => Vec::new(),
        };
        if let Some(opening) = self.opening {
            catalog.set("OpenAction", opening);
        }
        merged
            .objects
            .insert(CATALOG_ID, Object::Dictionary(catalog));
        merged.trailer.set("Root", Object::Reference(CATALOG_ID));
        let without_parts = self.declared.write(&mut merged, &self.page_ids);
        let removed = MergeNoteKind::DocumentPartsRemoved;
        notes.extend(without_parts.into_iter().map(|input| (input, removed)));
        if let Some(portfolio) = self.portfolio {
            let initial = initial.map(|(_, name)| name);
            let lost = portfolio.write(&mut merged, initial.as_deref());
            let removed = MergeNoteKind::CollectionRemoved;
            notes.extend(lost.into_iter().map(|input| (input, removed)));
        }
        self.about.write(&mut merged, identifier.as_ref());
        (merged, notes)
    }
}

/// `original`, source object `old_id`, as it is in the output: with
/// references to output ids, and a selected page under the new page tree.
fn copy_object<'s>(plan: &CopyPlan, old_id: ObjectId, original: Object<'s>) -> Object<'s> {
    let mut copy = original;
    remap_object_references(&mut copy, &plan.id_map);
    if plan.selected.contains(&old_id) {
        if let Object::Dictionary(page) = &mut copy {
            page.set("Parent", Object::Reference(PAGES_ID));
        }
    } else if let Object::Stream(stream) = &mut copy {
        stream.dict.set("Length", stream.content.len());
    }
    copy
}

/// A failed write to the target of a merge.
#[allow(clippy::needless_pass_by_value)] // `map_err` hands it over.
fn write_error(error: pdfc_core::Error) -> MergeError {
    MergeError::Invalid(format!("the merged PDF could not be written: {error}"))
}

/// Objects never copied: the catalog, every page-tree ancestor of a page,
/// object and cross-reference streams, linearization dictionaries, and
/// every `/Pages` or `/Catalog` dictionary.
fn collect_excluded_ids(document: &Document<'_>, page_ids: &[ObjectId]) -> IdSet {
    let mut excluded = IdSet::with_capacity_and_hasher(page_ids.len() + 16, IdState::default());
    if let Ok(root_id) = document.trailer.get(b"Root").and_then(Object::as_reference) {
        excluded.insert(root_id);
    }
    let parent_of = |id: ObjectId| {
        document
            .objects
            .get(&id)
            .and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Parent").ok())
            .and_then(|o| o.as_reference().ok())
    };
    for &page_id in page_ids {
        let mut parent = parent_of(page_id);
        while let Some(parent_id) = parent {
            if !excluded.insert(parent_id) {
                break;
            }
            parent = parent_of(parent_id);
        }
    }
    for (&object_id, object) in &document.objects {
        let is_structural = match object {
            Object::Stream(stream) => {
                matches!(stream.dict.type_name(), Some(b"ObjStm" | b"XRef"))
            }
            Object::Dictionary(dict) => {
                dict.has(b"Linearized") || matches!(dict.type_name(), Some(b"Pages" | b"Catalog"))
            }
            _ => false,
        };
        if is_structural {
            excluded.insert(object_id);
        }
    }
    excluded
}

/// Pushes `values` so that the first of them is popped first, which keeps
/// a stack walk in pre-order (the order a recursive walk would visit).
pub(crate) fn push_reversed<'o, 'a: 'o>(
    pending: &mut Vec<&'o Object<'a>>,
    values: impl Iterator<Item = &'o Object<'a>>,
) {
    let mark = pending.len();
    pending.extend(values);
    pending[mark..].reverse();
}

/// Collects outgoing references in pre-order; a page's `/Parent` and a
/// stream's `/Length` are skipped. `pending` is scratch space for the
/// walk and is left empty.
fn collect_object_references<'o, 'a: 'o>(
    object: &'o Object<'a>,
    skip_parent: bool,
    pending: &mut Vec<&'o Object<'a>>,
    out: &mut Vec<ObjectId>,
) {
    assert_eq!(pending.len(), 0);
    let is_walked = |value: &&Object<'_>| {
        matches!(
            value,
            Object::Reference(_) | Object::Array(_) | Object::Dictionary(_) | Object::Stream(_)
        )
    };
    match object {
        Object::Dictionary(dict) if skip_parent => {
            let values = dict.iter().filter(|(key, _)| *key != b"Parent");
            push_reversed(pending, values.map(|(_, value)| value).filter(is_walked));
        }
        _ => pending.push(object),
    }
    // Every node is pushed at most once, so the loop runs at most once per
    // node of `object`.
    while let Some(node) = pending.pop() {
        match node {
            Object::Reference(id) => out.push(*id),
            Object::Array(items) => push_reversed(pending, items.iter().filter(is_walked)),
            Object::Dictionary(dict) => {
                push_reversed(
                    pending,
                    dict.iter().map(|(_, value)| value).filter(is_walked),
                );
            }
            Object::Stream(stream) => {
                let values = stream.dict.iter().filter(|(key, _)| *key != b"Length");
                push_reversed(pending, values.map(|(_, value)| value).filter(is_walked));
            }
            _ => {}
        }
    }
    debug_assert_eq!(pending.len(), 0);
}

/// Rewrites references through `id_map`; references to objects that were
/// not copied become `null`. The order of the walk does not matter here.
fn remap_object_references(object: &mut Object<'_>, id_map: &IdMap<ObjectId>) {
    // Only nested containers go on the stack, so flat objects allocate
    // nothing.
    let mut pending = Vec::new();
    remap_value(object, id_map, &mut pending);
    // Every container is pushed at most once, so the loop runs at most once
    // per node of `object`.
    while let Some(node) = pending.pop() {
        match node {
            Object::Array(items) => {
                for item in items {
                    remap_value(item, id_map, &mut pending);
                }
            }
            Object::Dictionary(dict) => {
                for (_, value) in dict.iter_mut() {
                    remap_value(value, id_map, &mut pending);
                }
            }
            Object::Stream(stream) => {
                for (_, value) in stream.dict.iter_mut() {
                    remap_value(value, id_map, &mut pending);
                }
            }
            _ => unreachable!("only containers are pushed"),
        }
    }
}

/// Remaps `value` if it is a reference, or queues it if it is a container.
fn remap_value<'o, 'a>(
    value: &'o mut Object<'a>,
    id_map: &IdMap<ObjectId>,
    pending: &mut Vec<&'o mut Object<'a>>,
) {
    match value {
        Object::Reference(id) => match id_map.get(id) {
            Some(&new_id) => *id = new_id,
            None => *value = Object::Null,
        },
        Object::Array(_) | Object::Dictionary(_) | Object::Stream(_) => pending.push(value),
        _ => {}
    }
}

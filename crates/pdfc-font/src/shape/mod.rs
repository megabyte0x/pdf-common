//! Horizontal character mapping, script preparation, GSUB and GPOS.
//!
//! The processing order follows the OpenType layout model: characters are
//! mapped through `cmap` (honouring variation sequences), glyph classes
//! come from GDEF (or from Unicode when GDEF has none), GSUB features run
//! in script-specific stages, default-ignorable characters are
//! hidden, glyphs get their `hmtx` advances, GPOS features (or the `kern`
//! table when GPOS has no `kern` feature) adjust them, marks lose their
//! advance, and attachment offsets are accumulated.

mod accel;
mod arabic;
pub(crate) use arabic::ArabicPlan;
mod complex;
pub use complex::ComplexScript;
pub(crate) mod buffer;
pub(crate) mod context;
mod fallback;
pub(crate) mod gpos;
pub(crate) mod gsub;
mod indic;
pub(crate) mod lookups;
mod normalize;
pub(crate) mod unicode;
mod unicode_data;

use std::sync::{Arc, Mutex};

use crate::error::{FontError, Result};
use crate::font::{Font, GlyphId};
use crate::reader::u16_at;
use crate::shape::buffer::{
    HIDDEN, IGNORABLE, IS_ZWJ, IS_ZWNJ, Info, LIGATED, MASK_GLOBAL, SubstBuffer,
};
use crate::shape::gpos::{Gpos, Pos, PosBuffer};
use crate::shape::gsub::Gsub;
use crate::shape::lookups::LookupTable;
use crate::shape::unicode::SpaceKind;
use crate::tables::gdef::{Gdef, props};
use crate::tables::kern::Kern;
use crate::tables::layout::LayoutTable;
use crate::tag::Tag;

/// Info flag: a space character drawn with the space glyph.
const SPACE_FALLBACK: u8 = 0x20;

/// One budget shared by planning, substitutions and positioning. Optional
/// matchers return None on exhaustion, so the failure stays latched until
/// the caller checks it even when the last candidate fails to match.
pub(crate) struct Operations(std::cell::Cell<Option<usize>>);

impl Operations {
    fn check(&self) -> Result<()> {
        self.spend(0)
    }

    fn spend(&self, count: usize) -> Result<()> {
        let left = self.0.get().and_then(|n| n.checked_sub(count));
        self.0.set(left);
        left.map(|_| ())
            .ok_or(FontError::LimitExceeded("layout operations"))
    }
}

/// A feature setting: `value` 0 turns a feature off, 1 turns it on, and
/// larger values pick an alternate (for alternate substitutions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Feature {
    /// Feature tag, such as `smcp`.
    pub tag: Tag,
    /// Feature value.
    pub value: u32,
}

impl Feature {
    /// A feature setting.
    #[must_use]
    pub const fn new(tag: &[u8; 4], value: u32) -> Self {
        Self {
            tag: Tag::new(tag),
            value,
        }
    }
}

/// Pen direction for horizontal positioning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunDirection {
    /// Add the advance after placing a glyph.
    Ltr,
    /// Subtract the advance before placing a glyph.
    Rtl,
}

/// One glyph of a [`GlyphRun`], in font units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PositionedGlyph {
    /// The glyph.
    pub glyph: GlyphId,
    /// UTF-8 byte offset of the first character this glyph stands for.
    /// Glyphs of one cluster (a base, its marks, a ligature's parts) share
    /// it; clusters never decrease along the run.
    pub cluster: u32,
    /// Horizontal advance.
    pub x_advance: i32,
    /// Vertical advance (0 in horizontal layout).
    pub y_advance: i32,
    /// Horizontal offset of the glyph from the pen position.
    pub x_offset: i32,
    /// Vertical offset of the glyph from the pen position.
    pub y_offset: i32,
}

/// Glyphs in source order. [`Font::layout_arabic`] uses a right-hand origin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlyphRun {
    /// Positioned glyphs.
    pub glyphs: Vec<PositionedGlyph>,
}

impl GlyphRun {
    /// Total horizontal advance, in font units.
    #[must_use]
    pub fn advance_width(&self) -> i64 {
        self.glyphs.iter().map(|g| i64::from(g.x_advance)).sum()
    }
}

/// Lookup plans kept per font: one per (mode, script, language, user
/// features) combination recently laid out.
const PLAN_CACHE_ENTRIES_MAX: usize = 8;
/// Runs with more user features than this build their plans each time.
const PLAN_CACHE_FEATURES_MAX: usize = 16;

/// Layout tables of a font, decoded once.
#[derive(Debug, Default)]
pub(crate) struct LayoutData {
    gdef: Gdef,
    gsub: Option<LookupTable>,
    gpos: Option<LookupTable>,
    kern: Kern,
    table_error: Option<FontError>,
    plans: Mutex<PlanCache>,
    /// `hmtx` advance of every glyph (0 when unreadable).
    advances: Box<[u16]>,
    /// Where GDEF, GSUB and GPOS are in the font data (empty when absent).
    ranges: [std::ops::Range<usize>; 3],
}

/// What a run's plans depend on besides the font.
#[derive(Debug, PartialEq, Eq)]
struct PlanKey {
    mode: ComplexScript,
    script: &'static [Tag],
    language: Option<Tag>,
    features: Vec<Feature>,
}

/// The GSUB and GPOS plans of one run, with the operations building them
/// cost, which a cached copy still charges.
#[derive(Debug)]
struct Plans {
    gsub: Option<Plan>,
    gpos: Option<Plan>,
    kern_enabled: bool,
    ops: usize,
}

/// Recently built plans, replaced round robin.
#[derive(Debug, Default)]
struct PlanCache {
    entries: Vec<(PlanKey, Arc<Plans>)>,
    next: usize,
}

impl PlanCache {
    fn find(&self, key: &PlanKey) -> Option<Arc<Plans>> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, plans)| Arc::clone(plans))
    }

    fn insert(&mut self, key: PlanKey, plans: Arc<Plans>) {
        debug_assert!(self.entries.len() <= PLAN_CACHE_ENTRIES_MAX);
        if self.entries.len() < PLAN_CACHE_ENTRIES_MAX {
            self.entries.push((key, plans));
        } else {
            self.entries[self.next] = (key, plans);
            self.next = (self.next + 1) % PLAN_CACHE_ENTRIES_MAX;
        }
    }
}

impl LayoutData {
    pub(crate) fn load(font: &Font<'_>) -> Self {
        let n = font.num_glyphs();
        let work = font.limits().max_layout_table_work;
        let at = |tag: &[u8; 4]| font.table(Tag::new(tag));
        let mut table_error = None;
        let mut parse = |tag, pos| match LookupTable::parse(at(tag)?, 0, pos, n, work) {
            Ok(table) => {
                if let Some(error) = &table.error {
                    table_error.get_or_insert_with(|| error.clone());
                }
                Some(table)
            }
            Err(error) => {
                table_error.get_or_insert(error);
                None
            }
        };
        Self {
            gdef: at(b"GDEF")
                .map(|b| Gdef::parse(b, 0, n))
                .unwrap_or_default(),
            gsub: parse(b"GSUB", false),
            gpos: parse(b"GPOS", true),
            table_error,
            kern: at(b"kern").map(|b| Kern::parse(b, 0)).unwrap_or_default(),
            plans: Mutex::default(),
            advances: font.advance_widths(),
            ranges: [b"GDEF", b"GSUB", b"GPOS"]
                .map(|tag| font.table_range(Tag::new(tag)).unwrap_or_default()),
        }
    }

    /// The plans of a run, from the cache when the same key was planned
    /// before. A cached plan charges `ops` what building it cost, so the
    /// layout budget fails exactly where it would without the cache.
    fn plans(
        &self,
        font: &Font<'_>,
        key: PlanKey,
        user: &[Feature],
        ops: &Operations,
    ) -> Result<Arc<Plans>> {
        let cacheable = user.len() <= PLAN_CACHE_FEATURES_MAX;
        if cacheable
            && let Ok(cache) = self.plans.lock()
            && let Some(plans) = cache.find(&key)
        {
            drop(cache);
            ops.spend(plans.ops)?;
            return Ok(plans);
        }
        let before = ops.0.get().unwrap_or(0);
        let mut defaults = Vec::with_capacity(DEFAULT_FEATURES.len() + 20);
        defaults.extend(
            DEFAULT_FEATURES
                .iter()
                .map(|&(t, s)| (Tag::new(t), 1, s, MASK_GLOBAL)),
        );
        key.mode.prepare_features(&mut defaults);
        let list = feature_list(user, ops, defaults)?;
        let table = |tag| font.table(Tag::new(tag)).unwrap_or_default();
        let gsub = self
            .gsub
            .as_ref()
            .map(|t| {
                plan(
                    table(b"GSUB"),
                    &t.table,
                    key.script,
                    key.language,
                    &list,
                    ops,
                )
            })
            .transpose()?;
        let gpos = self
            .gpos
            .as_ref()
            .map(|t| {
                plan(
                    table(b"GPOS"),
                    &t.table,
                    key.script,
                    key.language,
                    &list,
                    ops,
                )
            })
            .transpose()?;
        let after = ops.0.get().unwrap_or(0);
        debug_assert!(after <= before);
        let spent = before.saturating_sub(after);
        let plans = Arc::new(Plans {
            gsub,
            gpos,
            kern_enabled: list.iter().any(|f| f.0 == Tag::new(b"kern") && f.1 != 0),
            ops: spent,
        });
        if cacheable && let Ok(mut cache) = self.plans.lock() {
            cache.insert(key, Arc::clone(&plans));
        }
        Ok(plans)
    }
}

/// Features applied by default: (tag, GSUB stage).
const DEFAULT_FEATURES: [(&[u8; 4], u8); 22] = [
    (b"rvrn", 0),
    (b"ltra", 1),
    (b"ltrm", 1),
    (b"trak", 1),
    (b"Harf", 1),
    (b"HARF", 1),
    (b"Buzz", 1),
    (b"BUZZ", 1),
    (b"abvm", 1),
    (b"blwm", 1),
    (b"ccmp", 1),
    (b"locl", 1),
    (b"mark", 1),
    (b"mkmk", 1),
    (b"rlig", 1),
    (b"calt", 1),
    (b"clig", 1),
    (b"curs", 1),
    (b"dist", 1),
    (b"kern", 1),
    (b"liga", 1),
    (b"rclt", 1),
];

/// One planned lookup entry in a [`Plan`].
#[derive(Clone, Copy, Debug)]
struct PlanEntry {
    lookup: u16,
    stage: u8,
    mask: u8,
    value: u32,
}

/// Lookups to run for one table: stored flat sorted by `(stage, lookup)`
/// with per-stage `(start, end)` bounds in `stage_bounds`.
#[derive(Debug, Default)]
struct Plan {
    entries: Vec<PlanEntry>,
    stage_bounds: [(usize, usize); 16],
    /// Whether the chosen language system has a `kern` feature.
    has_kern: bool,
}

impl Plan {
    #[inline]
    fn stage(&self, id: usize) -> &[PlanEntry] {
        let (start, end) = self.stage_bounds[id];
        &self.entries[start..end]
    }

    fn finalize(&mut self) {
        self.entries.sort_by_key(|e| (e.stage, e.lookup));
        self.entries.dedup_by(|b, a| {
            a.stage == b.stage
                && a.lookup == b.lookup
                && a.mask == b.mask
                && (a.value == b.value || a.mask == MASK_GLOBAL)
        });
        let mut cursor = 0;
        for (stage, bounds) in self.stage_bounds.iter_mut().enumerate() {
            let start = cursor;
            while cursor < self.entries.len() && usize::from(self.entries[cursor].stage) == stage {
                cursor += 1;
            }
            *bounds = (start, cursor);
        }
    }
}

/// The features to apply, with user settings merged over the defaults.
fn feature_list(
    user: &[Feature],
    ops: &Operations,
    mut list: Vec<(Tag, u32, u8, u8)>,
) -> Result<Vec<(Tag, u32, u8, u8)>> {
    for f in user {
        ops.spend(list.len())?;
        match list.iter_mut().find(|e| e.0 == f.tag) {
            Some(e) => e.1 = f.value,
            None => list.push((f.tag, f.value, 1, MASK_GLOBAL)),
        }
    }
    Ok(list)
}

/// Borrow a counted list, ignoring incomplete trailing indices as in
/// the tolerant layout path. Each iterator step reads exactly one index.
fn indices(data: &[u8], at: usize) -> impl ExactSizeIterator<Item = u16> + Clone + '_ {
    let count = usize::from(u16_at(data, at).unwrap_or(0));
    data.get(at + 2..)
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .take(count)
        .map(|&b| u16::from_be_bytes(b))
}

impl Plan {
    fn add(
        &mut self,
        data: &[u8],
        at: usize,
        (_, value, stage, mask): (Tag, u32, u8, u8),
        ops: &Operations,
    ) -> Result<()> {
        let lookups = indices(data, at + 2);
        let count = lookups.len();
        ops.spend(count)?;
        self.entries
            .try_reserve(count)
            .map_err(|_| FontError::LimitExceeded("lookup plan"))?;
        self.entries.extend(lookups.map(|lookup| PlanEntry {
            lookup,
            stage,
            mask,
            value,
        }));
        Ok(())
    }
}

/// Collect selected lookups, accounting for both tables before execution.
fn plan(
    data: &[u8],
    table: &LayoutTable,
    script: &[Tag],
    language: Option<Tag>,
    features: &[(Tag, u32, u8, u8)],
    ops: &Operations,
) -> Result<Plan> {
    let mut plan = Plan::default();
    let fallback = [Tag::new(b"DFLT"), Tag::new(b"dflt"), Tag::new(b"latn")];
    let scripts = usize::from(u16_at(data, table.scripts).unwrap_or(0));
    ops.spend(scripts * (script.len() + fallback.len()))?;
    let Some(script_at) = table
        .find_script(data, script)
        .or_else(|| table.find_script(data, &fallback))
    else {
        return Ok(plan);
    };
    let mut selected = None;
    if let Some(tag) = language {
        let count = usize::from(u16_at(data, script_at + 2)?);
        ops.spend(count)?;
        for index in 0..count {
            let at = script_at + 4 + 6 * index;
            if data.get(at..at + 4) == Some(tag.0.as_slice()) {
                let off = usize::from(u16_at(data, at + 4)?);
                if off != 0 {
                    selected = Some(script_at + off);
                }
                break;
            }
        }
    }
    let Some(lang) = selected.or_else(|| table.default_lang_sys(data, script_at)) else {
        return Ok(plan);
    };
    if let Ok(required) = u16_at(data, lang + 2)
        && required != 0xffff
        && let Some((tag, at)) = table.feature(data, required)
    {
        ops.spend(features.len())?;
        let (stage, mask) = features
            .iter()
            .find(|f| f.0 == tag)
            .map_or((0, MASK_GLOBAL), |f| (f.2, f.3));
        plan.add(data, at, (tag, 1, stage, mask), ops)?;
    }
    let available = indices(data, lang + 4);
    let mut active_remaining = features.iter().filter(|f| f.1 != 0).count();
    let mut matched_lo = 0u64;
    let mut matched_hi: Vec<bool> = if features.len() > 64 {
        vec![false; features.len() - 64]
    } else {
        Vec::new()
    };
    for index in available {
        if active_remaining == 0 {
            break;
        }
        ops.spend(active_remaining)?;
        let Some((candidate, at)) = table.feature(data, index) else {
            continue;
        };
        for (fi, &feature @ (tag, value, _, _)) in features.iter().enumerate() {
            if value == 0 || tag != candidate {
                continue;
            }
            let already = if fi < 64 {
                let bit = 1u64 << fi;
                let was = matched_lo & bit != 0;
                matched_lo |= bit;
                was
            } else {
                let slot = &mut matched_hi[fi - 64];
                let was = *slot;
                *slot = true;
                was
            };
            if already {
                continue;
            }
            active_remaining -= 1;
            plan.has_kern |= tag == Tag::new(b"kern");
            plan.add(data, at, feature, ops)?;
        }
    }
    plan.finalize();
    Ok(plan)
}

struct GsubProbe<'a> {
    gsub: Option<(&'a LookupTable, &'a Plan)>,
    data: &'a [u8],
    gdef_data: &'a [u8],
    gdef: &'a Gdef,
    ops: &'a Operations,
    max_depth: u32,
    buf: SubstBuffer,
}

impl indic::WouldSubstitute for GsubProbe<'_> {
    fn would(&mut self, feature: Tag, glyphs: &[u16]) -> bool {
        if glyphs.is_empty() || glyphs.len() > 3 {
            return false;
        }
        let Some((table, plan)) = self.gsub else {
            return false;
        };
        let stage = match &feature.0 {
            b"rphf" => 4,
            b"blwf" => 6,
            b"half" => 7,
            b"pstf" => 8,
            _ => return false,
        };
        let lookups = plan.stage(stage);
        if lookups.is_empty() {
            return false;
        }
        if !lookups.iter().any(|e| {
            table
                .lookups
                .get(usize::from(e.lookup))
                .is_some_and(|l| glyphs.iter().any(|&g| l.first.contains(g)))
        }) {
            return false;
        }
        self.buf.info.clear();
        let has_classes = self.gdef.has_glyph_classes();
        for &glyph in glyphs {
            let props = if has_classes {
                self.gdef
                    .glyph_props
                    .get(usize::from(glyph))
                    .copied()
                    .unwrap_or(0)
            } else {
                props::BASE
            };
            self.buf.info.push(Info {
                glyph,
                props,
                mask: MASK_GLOBAL,
                ..Info::default()
            });
        }
        let mut gsub = Gsub {
            data: self.data,
            gdef_data: self.gdef_data,
            gdef: self.gdef,
            lookups: &table.lookups,
            store: &table.store,
            ops: self.ops,
            max_len: 16,
            max_depth: self.max_depth,
        };
        for e in lookups {
            if gsub
                .apply_lookup(e.lookup, 1, &mut self.buf, None, MASK_GLOBAL)
                .is_err()
            {
                return false;
            }
        }
        self.buf.info.len() != glyphs.len()
            || self
                .buf
                .info
                .iter()
                .zip(glyphs)
                .any(|(info, &orig)| info.glyph != orig)
    }
}

/// The glyph info of a mapped character: ignorable and join-control flags
/// and glyph class properties.
#[inline]
fn mapped_info(m: normalize::Mapped, gdef: &Gdef, mode: ComplexScript) -> Info {
    let mut flags = if m.space_fallback { SPACE_FALLBACK } else { 0 };
    if unicode::is_default_ignorable(m.cp) {
        flags |= IGNORABLE;
        match m.cp {
            unicode::ZWJ => {
                flags |= IS_ZWJ;
                if mode == ComplexScript::Devanagari {
                    flags |= HIDDEN;
                }
            }
            unicode::ZWNJ => flags |= IS_ZWNJ,
            0x180B..=0x180D | 0x180F | 0xE0020..=0xE007F | 0x034F => flags |= HIDDEN,
            _ => {}
        }
    }
    let props = if gdef.has_glyph_classes() {
        gdef.glyph_props
            .get(usize::from(m.glyph))
            .copied()
            .unwrap_or(0)
    } else if unicode::is_nonspacing_mark(m.cp) {
        props::MARK
    } else {
        props::BASE
    };
    Info {
        glyph: m.glyph,
        form: 0,
        component: None,
        props,
        cluster: m.cluster,
        codepoint: m.cp,
        mask: MASK_GLOBAL,
        syllable: 0,
        flags,
    }
}

impl Font<'_> {
    pub(crate) fn layout_data(&self) -> &LayoutData {
        self.layout.get_or_init(|| LayoutData::load(self))
    }

    /// Apply [`Font::layout`] while propagating GSUB and GPOS lookup-list
    /// decoding errors retained by the cache. Optional unsupported subtables
    /// still follow the normal layout rules.
    ///
    /// # Errors
    ///
    /// Returns the first table decoding failure or a normal layout error.
    pub fn layout_checked(&self, text: &str, features: &[Feature]) -> Result<GlyphRun> {
        if text.len() > self.limits().max_layout_chars {
            return Err(FontError::LimitExceeded("layout text length"));
        }
        if let Some(error) = &self.layout_data().table_error {
            return Err(error.clone());
        }
        self.layout(text, features)
    }

    /// Lays out `text` as one left-to-right run with the default features
    /// (`ccmp`, `locl`, `rlig`, `calt`, `clig`, `liga`, `rclt`, `kern`,
    /// `mark`, `mkmk`, ...) adjusted by `features`.
    ///
    /// The script is the first one found in the text; Latin, Greek,
    /// Cyrillic, Han, Kana and Hangul select their OpenType script, any
    /// other text uses the font's default script.
    ///
    /// # Errors
    ///
    /// Fails when the text is longer than [`crate::Limits::max_layout_chars`]
    /// bytes or the work exceeds the layout limits (only hostile fonts get
    /// there).
    pub fn layout(&self, text: &str, features: &[Feature]) -> Result<GlyphRun> {
        self.layout_inner(text, features, ComplexScript::Default, None, false)
    }

    /// Shape one logical script run with shared UTF-8 clusters. For Arabic
    /// and Hebrew subtract each advance before adding its placement offset.
    /// Supports common joining forms, transparent marks, join controls,
    /// pre-base short i, basic virama conjuncts and initial Ra reordering.
    /// No paragraph resolution or font fallback is performed.
    ///
    /// # Errors
    /// Returns lookup decoding, text length or layout budget errors.
    pub fn layout_complex(
        &self,
        text: &str,
        script: ComplexScript,
        features: &[Feature],
    ) -> Result<GlyphRun> {
        let direction = if matches!(script, ComplexScript::Arabic | ComplexScript::Hebrew) {
            RunDirection::Rtl
        } else {
            RunDirection::Ltr
        };
        self.layout_run_checked(text, script, None, direction, features)
    }

    /// Shape one run with an optional four-byte OpenType language tag.
    /// Missing languages use the script default. Direction controls pen
    /// placement and attachment propagation, without reversing clusters.
    ///
    /// # Errors
    /// As for [`Self::layout_complex`].
    pub fn layout_run_checked(
        &self,
        text: &str,
        script: ComplexScript,
        language: Option<Tag>,
        direction: RunDirection,
        features: &[Feature],
    ) -> Result<GlyphRun> {
        if text.len() > self.limits().max_layout_chars {
            return Err(FontError::LimitExceeded("layout text length"));
        }
        if let Some(e) = &self.layout_data().table_error {
            return Err(e.clone());
        }
        self.layout_inner(
            text,
            features,
            script,
            language,
            direction == RunDirection::Rtl,
        )
    }

    fn layout_inner(
        &self,
        text: &str,
        features: &[Feature],
        mode: ComplexScript,
        language: Option<Tag>,
        rtl: bool,
    ) -> Result<GlyphRun> {
        let limits = self.limits();
        if text.len() > limits.max_layout_chars {
            return Err(FontError::LimitExceeded("layout text length"));
        }
        let ld = self.layout_data();
        let script = mode.tags(text);

        let (mut infos, devanagari_syllables) = self.map_chars(text, &ld.gdef, mode);
        let chars = infos.len().max(1);
        let budget = chars
            .saturating_mul(limits.max_layout_ops_per_char)
            .max(16_384);
        let ops = Operations(std::cell::Cell::new(Some(budget)));
        mode.prepare_infos(&mut infos);
        let key = PlanKey {
            mode,
            script,
            language,
            features: features.to_vec(),
        };
        let plans = ld.plans(self, key, features, &ops)?;
        let gsub_plan = plans.gsub.as_ref();
        let gpos_plan = plans.gpos.as_ref();
        let table = |i: usize| self.data.get(ld.ranges[i].clone()).unwrap_or_default();
        debug_assert_eq!(table(1), self.table(Tag::new(b"GSUB")).unwrap_or_default());
        let gdef_data = table(0);
        let sub = table(1);
        let pos_data = table(2);
        let max_depth = u32::try_from(limits.max_lookup_depth).unwrap_or(u32::MAX);
        if mode == ComplexScript::Devanagari {
            let mut probe = GsubProbe {
                gsub: ld.gsub.as_ref().zip(gsub_plan),
                data: sub,
                gdef_data,
                gdef: &ld.gdef,
                ops: &ops,
                max_depth,
                buf: SubstBuffer::default(),
            };
            indic::initial_reorder(&mut infos, &devanagari_syllables, &mut probe);
            ops.check()?;
        }
        let mut buf = SubstBuffer::new(infos);
        if let (Some(t), Some(p)) = (&ld.gsub, gsub_plan) {
            let mut gsub = Gsub {
                data: sub,
                gdef_data,
                gdef: &ld.gdef,
                lookups: &t.lookups,
                store: &t.store,
                ops: &ops,
                max_len: chars.saturating_mul(limits.max_layout_growth).max(64),
                max_depth,
            };
            let ra_glyph = (mode == ComplexScript::Devanagari)
                .then(|| self.glyph_for_char('र').map(|g| g.0))
                .flatten();
            for id in 0..16 {
                if id == 13 && mode != ComplexScript::Devanagari && mode.block().is_some() {
                    complex::move_reph(&mut buf.info);
                } else if id == 14 && mode == ComplexScript::Devanagari {
                    indic::final_reorder(&mut buf.info, ra_glyph);
                }
                let stage = p.stage(id);
                if stage.is_empty() {
                    continue;
                }
                let form = ((mode == ComplexScript::Arabic && (2..=5).contains(&id))
                    || (mode != ComplexScript::Devanagari
                        && mode.block().is_some()
                        && matches!(id, 4 | 13)))
                .then_some(id as u8);
                for e in stage {
                    gsub.apply_lookup(e.lookup, e.value, &mut buf, form, e.mask)?;
                }
            }
            ops.check()?;
        }
        let mut infos = buf.info;
        self.hide_ignorables(&mut infos);
        let mut pos: Vec<Pos> = infos
            .iter()
            .map(|i| self.default_pos(i, &ld.advances))
            .collect();
        let mut attached = false;
        if let (Some(t), Some(p)) = (&ld.gpos, gpos_plan) {
            if infos.len() > i32::MAX as usize {
                return Err(FontError::LimitExceeded("layout glyph count"));
            }
            let mut gpos = Gpos {
                data: pos_data,
                gdef_data,
                gdef: &ld.gdef,
                lookups: &t.lookups,
                store: &t.store,
                ops: &ops,
                max_depth: u32::try_from(limits.max_lookup_depth).unwrap_or(u32::MAX),
                attached: false,
                rtl,
                pair_next: None,
            };
            let mut pb = PosBuffer {
                info: &infos,
                pos: &mut pos,
                idx: 0,
            };
            for e in &p.entries {
                gpos.apply_lookup(e.lookup, &mut pb)?;
            }
            ops.check()?;
            attached = gpos.attached;
        }
        let kern_enabled = plans.kern_enabled;
        let gpos_kern = gpos_plan.is_some_and(|p| p.has_kern);
        if kern_enabled && !gpos_kern && !ld.kern.is_empty() {
            self.apply_kern(&ld.gdef, &ld.kern, &infos, &mut pos, &ops)?;
            ops.check()?;
        }
        let adjust = ld.gpos.is_none();
        for (info, p) in infos.iter().zip(pos.iter_mut()) {
            if info.is_mark() {
                if adjust {
                    p.x_offset -= p.x_advance;
                    p.y_offset -= p.y_advance;
                }
                p.x_advance = 0;
                p.y_advance = 0;
            }
            if info.is_ignorable() {
                *p = Pos {
                    chain: p.chain,
                    attach: p.attach,
                    ..Pos::default()
                };
            }
        }
        if attached {
            gpos::propagate_attachments(&mut pos, &ops, rtl)?;
        }
        if adjust {
            self.fallback_mark_positions(&infos, &mut pos, rtl);
        }
        let glyphs = infos
            .iter()
            .zip(&pos)
            .map(|(i, p)| PositionedGlyph {
                glyph: GlyphId(i.glyph),
                cluster: i.cluster,
                x_advance: p.x_advance,
                y_advance: p.y_advance,
                x_offset: p.x_offset,
                y_offset: p.y_offset,
            })
            .collect();
        Ok(GlyphRun { glyphs })
    }

    /// Maps characters to glyphs, forming clusters and glyph classes.
    fn map_chars(
        &self,
        text: &str,
        gdef: &Gdef,
        mode: ComplexScript,
    ) -> (Vec<Info>, Vec<(std::ops::Range<usize>, indic::Kind)>) {
        if mode.block().is_none() && mode != ComplexScript::Devanagari {
            let mut infos = Vec::with_capacity(text.len());
            if normalize::map_simple(self, text, |m| infos.push(mapped_info(m, gdef, mode))) {
                return (infos, Vec::new());
            }
        }
        let mut chars: Vec<(u32, u32)> = Vec::with_capacity(text.len());
        let mut grapheme = 0u32;
        for (offset, c) in text.char_indices() {
            let cp = u32::from(c);
            if mode == ComplexScript::Devanagari {
                chars.push((cp, offset as u32));
                continue;
            }
            if chars.is_empty() || !unicode::is_continuation(cp) {
                grapheme = offset as u32;
            }
            if let Some(base) = mode.block()
                && (base..base + 128).contains(&cp)
                && unicode::is_mark(cp)
                && chars
                    .last()
                    .is_none_or(|&(prev, _)| char::from_u32(prev).is_some_and(char::is_whitespace))
                && self.glyph_for_char('◌').is_some()
            {
                grapheme = offset as u32;
                chars.push((0x25cc, grapheme));
            }
            if mode == ComplexScript::Bengali && matches!(cp, 0x9cb | 0x9cc) {
                chars.push((0x9c7, grapheme));
                chars.push((if cp == 0x9cb { 0x9be } else { 0x9d7 }, grapheme));
            } else {
                chars.push((cp, grapheme));
            }
        }
        let mut infos: Vec<Info> = normalize::map(self, &chars, mode != ComplexScript::Bengali)
            .into_iter()
            .map(|m| mapped_info(m, gdef, mode))
            .collect();
        if mode != ComplexScript::Devanagari {
            return (infos, Vec::new());
        }
        let raw_syllables = indic::syllables_by(infos.len(), |i| infos[i].codepoint);
        let has_broken = raw_syllables.iter().any(|&(_, k)| k == indic::Kind::Broken);
        let dotted = if has_broken {
            self.glyph_for_char('◌').map(|g| g.0)
        } else {
            None
        };
        if dotted.is_none() {
            for (syl_idx, (range, _)) in raw_syllables.iter().enumerate() {
                let syl_id = (syl_idx as u8).wrapping_add(1);
                let mut grapheme = infos[range.start].cluster;
                for (k, info) in infos[range.clone()].iter_mut().enumerate() {
                    if k > 0 && !unicode::is_continuation(info.codepoint) {
                        grapheme = info.cluster;
                    }
                    info.cluster = grapheme;
                    info.syllable = syl_id;
                }
            }
            return (infos, raw_syllables);
        }
        let dc_glyph = dotted.unwrap_or(0);
        let dc_props = if gdef.has_glyph_classes() {
            gdef.glyph_props
                .get(usize::from(dc_glyph))
                .copied()
                .unwrap_or(0)
        } else {
            props::BASE
        };
        let mut out_infos = Vec::with_capacity(infos.len() + 1);
        let mut out_syllables = Vec::with_capacity(raw_syllables.len());
        for (syl_idx, (range, kind)) in raw_syllables.into_iter().enumerate() {
            let start = out_infos.len();
            let syl_id = (syl_idx as u8).wrapping_add(1);
            let mut grapheme = infos[range.start].cluster;
            let mut new_kind = kind;
            if kind == indic::Kind::Broken {
                out_infos.push(Info {
                    glyph: dc_glyph,
                    form: 0,
                    component: None,
                    props: dc_props,
                    cluster: grapheme,
                    codepoint: 0x25cc,
                    mask: MASK_GLOBAL,
                    syllable: syl_id,
                    flags: 0,
                });
                new_kind = indic::Kind::Standalone;
            }
            for (k, mut info) in infos[range].iter().copied().enumerate() {
                if k > 0 && !unicode::is_continuation(info.codepoint) {
                    grapheme = info.cluster;
                }
                info.cluster = grapheme;
                info.syllable = syl_id;
                out_infos.push(info);
            }
            out_syllables.push((start..out_infos.len(), new_kind));
        }
        (out_infos, out_syllables)
    }

    /// Replaces default-ignorable glyphs by the space glyph (they get no
    /// advance later), or removes them when the font has no space.
    fn hide_ignorables(&self, infos: &mut Vec<Info>) {
        if !infos.iter().any(Info::is_ignorable) {
            return;
        }
        if let Some(space) = self.glyph_for_char(' ') {
            for i in infos.iter_mut().filter(|i| i.is_ignorable()) {
                i.glyph = space.0;
            }
            return;
        }
        let mut kept: Vec<Info> = Vec::with_capacity(infos.len());
        for i in 0..infos.len() {
            let cur = infos[i];
            if !cur.is_ignorable() {
                kept.push(cur);
                continue;
            }
            let next = infos.get(i + 1).map(|n| n.cluster);
            if next == Some(cur.cluster) {
                continue;
            }
            if let Some(last) = kept.last().map(|k| k.cluster) {
                if cur.cluster < last {
                    for k in kept.iter_mut().rev().take_while(|k| k.cluster == last) {
                        k.cluster = cur.cluster;
                    }
                }
            } else if let Some(n) = next {
                let old = n;
                let merged = cur.cluster.min(n);
                for later in infos[i + 1..].iter_mut().take_while(|l| l.cluster == old) {
                    later.cluster = merged;
                }
            }
        }
        *infos = kept;
    }

    /// The advance of a glyph before positioning features.
    fn default_pos(&self, info: &Info, advances: &[u16]) -> Pos {
        let advance = advances.get(usize::from(info.glyph)).copied().unwrap_or(0);
        debug_assert_eq!(
            advance,
            self.advance_width(GlyphId(info.glyph)).unwrap_or(0)
        );
        let mut x_advance = i32::from(advance);
        if info.flags & (SPACE_FALLBACK | LIGATED) == SPACE_FALLBACK {
            let upem = i32::from(self.units_per_em());
            let advance_of = |c: char| self.glyph_for_char(c).and_then(|g| self.advance_width(g));
            match unicode::space_kind(info.codepoint) {
                Some(SpaceKind::Em(n)) => x_advance = (upem + n / 2) / n,
                Some(SpaceKind::FourEighteenths) => x_advance = upem * 4 / 18,
                Some(SpaceKind::Figure) => {
                    if let Some(w) = ('0'..='9').find_map(advance_of) {
                        x_advance = i32::from(w);
                    }
                }
                Some(SpaceKind::Punctuation) => {
                    if let Some(w) = advance_of('.').or_else(|| advance_of(',')) {
                        x_advance = i32::from(w);
                    }
                }
                Some(SpaceKind::Narrow) => x_advance /= 2,
                Some(SpaceKind::Space) | None => {}
            }
        }
        Pos {
            x_advance,
            ..Pos::default()
        }
    }

    /// Pair kerning from the `kern` table, split between the two glyphs.
    fn apply_kern(
        &self,
        gdef: &Gdef,
        kern: &Kern,
        infos: &[Info],
        pos: &mut [Pos],
        ops: &Operations,
    ) -> Result<()> {
        let data = self.table(Tag(*b"kern")).unwrap_or_default();
        let filter = buffer::Filter {
            data: &[],
            ops,
            gdef,
            flags: crate::tables::layout::flag::IGNORE_MARKS,
            mark_set: 0,
            ignore_zwnj: true,
            ignore_hidden: true,
        };
        let mut i = 0;
        while i < infos.len() {
            let Some(j) = filter.next(infos, i) else {
                break;
            };
            let k = kern.value(data, infos[i].glyph, infos[j].glyph);
            if k != 0 {
                let k1 = k >> 1;
                let k2 = k - k1;
                pos[i].x_advance = pos[i]
                    .x_advance
                    .checked_add(k1)
                    .ok_or(gpos::POSITION_LIMIT)?;
                pos[j].x_advance = pos[j]
                    .x_advance
                    .checked_add(k2)
                    .ok_or(gpos::POSITION_LIMIT)?;
                pos[j].x_offset = pos[j]
                    .x_offset
                    .checked_add(k2)
                    .ok_or(gpos::POSITION_LIMIT)?;
            }
            i = j;
        }
        Ok(())
    }
}

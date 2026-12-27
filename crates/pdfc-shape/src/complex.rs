//! Bounded single-line layout with logical clusters and visual origins.
use super::{
    ComplexScript, Error, Feature, Font, FontError, Glyph, MAX_DISTINCT_GLYPHS, Range, Run,
    check_limits,
};
use std::collections::HashSet;

/// Base direction of one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// First strong character, defaulting to left to right.
    Auto,
    /// Left to right.
    Ltr,
    /// Right to left.
    Rtl,
}

/// A script run in visual order. Add `origin` to each glyph x to get
/// its line coordinate. Glyphs within the run remain in logical cluster order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualRun {
    /// UTF-8 bytes of the original line.
    pub range: Range<usize>,
    /// Resolved level, odd for right-to-left.
    pub level: u8,
    /// Left edge for even levels, right edge for odd levels.
    pub origin: i64,
    /// Glyph clusters are absolute byte ranges in the original line.
    pub run: Run,
}

/// Shape a single script. Arabic and Hebrew use a right baseline.
/// Glyphs may share a cluster or represent different text in different
/// clusters. Preserve cluster text separately for PDF extraction.
///
/// For [`ComplexScript::Devanagari`] (including Devanagari runs classified by
/// [`shape_bidi`]), input is segmented into syllables (capped at 64 code points
/// per syllable) where every glyph in a syllable shares the syllable's UTF-8
/// byte range. Initial and final reordering handle Reph, pre-base matras, and
/// half/below/post-base feature masks using the OpenType `dev2` shaping model
/// (fonts providing only `deva` currently use the same `dev2` algorithm).
/// Broken syllables starting with a mark, halant or matra receive a leading
/// dotted circle (`U+25CC`) when the font maps it.
///
/// # Errors
/// Applies the size bounds of [`super::shape`], rejecting missing
/// glyphs, invalid clusters and font layout failures.
pub fn shape_complex(
    font: &Font<'_>,
    text: &str,
    script: ComplexScript,
    features: &[Feature],
) -> Result<Run, Error> {
    check_limits(font, text, features.len())?;
    let layout = font
        .layout_complex(text, script, features)
        .map_err(|e| match e {
            FontError::LimitExceeded(_) => Error::Limit,
            _ => Error::Font(e),
        })?;
    let rtl = matches!(script, ComplexScript::Arabic | ComplexScript::Hebrew);
    let mut run = Run::default();
    let mut seen = (layout.glyphs.len() > MAX_DISTINCT_GLYPHS).then(HashSet::new);
    run.glyphs
        .try_reserve_exact(layout.glyphs.len())
        .map_err(|_| Error::Limit)?;
    let mut start = 0;
    let mut items = layout.glyphs.as_slice();
    while let Some(first) = items.first() {
        let count = items
            .iter()
            .take_while(|g| g.cluster == first.cluster)
            .count();
        let end = items.get(count).map_or(text.len(), |g| g.cluster as usize);
        if first.cluster as usize != start || start >= end || !text.is_char_boundary(end) {
            return Err(Error::InvalidCluster);
        }
        for g in &items[..count] {
            if g.glyph.0 == 0 {
                return Err(Error::MissingGlyph);
            }
            if g.glyph.0 >= font.num_glyphs() {
                return Err(Error::Font(FontError::GlyphOutOfRange(g.glyph.0)));
            }
            if let Some(seen) = &mut seen {
                seen.insert(g.glyph);
                if seen.len() > MAX_DISTINCT_GLYPHS {
                    return Err(Error::Limit);
                }
            }
            let x = if rtl {
                -run.advance - i64::from(g.x_advance)
            } else {
                run.advance
            };
            run.glyphs.push(Glyph {
                glyph: g.glyph,
                cluster: start..end,
                x: x + i64::from(g.x_offset),
                y: i64::from(g.y_offset),
                x_advance: g.x_advance,
                x_offset: g.x_offset,
                y_offset: g.y_offset,
            });
            run.advance += i64::from(g.x_advance);
        }
        start = end;
        items = &items[count..];
    }
    if start != text.len() {
        return Err(Error::InvalidCluster);
    }
    Ok(run)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Left,
    Right,
    Number,
    Neutral,
}

fn classify(c: char) -> (Class, ComplexScript) {
    use ComplexScript::{Arabic, Bengali, Default, Devanagari, Gujarati, Gurmukhi, Hebrew};
    match c as u32 {
        0x30..=0x39 | 0x660..=0x669 | 0x6f0..=0x6f9 => (Class::Number, Default),
        0x5d0..=0x5f2 => (Class::Right, Hebrew),
        0x600..=0x6ff if c.is_alphabetic() => (Class::Right, Arabic),
        0x900..=0x97f => (Class::Left, Devanagari),
        0x980..=0x9ff => (Class::Left, Bengali),
        0xa00..=0xa7f => (Class::Left, Gurmukhi),
        0xa80..=0xaff => (Class::Left, Gujarati),
        _ if c.is_alphabetic() => (Class::Left, Default),
        _ => (Class::Neutral, Default),
    }
}

fn mirror(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        _ => c,
    }
}

/// Resolve a single horizontal line into visual runs. Supports implicit
/// Latin, Hebrew, Arabic and Indic direction changes, integer and decimal runs,
/// surrounding neutrals and simple ASCII mirroring. This is a subset of
/// Unicode bidi resolution with balanced LRI, RLI and FSI isolates up to
/// depth eight. Isolate controls have no glyphs. Explicit embeddings,
/// overrides and general Unicode bracket pairing are unsupported.
///
/// # Errors
/// As [`shape_complex`]. Rejects malformed isolates, embedding controls, line breaks,
/// more than 256 runs and missing mirrored glyphs.
pub fn shape_bidi(
    font: &Font<'_>,
    text: &str,
    direction: Direction,
    features: &[Feature],
) -> Result<Vec<VisualRun>, Error> {
    check_limits(font, text, features.len())?;
    let mut remaining = 256;
    let (runs, _) = resolve(font, text, direction, features, 0, &mut remaining)?;
    let total_glyphs: usize = runs.iter().map(|r| r.run.glyphs.len()).sum();
    if total_glyphs > MAX_DISTINCT_GLYPHS {
        let mut seen = HashSet::new();
        for r in &runs {
            for glyph in &r.run.glyphs {
                seen.insert(glyph.glyph);
                if seen.len() > MAX_DISTINCT_GLYPHS {
                    return Err(Error::Limit);
                }
            }
        }
    }
    Ok(runs)
}

fn resolve(
    font: &Font<'_>,
    text: &str,
    direction: Direction,
    features: &[Feature],
    depth: u8,
    remaining: &mut usize,
) -> Result<(Vec<VisualRun>, Class), Error> {
    if depth > 8 {
        return Err(Error::Limit);
    }
    // One unit per character at most; check_limits bounds the text.
    let mut units = Vec::with_capacity(text.len());
    let mut isolates = std::collections::BTreeMap::new();
    let mut nesting = 0usize;
    let mut opening = 0;
    let mut previous = (Class::Neutral, ComplexScript::Default);
    for (at, c) in text.char_indices() {
        if matches!(c, '\u{2066}'..='\u{2068}') {
            if nesting == 0 {
                opening = at;
                previous = (Class::Neutral, ComplexScript::Default);
                units.push((at, previous.0, previous.1));
            }
            nesting += 1;
            continue;
        }
        if c == '\u{2069}' {
            nesting = nesting.checked_sub(1).ok_or(Error::Unsupported)?;
            if nesting == 0 {
                isolates.insert(opening, at);
            }
            continue;
        }
        if nesting != 0 {
            continue;
        }
        if c.is_control()
            || matches!(c as u32,0x61c|0x200e..=0x200f|0x2028..=0x202e|0x2066..=0x2069)
        {
            return Err(Error::Unsupported);
        }
        let (class, script) = if matches!(c as u32,0x300..=0x36f|0x591..=0x5bd|0x5bf|0x5c1..=0x5c2|0x64b..=0x65f|0x670|0x200c..=0x200d)
        {
            previous
        } else {
            classify(c)
        };
        units.push((at, class, script));
        previous = (class, script);
    }
    if nesting != 0 {
        return Err(Error::Unsupported);
    }
    for i in 1..units.len().saturating_sub(1) {
        if units[i - 1].1 == Class::Number
            && units[i + 1].1 == Class::Number
            && text[units[i].0..].starts_with(['.', ',', '٫', '٬'])
        {
            units[i].1 = Class::Number;
        }
    }
    let base = match direction {
        Direction::Auto => units
            .iter()
            .find(|u| matches!(u.1, Class::Right | Class::Left))
            .map_or(Class::Left, |u| u.1),
        Direction::Ltr => Class::Left,
        Direction::Rtl => Class::Right,
    };
    let mut strong = base;
    for unit in &mut units {
        match unit.1 {
            Class::Number if strong == Class::Left => unit.1 = Class::Left,
            Class::Left | Class::Right => strong = unit.1,
            _ => {}
        }
    }
    let side = |c| if c == Class::Number { Class::Right } else { c };
    let mut before = base;
    let mut last_rtl_script = ComplexScript::Hebrew;
    let mut i = 0;
    while i < units.len() {
        if units[i].1 != Class::Neutral {
            before = side(units[i].1);
            if units[i].1 == Class::Right {
                last_rtl_script = units[i].2;
            }
            i += 1;
            continue;
        }
        let start = i;
        while i < units.len() && units[i].1 == Class::Neutral {
            i += 1;
        }
        let after = units.get(i).map_or(base, |u| side(u.1));
        let resolved = if before == after { before } else { base };
        let script = if resolved == Class::Right {
            units
                .get(i)
                .filter(|u| u.1 == Class::Right)
                .map_or(last_rtl_script, |u| u.2)
        } else {
            ComplexScript::Default
        };
        for u in &mut units[start..i] {
            u.1 = resolved;
            u.2 = script;
        }
    }
    let mut runs = Vec::new();
    for group in units.chunk_by(|a, b| {
        a.1 == b.1 && a.2 == b.2 && !isolates.contains_key(&a.0) && !isolates.contains_key(&b.0)
    }) {
        *remaining = remaining.checked_sub(1).ok_or(Error::Limit)?;
        let (start, class, script) = group[0];
        let last = group[group.len() - 1].0;
        let end = last
            + text[last..]
                .chars()
                .next()
                .ok_or(Error::InvalidCluster)?
                .len_utf8();
        let level = if class == Class::Right {
            1
        } else if base == Class::Right || class == Class::Number {
            2
        } else {
            0
        };
        if isolates.contains_key(&start) {
            runs.push(VisualRun {
                range: start..end,
                level,
                origin: 0,
                run: Run::default(),
            });
            continue;
        }
        let slice = &text[start..end];
        let mirrored: String;
        let input = if level == 1 && slice.chars().any(|c| mirror(c) != c) {
            mirrored = slice.chars().map(mirror).collect();
            &mirrored
        } else {
            slice
        };
        let mut run = shape_complex(font, input, script, features)?;
        for g in &mut run.glyphs {
            g.cluster.start += start;
            g.cluster.end += start;
        }
        runs.push(VisualRun {
            range: start..end,
            level,
            origin: 0,
            run,
        });
    }
    for level in [2, 1] {
        for section in runs.split_mut(|r| r.level < level) {
            section.reverse();
        }
    }
    let mut visual = Vec::with_capacity(runs.len());
    for r in runs {
        if let Some(&close) = isolates.get(&r.range.start) {
            let dir = match &text[r.range.clone()] {
                "\u{2066}" => Direction::Ltr,
                "\u{2067}" => Direction::Rtl,
                _ => Direction::Auto,
            };
            let start = r.range.end;
            let (children, inner) = resolve(
                font,
                &text[start..close],
                dir,
                features,
                depth + 1,
                remaining,
            )?;
            let shift = if base == Class::Left && inner == Class::Right {
                0
            } else {
                2
            };
            for mut child in children {
                child.level += shift;
                child.range.start += start;
                child.range.end += start;
                for g in &mut child.run.glyphs {
                    g.cluster.start += start;
                    g.cluster.end += start;
                }
                visual.push(child);
            }
        } else {
            visual.push(r);
        }
    }
    let mut pen = 0;
    for r in &mut visual {
        r.origin = if r.level % 2 == 1 {
            pen + r.run.advance
        } else {
            pen
        };
        pen += r.run.advance;
    }
    Ok((visual, base))
}

/// Settings for [`shape_paragraph`]. Each hard line resolves Auto independently.
#[derive(Clone, Copy, Debug)]
pub struct ParagraphOptions<'a> {
    /// Base direction.
    pub direction: Direction,
    /// OpenType feature overrides.
    pub features: &'a [Feature],
}
impl Default for ParagraphOptions<'_> {
    fn default() -> Self {
        Self {
            direction: Direction::Auto,
            features: &[],
        }
    }
}

/// A hard line. Callers supply vertical baseline positions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// UTF-8 range excluding the line separator.
    pub range: Range<usize>,
    /// Runs in visual order with line-relative origins.
    pub runs: Vec<VisualRun>,
    /// Total horizontal advance in font units.
    pub advance: i64,
}

/// Hard lines in source order. All byte ranges refer to the paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Includes empty lines and a final line after a trailing separator.
    pub lines: Vec<Line>,
}

/// Shape one font across hard lines separated by LF, CRLF, CR, LS or PS.
/// Does not wrap text or perform font fallback.
///
/// # Errors
/// As [`shape_bidi`], with at most 256 lines and 256 total runs.
pub fn shape_paragraph(
    font: &Font<'_>,
    text: &str,
    options: ParagraphOptions<'_>,
) -> Result<Layout, Error> {
    check_limits(font, text, options.features.len())?;
    let mut lines = Vec::new();
    let mut start = 0;
    let mut remaining = 256;
    let mut total = 0;
    let mut seen = HashSet::new();
    loop {
        if lines.len() >= 256 {
            return Err(Error::Limit);
        }
        let end = text[start..]
            .find(['\r', '\n', '\u{2028}', '\u{2029}'])
            .map_or(text.len(), |i| start + i);
        let (mut runs, _) = resolve(
            font,
            &text[start..end],
            options.direction,
            options.features,
            0,
            &mut remaining,
        )?;
        total += runs.len();
        if total > 256 {
            return Err(Error::Limit);
        }
        for r in &mut runs {
            r.range.start += start;
            r.range.end += start;
            for g in &mut r.run.glyphs {
                seen.insert(g.glyph);
                if seen.len() > MAX_DISTINCT_GLYPHS {
                    return Err(Error::Limit);
                }
                g.cluster.start += start;
                g.cluster.end += start;
            }
        }
        let advance = runs.iter().map(|r| r.run.advance).sum();
        lines.push(Line {
            range: start..end,
            runs,
            advance,
        });
        if end == text.len() {
            break;
        }
        start = end
            + if text[end..].starts_with("\r\n") {
                2
            } else {
                text[end..]
                    .chars()
                    .next()
                    .ok_or(Error::InvalidCluster)?
                    .len_utf8()
            };
    }
    Ok(Layout { lines })
}

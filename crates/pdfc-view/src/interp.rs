//! Runs content streams and turns them into display lists.
use crate::blend;
use crate::color::{BLACK, COMPONENTS_MAX, Rgb, Space};
use crate::doc::Document;
use crate::edges::{Cap, Join, Speck, StrokeStyle};
use crate::feed::{self, Feed, Next, Piece};
use crate::filter;
use crate::font::{Char, Font};
use crate::func::Function;
use crate::image::{self, Image};
use crate::layers::Layers;
use crate::lex::{Lexer, is_regular};
use crate::list::{
    BAND_ROWS, Batch, Blend, Box4, Clip, ClipNode, ClipShape, Geom, Glyph, Group, Item, List, Look,
    Paint, Pen, Shade, Shape, SoftMask, fresh_id, hollow, outward,
};
use crate::obj::{Data, Dict, Name, Obj, Stream};
use crate::path::{Back, EMPTY, Matrix, Path, Verb, grow, intersect, is_empty};
use crate::raster::overlap;
use crate::render::Press;
use crate::shade::Shading;
use crate::stamp;
use crate::sync::{HAS_THREADS, Instant};
use crate::tape::{End, Op, Part, Tape, Tracer};
use crate::tile::{self, Tile};
use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

/// Forms, patterns, glyph procedures and masks inside one another. Without
/// threads, the stack is the one that the host gives, which is a megabyte or
/// less in some browsers.
const NESTING_DEPTH_MAX: u32 = if HAS_THREADS { 1000 } else { 200 };
/// Places looked at for the end of an inline image with fax data.
const FAX_TRIES_MAX: u32 = 64;
/// Saved graphics states.
const STATES_MAX: usize = 1 << 20;
/// Bytes of one content stream.
const CONTENT_BYTES_MAX: usize = 2 << 30;
/// Decoded contents of forms kept for reuse.
const KEPT_BYTES_MAX: usize = 64 << 20;
/// Contents with at least this many bytes in the file are read by several
/// threads.
const FEED_BYTES_MIN: usize = 256 << 10;
/// With this many threads they are decoded and run by several as well. That
/// takes half as much work again, and on fewer threads the page is waited for
/// no less. Tests want it on any number.
const APART_THREADS_MIN: usize = if cfg!(test) { 2 } else { 6 };
/// Operands of one operator.
const OPERANDS_MAX: usize = 1 << 16;
/// A batch is painted when it has this many path points or items.
const BATCH_POINTS_MAX: usize = 6_000_000;
/// Letters less than this many pixels high are painted as points.
const TINY_TEXT: f64 = 0.3;
/// Rectangles with sides below this part of a pixel are painted together.
const DUST_SIDE_MAX: f64 = 0.25;
/// Bytes read before they are drawn, at first and later.
const FIRST_STEP_BYTES: usize = 1 << 13;
const STEP_BYTES: usize = 1 << 16;
/// Work worth handing over when nobody has any: points, with more for each
/// glyph and item.
const BATCH_WORK_MIN: usize = 1500;
const BATCH_ITEMS_MAX: usize = 400_000;
/// Operators between two looks at the clock.
const CLOCK_STEPS: u32 = 2048;
/// Pixels along the sides of a clip that may let whole ones through.
const CUT_SIDE_MIN: f64 = 4.0;

/// A pattern as a color. It lies where it was set, also in forms that are
/// painted with it.
#[derive(Clone, Debug)]
struct Pattern {
    obj: Obj,
    base: Matrix,
    /// The same from the space of the page on.
    user: Matrix,
}

#[derive(Clone, Debug)]
struct Ink {
    space: Arc<Space>,
    rgb: Rgb,
    pattern: Option<Pattern>,
    /// The ink leaves no mark.
    none: bool,
}

impl Ink {
    fn black() -> Self {
        Self {
            space: Arc::new(Space::Gray),
            rgb: BLACK,
            pattern: None,
            none: false,
        }
    }
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    // The same from the space of the page on, if it started there.
    user: Matrix,
    fill: Ink,
    stroke: Ink,
    fill_alpha: f32,
    stroke_alpha: f32,
    blend: Blend,
    mask: Option<Arc<SoftMask>>,
    clip: Clip,
    line: Arc<StrokeStyle>,
    font: Option<Arc<Font>>,
    size: f64,
    char_space: f64,
    word_space: f64,
    stretch: f64,
    leading: f64,
    rise: f64,
    mode: i64,
    // Whether the letters of a text object are painted as one shape.
    knockout: bool,
    // The looks made from this state, for fills and strokes: batch and index.
    looks: [Option<(u64, u32)>; 2],
}

impl State {
    const fn touch(&mut self) {
        self.looks = [None; 2];
    }

    // Whether it shows where the letters of a text object lie over each other,
    // and they are to be painted as one shape.
    fn joins_letters(&self) -> bool {
        self.knockout && (self.fill_alpha < 1.0 || self.blend != Blend::Normal)
    }

    // Whether shapes and text depend on nothing that is made only once for
    // the page, and text leaves the clip alone.
    const fn is_simple(&self) -> bool {
        self.fill.pattern.is_none() && self.stroke.pattern.is_none() && self.mode < 4
    }
}

/// Two matrices and a box: where something is painted.
type Spot = ([u64; 6], [u64; 6], Box4);

/// What a run of the interpreter shares with the ones it starts.
#[derive(Default)]
pub(crate) struct Shared {
    contents: HashMap<usize, (Arc<Stream>, Arc<Vec<u8>>)>,
    content_bytes: usize,
    images: HashMap<usize, Option<Arc<Image>>>,
    masks: HashMap<(usize, [u64; 6]), Option<Arc<SoftMask>>>,
    pub(crate) tiles: tile::Memo,
    pub(crate) stamps: stamp::Book,
    shadings: HashMap<(usize, [u64; 6], Box4), Paint>,
    tapes: Vec<Tape>,
    // The forms and glyphs being painted, one in the other.
    forms: Vec<usize>,
    pub(crate) deadline: Option<Instant>,
    pub(crate) threads: usize,
    /// The page is painted this many times larger, to be averaged; 0 for one
    /// that is not.
    pub(crate) fine: u32,
    /// Pixels painted from pictures of what is smaller than they are.
    pub(crate) meetings: u64,
    /// A pattern inside of another is too small to paint its copies.
    pub(crate) patterns: bool,
    /// There are meshes of colors.
    pub(crate) meshes: bool,
    /// What is left for textures that samples are looked up in.
    pub(crate) texels_left: usize,
}

/// Where finished batches go.
pub(crate) enum Output<'a, 'b> {
    Press(Press<'a, 'b>),
    List(List),
}

#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Interp<'a, 'b> {
    pub(crate) doc: Arc<Document>,
    pub(crate) shared: &'a mut Shared,
    layers: Arc<Layers>,
    output: Output<'a, 'b>,
    batch: Batch,
    batch_id: u64,
    /// The item that tiny rectangles are added to, by its batch and first
    /// point, and its points by pixel.
    dust: ((u64, u32), HashMap<[i32; 2], usize>),
    view: Box4,
    /// The way back to the page, for what is painted straight onto it.
    pub(crate) back: Option<Back>,
    state: State,
    saved: Vec<State>,
    // The matrix patterns start from.
    base: Matrix,
    base_user: Matrix,
    trace: Tracer,
    // Operands whose operator is still to come.
    rest: (Vec<f64>, Vec<Obj>),
    clip_next: Option<bool>,
    tm: Matrix,
    tlm: Matrix,
    text_clip: Vec<(Arc<Path>, Matrix)>,
    // The last shading painted as it is, and where that was.
    shaded: Option<(Arc<Shading>, Spot, Paint)>,
    // Within a text object, where its items start: batch and index.
    text_from: Option<(u64, usize)>,
    // Marked content that is hidden: how deep it began, and the depth now.
    marks: Vec<bool>,
    hidden: u32,
    depth: u32,
    // Pixels here to a sample of the page: more within a pattern's texture.
    dense: f64,
    // Whether something was blended other than normally since the last look.
    blended: bool,
    // Whether batches before this one left marks.
    marked: bool,
    // The font set last.
    named: Option<Named>,
    // Whether something may have let through what is under it.
    faint: bool,
    // Groups whose kind is still to be found out.
    guessed: u32,
    // Colors are fixed: an uncolored pattern or glyph.
    uncolored: bool,
    steps: u32,
    pub(crate) stopped: bool,
    chars: Vec<Char>,
    // The resources looked at last, and what they put in the place of gray,
    // RGB and CMYK.
    stand_ins: (Res, [Option<Arc<Space>>; 3]),
}

fn bits(m: &Matrix) -> [u64; 6] {
    m.0.map(f64::to_bits)
}

pub(crate) fn blend_mode(name: &[u8]) -> Option<Blend> {
    Some(match name {
        b"Normal" | b"Compatible" => Blend::Normal,
        b"Multiply" => Blend::Multiply,
        b"Screen" => Blend::Screen,
        b"Overlay" => Blend::Overlay,
        b"Darken" => Blend::Darken,
        b"Lighten" => Blend::Lighten,
        b"ColorDodge" => Blend::ColorDodge,
        b"ColorBurn" => Blend::ColorBurn,
        b"HardLight" => Blend::HardLight,
        b"SoftLight" => Blend::SoftLight,
        b"Difference" => Blend::Difference,
        b"Exclusion" => Blend::Exclusion,
        b"Hue" => Blend::Hue,
        b"Saturation" => Blend::Saturation,
        b"Color" => Blend::Color,
        b"Luminosity" => Blend::Luminosity,
        _ => return None,
    })
}

/// A piece of the contents of a page to be run apart, and how things stand
/// where it begins.
pub(crate) struct Errand {
    pub(crate) piece: Box<Piece>,
    state: State,
    // Those of the saved states it goes back to.
    saved: Vec<State>,
    trace: Tracer,
    tm: Matrix,
    tlm: Matrix,
    marks: Vec<bool>,
    hidden: u32,
    // An empty one, to paint into.
    batch: Batch,
}

/// What an errand painted.
#[derive(Default)]
pub(crate) struct Drawn {
    batches: Vec<Batch>,
    stopped: bool,
    /// The piece, which is done with.
    pub(crate) piece: Option<Box<Piece>>,
}

/// What stays the same while the contents of a page run.
#[derive(Clone)]
struct Setting {
    doc: Arc<Document>,
    layers: Arc<Layers>,
    res: Res,
    view: Box4,
    back: Option<Back>,
    base: Matrix,
}

impl Setting {
    fn run(&self, shared: &mut Shared, errand: Errand) -> Drawn {
        let output = Output::List(List::default());
        let (doc, layers) = (self.doc.clone(), self.layers.clone());
        let clip = errand.state.clip.rect;
        let mut run = Interp::new(doc, shared, layers, output, self.base, self.view, clip, 0);
        run.back = self.back;
        run.state = errand.state;
        run.saved = errand.saved;
        // Every shape counts its clip.
        let clip = run.state.clip.clone();
        run.state.clip = clip.apart();
        for s in run.saved.iter_mut().filter(|s| s.clip.is(&clip)) {
            s.clip = run.state.clip.clone();
        }
        run.trace = errand.trace;
        (run.tm, run.tlm) = (errand.tm, errand.tlm);
        (run.marks, run.hidden) = (errand.marks, errand.hidden);
        run.batch = errand.batch;
        run.play(&errand.piece.tape, &self.res, 0);
        let stopped = run.stopped;
        Drawn {
            batches: run.finish().unwrap_or_default().batches,
            stopped,
            piece: Some(errand.piece),
        }
    }
}

/// Resources of the content being run.
type Res = Option<Arc<Dict>>;

/// A font by the name some resources give it.
struct Named {
    res: Arc<Dict>,
    name: Vec<u8>,
    font: Option<Arc<Font>>,
}

impl<'a, 'b> Interp<'a, 'b> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        doc: Arc<Document>,
        shared: &'a mut Shared,
        layers: Arc<Layers>,
        output: Output<'a, 'b>,
        ctm: Matrix,
        view: Box4,
        clip: [f64; 4],
        depth: u32,
    ) -> Self {
        Self {
            doc,
            shared,
            layers,
            output,
            batch: Batch::default(),
            batch_id: fresh_id(),
            dust: ((0, 0), HashMap::new()),
            view,
            back: None,
            state: State {
                ctm,
                user: Matrix::IDENTITY,
                fill: Ink::black(),
                stroke: Ink::black(),
                fill_alpha: 1.0,
                stroke_alpha: 1.0,
                blend: Blend::Normal,
                mask: None,
                clip: Clip {
                    rect: clip,
                    chain: None,
                },
                line: Arc::new(StrokeStyle::default()),
                font: None,
                size: 0.0,
                char_space: 0.0,
                word_space: 0.0,
                stretch: 1.0,
                leading: 0.0,
                rise: 0.0,
                mode: 0,
                knockout: true,
                looks: [None; 2],
            },
            saved: Vec::new(),
            base: ctm,
            base_user: Matrix::IDENTITY,
            trace: Tracer::default(),
            rest: Default::default(),
            clip_next: None,
            tm: Matrix::IDENTITY,
            tlm: Matrix::IDENTITY,
            text_clip: Vec::new(),
            text_from: None,
            shaded: None,
            marks: Vec::new(),
            hidden: 0,
            depth,
            dense: 1.0,
            blended: false,
            marked: false,
            named: None,
            faint: false,
            guessed: 0,
            uncolored: false,
            steps: 0,
            stopped: false,
            chars: Vec::new(),
            stand_ins: Default::default(),
        }
    }

    /// An interpreter that makes a list of its own.
    fn child(&mut self, ctm: Matrix, view: Box4, clip: [f64; 4]) -> Interp<'_, 'static> {
        let (depth, dense) = (self.depth + 1, self.dense);
        let mut sub = Interp::new(
            self.doc.clone(),
            self.shared,
            self.layers.clone(),
            Output::List(List {
                batches: Vec::new(),
            }),
            ctm,
            view,
            clip,
            depth,
        );
        sub.dense = dense;
        sub
    }

    /// Hands over what is left.
    pub(crate) fn finish(mut self) -> Option<List> {
        self.flush(true);
        match self.output {
            Output::List(l) => Some(l),
            Output::Press(_) => None,
        }
    }

    fn flush(&mut self, last: bool) {
        let empty = match &self.output {
            Output::Press(p) => p.empty(),
            Output::List(_) => Batch::default(),
        };
        let batch = std::mem::replace(&mut self.batch, empty);
        self.marked |= !batch.items.is_empty();
        self.batch_id = fresh_id();
        self.state.touch();
        // Painting may have taken long: look at the clock soon.
        self.steps = CLOCK_STEPS;
        match &mut self.output {
            Output::Press(s) => s.paint(batch, last),
            Output::List(l) => {
                if !batch.items.is_empty() {
                    l.batches.push(batch);
                }
            }
        }
    }

    fn out_of_time(&mut self) -> bool {
        self.steps += 1;
        if self.steps >= CLOCK_STEPS {
            self.steps = 0;
            if self.shared.deadline.is_some_and(|d| Instant::now() > d) {
                self.stopped = true;
            }
        }
        self.stopped
    }

    // --------------------------------------------------------- content

    fn content(&mut self, s: &Arc<Stream>) -> Arc<Vec<u8>> {
        let key = Arc::as_ptr(s) as usize;
        if let Some((_, d)) = self.shared.contents.get(&key) {
            return d.clone();
        }
        let d = Arc::new(filter::decode_plain(&self.doc, s, CONTENT_BYTES_MAX));
        if self.shared.content_bytes + d.len() <= KEPT_BYTES_MAX {
            self.shared.content_bytes += d.len();
            self.shared.contents.insert(key, (s.clone(), d.clone()));
        }
        d
    }

    /// Runs a page's `/Contents`: one stream or several as if joined.
    pub(crate) fn page(&mut self, contents: &Obj, res: &Res) {
        let doc = self.doc.clone();
        let keep = self.state.clone();
        match doc.resolve(contents) {
            Obj::Stream(s) if self.large(std::slice::from_ref(&s)) => self.run_large(vec![s], res),
            Obj::Stream(s) => {
                let d = filter::decode_plain(&doc, &s, CONTENT_BYTES_MAX);
                self.run(&d, res);
            }
            Obj::Arr(a) => {
                let list: Vec<_> = a
                    .iter()
                    .filter_map(|o| doc.resolve(o).stream().cloned())
                    .collect();
                if self.large(&list) {
                    self.run_large(list, res);
                    self.state = keep;
                    self.marks.clear();
                    self.hidden = 0;
                    return;
                }
                let mut all = Vec::new();
                for o in a.iter() {
                    if let Obj::Stream(s) = doc.resolve(o) {
                        let left = CONTENT_BYTES_MAX.saturating_sub(all.len());
                        all.extend(filter::decode_plain(&doc, &s, left));
                        all.push(b'\n');
                    }
                }
                self.run(&all, res);
            }
            _ => {}
        }
        // Annotations start from the page as it was.
        self.state = keep;
        self.marks.clear();
        self.hidden = 0;
    }

    // Whether contents are worth several threads.
    fn large(&self, streams: &[Arc<Stream>]) -> bool {
        let bytes: usize = streams.iter().map(|s| s.data.len()).sum();
        self.shared.threads > 1 && bytes >= FEED_BYTES_MIN
    }

    fn run_large(&mut self, streams: Vec<Arc<Stream>>, res: &Res) {
        let apart = self.shared.threads >= APART_THREADS_MIN;
        let feed = Feed::new(streams, apart);
        let setting = Setting {
            doc: self.doc.clone(),
            layers: self.layers.clone(),
            res: res.clone(),
            view: self.view,
            back: self.back,
            base: self.base,
        };
        let (deadline, threads, fine) =
            (self.shared.deadline, self.shared.threads, self.shared.fine);
        // Every thread has caches of its own.
        let runner = || {
            let setting = setting.clone();
            let mut shared = Shared {
                deadline,
                threads: 1,
                fine,
                ..Shared::default()
            };
            move |errand: Errand| setting.run(&mut shared, errand)
        };
        std::thread::scope(|s| {
            let _closer = feed::Closer(&feed);
            let start = |name: &str| std::thread::Builder::new().name(name.into());
            let mut decoders = 0;
            let (feed, doc) = (&feed, &setting.doc);
            // A few decode faster than all others together read, and the fewer
            // there are, the less each has to guess.
            let split = if apart { threads.div_ceil(3) } else { 1 };
            for _ in 0..feed.decoders() {
                let decode = move || feed.decode(doc, CONTENT_BYTES_MAX, split);
                decoders += usize::from(start("decode").spawn_scoped(s, decode).is_ok());
            }
            for _ in 1..threads {
                let _ = start("lex").spawn_scoped(s, || feed.serve(&mut runner()));
            }
            if decoders > 0 {
                self.run_feed(feed, res, &mut runner());
            }
        });
    }

    /// Runs one content stream. States it saved and did not restore go.
    pub(crate) fn run(&mut self, data: &[u8], res: &Res) {
        let floor = self.saved.len();
        let rest = std::mem::take(&mut self.rest);
        let mut tape = self.shared.tapes.pop().unwrap_or_default();
        self.follow(Cow::Borrowed(data), 0, None, &mut tape, res, floor);
        self.shared.tapes.push(tape);
        self.rest = rest;
        while self.saved.len() > floor {
            self.restore();
        }
    }

    // Runs what the feed brings, read ahead by other threads.
    fn run_feed(&mut self, feed: &Feed, res: &Res, run: &mut dyn FnMut(Errand) -> Drawn) {
        let floor = self.saved.len();
        let mut own = Tape::default();
        // Names known to be color spaces.
        let mut spaces = Vec::new();
        while !self.stopped {
            let piece = match feed.next(false, run) {
                Next::Piece(piece) => piece,
                Next::Drawn(drawn) => {
                    self.take(drawn);
                    continue;
                }
                Next::Nothing => break,
            };
            let piece = match self.errand(piece, res, floor, &mut spaces) {
                Ok(errand) => {
                    feed.send(errand);
                    continue;
                }
                Err(piece) => piece,
            };
            while let Next::Drawn(drawn) = feed.next(true, run) {
                self.take(drawn);
            }
            self.play(&piece.tape, res, floor);
            if let End::Open(at) | End::Image(at) = piece.end {
                let image = matches!(piece.end, End::Image(_));
                self.go_on(
                    Cow::Borrowed(piece.data.bytes()),
                    at,
                    image,
                    Some(feed),
                    &mut own,
                    res,
                    floor,
                );
            }
            feed.give_back(piece);
        }
        while self.saved.len() > floor {
            self.restore();
        }
    }

    // Takes what an errand painted.
    fn take(&mut self, drawn: Drawn) {
        self.stopped |= drawn.stopped;
        for batch in drawn.batches {
            self.marked = true;
            match &mut self.output {
                Output::Press(s) => s.paint(batch, false),
                Output::List(l) => l.batches.push(batch),
            }
        }
    }

    // Makes an errand of a piece and goes on to where the piece ends, if it
    // can be run apart. Otherwise the piece comes back.
    fn errand(
        &mut self,
        piece: Box<Piece>,
        res: &Res,
        floor: usize,
        spaces: &mut Vec<Name>,
    ) -> Result<Errand, Box<Piece>> {
        let Some(plan) = &piece.plan else {
            return Err(piece);
        };
        // Going back without a saved state does nothing, and then what was set
        // before still counts.
        let Some(from) = self
            .saved
            .len()
            .checked_sub(plan.pops)
            .filter(|n| *n >= floor)
        else {
            return Err(piece);
        };
        let ready = self.rest.0.is_empty()
            && self.rest.1.is_empty()
            && self.clip_next.is_none()
            && self.text_clip.is_empty()
            && (plan.paints || self.trace.is_empty())
            && self.saved.len() < STATES_MAX / 2
            && !self.uncolored
            && self.saved[from..]
                .iter()
                .chain([&self.state])
                .all(State::is_simple);
        if !ready {
            return Err(piece);
        }
        for name in &plan.spaces {
            if !spaces.contains(name) {
                if Space::load(&self.doc, &Obj::Name(name.clone()), res.as_deref()).is_none() {
                    return Err(piece);
                }
                spaces.push(name.clone());
            }
        }
        if !self.batch.items.is_empty() {
            self.flush(false);
        }
        let errand = Errand {
            state: self.state.clone(),
            saved: self.saved[from..].to_vec(),
            trace: std::mem::take(&mut self.trace),
            tm: self.tm,
            tlm: self.tlm,
            marks: self.marks.clone(),
            hidden: self.hidden,
            batch: match &self.output {
                Output::Press(p) => p.empty(),
                Output::List(_) => Batch::default(),
            },
            piece,
        };
        // Nothing of this is to be painted.
        self.guessed += 1;
        if let Some(plan) = &errand.piece.plan {
            for at in &plan.ops {
                self.step(&errand.piece.tape, *at as usize, res, floor);
            }
        }
        self.guessed -= 1;
        // Text is shown again to tell where it ends; the errand paints it.
        self.batch.clear();
        self.batch_id = fresh_id();
        self.state.touch();
        self.keep_rest(&errand.piece.tape);
        Ok(errand)
    }

    // Reads and runs from `at`; the feed brings what follows.
    fn follow(
        &mut self,
        data: Cow<'_, [u8]>,
        at: usize,
        feed: Option<&Feed>,
        tape: &mut Tape,
        res: &Res,
        floor: usize,
    ) {
        self.go_on(data, at, false, feed, tape, res, floor);
    }

    #[allow(clippy::too_many_arguments)]
    fn go_on(
        &mut self,
        mut data: Cow<'_, [u8]>,
        mut at: usize,
        mut image: bool,
        mut feed: Option<&Feed>,
        tape: &mut Tape,
        res: &Res,
        floor: usize,
    ) {
        // Pieces added to what does not end: more each time.
        let mut more = 1;
        // Little at first: painting starts sooner.
        let mut step = FIRST_STEP_BYTES;
        while !self.stopped {
            if image {
                let mut lex = Lexer::new(&data, at);
                let found = self.inline_image(&mut lex, res);
                let end = lex.pos;
                // It may go on in the next piece.
                if end >= data.len()
                    && let Some(f) = feed
                {
                    if !f.join(&mut data, more) {
                        feed = None;
                    }
                    more *= 2;
                    continue;
                }
                if let Some((dict, bytes)) = found {
                    let stream = Arc::new(Stream {
                        dict: Arc::new(dict),
                        data: Data::Own(Arc::from(&data[bytes])),
                        id: (0, 0),
                    });
                    if let Some(i) = Image::load(&self.doc.clone(), &stream, res.as_deref(), true) {
                        self.image(i);
                    }
                }
                image = false;
                at = end;
                continue;
            }
            tape.clear();
            let end = tape.read(&data, at, step, feed.is_none());
            step = (step * 2).min(STEP_BYTES);
            self.play(tape, res, floor);
            match end {
                End::Done => return,
                End::More(p) => at = p,
                End::Open(p) => {
                    at = p;
                    if !feed.is_some_and(|f| f.join(&mut data, more)) {
                        feed = None;
                    }
                    more *= 2;
                }
                End::Image(p) => {
                    at = p;
                    image = true;
                }
            }
        }
    }

    // Runs operators that were read.
    fn play(&mut self, tape: &Tape, res: &Res, floor: usize) {
        for i in 0..tape.ops.len() {
            if self.out_of_time() {
                return;
            }
            self.step(tape, i, res, floor);
        }
        self.keep_rest(tape);
    }

    // Keeps the operands whose operator is still to come.
    fn keep_rest(&mut self, tape: &Tape) {
        if self.rest.0.len() + self.rest.1.len() < OPERANDS_MAX {
            self.rest.0.extend_from_slice(&tape.nums[tape.rest[0]..]);
            self.rest.1.extend_from_slice(&tape.objs[tape.rest[1]..]);
        }
    }

    #[inline]
    fn step(&mut self, tape: &Tape, i: usize, res: &Res, floor: usize) {
        match &tape.ops[i] {
            Op::Path(r) => self
                .trace
                .append(&tape.runs[*r as usize], &tape.tracer.path),
            Op::Show(r) => {
                self.show(tape.text_of(*r), res);
                self.full();
            }
            Op::ShowParts(r) => {
                for p in &tape.parts[r[0] as usize..r[1] as usize] {
                    match p {
                        Part::Shift(v) => self.shift_text(*v),
                        Part::Text(r) => self.show(tape.text_of(*r), res),
                    }
                }
                self.full();
            }
            Op::Word {
                word,
                len,
                nums,
                objs,
            } => {
                let Some(word) = word.get(..usize::from(*len)) else {
                    self.rest.0.clear();
                    self.rest.1.clear();
                    return;
                };
                let nums = &tape.nums[nums[0] as usize..nums[1] as usize];
                let objs = &tape.objs[objs[0] as usize..objs[1] as usize];
                if i == 0 && !(self.rest.0.is_empty() && self.rest.1.is_empty()) {
                    let (mut n, mut o) = std::mem::take(&mut self.rest);
                    n.extend_from_slice(nums);
                    o.extend_from_slice(objs);
                    self.operator(word, &n, &o, res, floor);
                } else {
                    self.operator(word, nums, objs, res, floor);
                }
            }
        }
    }

    fn restore(&mut self) {
        if let Some(s) = self.saved.pop() {
            self.state = s;
        }
    }

    #[allow(clippy::cognitive_complexity)]
    fn operator(&mut self, word: &[u8], n: &[f64], o: &[Obj], res: &Res, floor: usize) {
        if self.trace.follow(word, n) {
            return;
        }
        let k = n.len();
        // The last operands count when there are too many.
        let tail = |want: usize| (k >= want).then(|| &n[k - want..]);
        match word {
            b"f" | b"F" => self.paint_path(Some(false), false),
            b"f*" => self.paint_path(Some(true), false),
            b"S" => self.paint_path(None, true),
            b"s" => {
                self.trace.close();
                self.paint_path(None, true);
            }
            b"B" => self.paint_path(Some(false), true),
            b"B*" => self.paint_path(Some(true), true),
            b"b" => {
                self.trace.close();
                self.paint_path(Some(false), true);
            }
            b"b*" => {
                self.trace.close();
                self.paint_path(Some(true), true);
            }
            b"n" => self.paint_path(None, false),
            b"W" => self.clip_next = Some(false),
            b"W*" => self.clip_next = Some(true),
            // State.
            b"q" => {
                if self.saved.len() < STATES_MAX {
                    self.saved.push(self.state.clone());
                }
            }
            b"Q" => {
                if self.saved.len() > floor {
                    self.restore();
                }
            }
            b"cm" => {
                if let Some(m) = tail(6).and_then(Matrix::from_slice) {
                    let user = m.then(&self.state.user);
                    let m = m.then(&self.state.ctm);
                    if m.is_finite() {
                        self.state.ctm = m;
                        self.state.user = user;
                        self.state.looks[1] = None;
                    }
                }
            }
            b"w" => {
                if let Some(&w) = n.last() {
                    self.line(|s| s.width = w.abs());
                }
            }
            b"J" => {
                if let Some(&v) = n.last() {
                    self.line(|s| {
                        s.cap = match v as i64 {
                            1 => Cap::Round,
                            2 => Cap::Square,
                            _ => Cap::Butt,
                        };
                    });
                }
            }
            b"j" => {
                if let Some(&v) = n.last() {
                    self.line(|s| {
                        s.join = match v as i64 {
                            1 => Join::Round,
                            2 => Join::Bevel,
                            _ => Join::Miter,
                        };
                    });
                }
            }
            b"M" => {
                if let Some(&v) = n.last() {
                    self.line(|s| s.miter = v.max(1.0));
                }
            }
            b"d" => {
                if let Some(Obj::Arr(a)) = o.last() {
                    let v: Vec<f64> = a.iter().filter_map(Obj::num).collect();
                    self.dash(&v, n.last().copied().unwrap_or(0.0));
                }
            }
            b"gs" => {
                if let Some(d) = self.resource(res, b"ExtGState", o)
                    && let Some(d) = d.dict()
                {
                    self.ext_state(&d.clone(), res);
                }
            }
            b"i" | b"ri" => {}
            // Colors.
            b"g" | b"G" => self.device(Space::Gray, tail(1), res, word[0] == b'G'),
            b"rg" | b"RG" => self.device(Space::Rgb, tail(3), res, word[0] == b'R'),
            b"k" | b"K" => self.device(Space::Cmyk, tail(4), res, word[0] == b'K'),
            b"cs" | b"CS" => {
                if let Some(name) = o.last()
                    && !self.uncolored
                    && !self.same_space(name, res, word[0] == b'C')
                    && let Some(space) = Space::load(&self.doc, name, res.as_deref())
                {
                    let c = space.initial();
                    let ink = Ink {
                        rgb: space.rgb(&c),
                        none: space.paints_nothing(),
                        space,
                        pattern: None,
                    };
                    self.set_ink(ink, word[0] == b'C');
                }
            }
            b"sc" | b"scn" | b"SC" | b"SCN" => self.color(n, o, res, word[0] == b'S'),
            b"sh" => {
                if let Some(s) = self.resource(res, b"Shading", o) {
                    self.shading_fill(&s, res);
                }
            }
            // Objects.
            b"Do" => {
                if let Some(Obj::Stream(s)) = self.resource(res, b"XObject", o) {
                    self.xobject(&s, res);
                }
            }
            // Text.
            b"BT" => {
                self.tm = Matrix::IDENTITY;
                self.tlm = Matrix::IDENTITY;
                self.text_from = Some((self.batch_id, self.batch.items.len()));
            }
            b"ET" => self.end_text(),
            b"Tc" => self.set(n, |s, v| s.char_space = v),
            b"Tw" => self.set(n, |s, v| s.word_space = v),
            b"Tz" => self.set(n, |s, v| s.stretch = v / 100.0),
            b"TL" => self.set(n, |s, v| s.leading = v),
            b"Ts" => self.set(n, |s, v| s.rise = v),
            b"Tr" => self.set(n, |s, v| s.mode = v as i64),
            b"Tf" => {
                if let Some(&size) = n.last() {
                    self.state.size = size;
                }
                // Labels often name the same font again and again.
                let name = o.last().and_then(Obj::name).unwrap_or(b"");
                let same = |f: &Named| {
                    f.name == name && res.as_ref().is_some_and(|r| Arc::ptr_eq(r, &f.res))
                };
                if !self.named.as_ref().is_some_and(same) {
                    let font = self
                        .resource(res, b"Font", o)
                        .and_then(|f| f.dict().map(|d| self.doc.fonts.get(&self.doc, d)));
                    self.named = res.as_ref().map(|r| Named {
                        res: r.clone(),
                        name: name.to_vec(),
                        font,
                    });
                }
                let font = self.named.as_ref().and_then(|f| f.font.as_ref());
                // Not even counted when it stays the same: threads that run
                // pieces of a page count the same fonts.
                if font.map(Arc::as_ptr) != self.state.font.as_ref().map(Arc::as_ptr) {
                    self.state.font = font.cloned();
                }
            }
            b"Td" => {
                if let Some(&[x, y]) = tail(2) {
                    self.next_line(x, y);
                }
            }
            b"TD" => {
                if let Some(&[x, y]) = tail(2) {
                    self.state.leading = -y;
                    self.next_line(x, y);
                }
            }
            b"Tm" => {
                if let Some(m) = tail(6).and_then(Matrix::from_slice) {
                    self.tm = m;
                    self.tlm = m;
                }
            }
            b"T*" => self.next_line(0.0, -self.state.leading),
            b"Tj" => {
                if let Some(Obj::Str(s)) = o.last() {
                    self.show(s, res);
                }
            }
            b"'" => {
                self.next_line(0.0, -self.state.leading);
                if let Some(Obj::Str(s)) = o.last() {
                    self.show(s, res);
                }
            }
            b"\"" => {
                if let Some(&[w, c]) = tail(2) {
                    self.state.word_space = w;
                    self.state.char_space = c;
                }
                self.next_line(0.0, -self.state.leading);
                if let Some(Obj::Str(s)) = o.last() {
                    self.show(s, res);
                }
            }
            b"TJ" => {
                if let Some(Obj::Arr(a)) = o.last() {
                    for v in a.iter() {
                        if let Obj::Str(s) = v {
                            self.show(s, res);
                        } else if let Some(v) = v.num() {
                            self.shift_text(v);
                        }
                    }
                }
            }
            b"d0" => {}
            b"d1" => {
                self.uncolored = true;
                self.state.stroke = self.state.fill.clone();
                self.state.stroke_alpha = self.state.fill_alpha;
                self.state.touch();
            }
            // Marked content.
            b"BMC" => self.marks.push(false),
            b"BDC" => {
                let hide = o.first().and_then(Obj::name) == Some(b"OC")
                    && o.len() > 1
                    && match &o[1] {
                        Obj::Name(_) => self
                            .resource(res, b"Properties", &o[1..2])
                            .is_some_and(|p| !self.layers.shown(&self.doc, &p)),
                        p => !self.layers.shown(&self.doc, p),
                    };
                self.marks.push(hide);
                self.hidden += u32::from(hide);
            }
            b"EMC" => self.hidden -= u32::from(self.marks.pop() == Some(true)),
            _ => {}
        }
        self.full();
    }

    // Has a batch painted once it is large enough.
    #[inline]
    fn full(&mut self) {
        let batch = &self.batch;
        let work = batch.pts.len() + 16 * batch.items.len() + 4 * batch.glyphs.len();
        if batch.pts.len() > BATCH_POINTS_MAX
            || batch.items.len() > BATCH_ITEMS_MAX
            || batch.glyphs.len() > BATCH_POINTS_MAX
            || batch.dots.len() > BATCH_POINTS_MAX
            || work > BATCH_WORK_MIN
                && self.guessed == 0
                && !(self.text_from.is_some() && self.state.joins_letters())
                && matches!(&self.output, Output::Press(p) if p.hungry(work))
        {
            self.flush(false);
        }
    }

    fn resource(&self, res: &Res, kind: &[u8], o: &[Obj]) -> Option<Obj> {
        let name = o.last()?.name()?;
        let table = self.doc.get(res.as_ref()?, kind);
        let v = table.dict()?.raw(name)?;
        // The reference is kept: optional content is told apart by it.
        let r = self.doc.resolve(v);
        (!r.is_null()).then_some(if kind == b"Properties" { v.clone() } else { r })
    }

    fn set(&mut self, n: &[f64], f: impl FnOnce(&mut State, f64)) {
        if let Some(&v) = n.last() {
            f(&mut self.state, v);
        }
    }

    fn line(&mut self, f: impl FnOnce(&mut StrokeStyle)) {
        f(Arc::make_mut(&mut self.state.line));
    }

    fn dash(&mut self, v: &[f64], phase: f64) {
        let fine = v.iter().all(|x| *x >= 0.0 && x.is_finite()) && v.iter().sum::<f64>() > 0.0;
        self.line(|s| {
            s.dash = if fine { v.to_vec() } else { Vec::new() };
            s.phase = if phase.is_finite() { phase } else { 0.0 };
        });
    }

    // ---------------------------------------------------------- colors

    fn set_ink(&mut self, ink: Ink, stroke: bool) {
        if stroke {
            self.state.stroke = ink;
            self.state.looks[1] = None;
        } else {
            self.state.fill = ink;
            self.state.looks[0] = None;
        }
    }

    /// What the resources put in the place of the device spaces. Most pages
    /// have nothing of the kind, and set millions of colors.
    fn stand_ins(&mut self, res: &Res) -> &[Option<Arc<Space>>; 3] {
        let same = match (&self.stand_ins.0, res) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            let load = |name: &[u8]| Space::stand_in(&self.doc, name, res.as_deref());
            let spaces = [&b"DeviceGray"[..], b"DeviceRGB", b"DeviceCMYK"].map(load);
            self.stand_ins = (res.clone(), spaces);
        }
        &self.stand_ins.1
    }

    fn device(&mut self, space: Space, n: Option<&[f64]>, res: &Res, stroke: bool) {
        if self.uncolored {
            return;
        }
        if let Some(n) = n {
            let which = n.len() / 2;
            if let Some(space) = &self.stand_ins(res)[which] {
                let ink = Ink {
                    rgb: space.rgb(n),
                    none: space.paints_nothing(),
                    space: space.clone(),
                    pattern: None,
                };
                self.set_ink(ink, stroke);
                return;
            }
            let rgb = space.rgb(n);
            let old = if stroke {
                &mut self.state.stroke
            } else {
                &mut self.state.fill
            };
            let same = std::mem::discriminant(&*old.space) == std::mem::discriminant(&space);
            // The same color again: keep the look.
            if same && old.rgb == rgb && old.pattern.is_none() && !old.none {
                return;
            }
            if same && old.pattern.is_none() {
                (old.rgb, old.none) = (rgb, false);
                self.state.looks[usize::from(stroke)] = None;
                return;
            }
            self.set_ink(
                Ink {
                    space: Arc::new(space),
                    rgb,
                    pattern: None,
                    none: false,
                },
                stroke,
            );
        }
    }

    // Sets the first color of the space the ink has already, if it is named.
    fn same_space(&mut self, name: &Obj, res: &Res, stroke: bool) -> bool {
        if self.stand_ins(res).iter().any(Option::is_some) {
            return false;
        }
        let ink = if stroke {
            &mut self.state.stroke
        } else {
            &mut self.state.fill
        };
        if let Some(space) = name.name().and_then(Space::device)
            && Arc::ptr_eq(space, &ink.space)
        {
            ink.rgb = space.rgb(&space.initial());
            ink.pattern = None;
            ink.none = space.paints_nothing();
            self.state.looks[usize::from(stroke)] = None;
            return true;
        }
        false
    }

    fn color(&mut self, n: &[f64], o: &[Obj], res: &Res, stroke: bool) {
        if self.uncolored {
            return;
        }
        let pattern = o
            .last()
            .is_some_and(|v| v.name().is_some())
            .then(|| Pattern {
                obj: self.resource(res, b"Pattern", o).unwrap_or(Obj::Null),
                base: self.base,
                user: self.base_user,
            });
        let ink = if stroke {
            &mut self.state.stroke
        } else {
            &mut self.state.fill
        };
        let n = if pattern.is_some() {
            n
        } else {
            &n[n.len()
                .saturating_sub(ink.space.comps().min(COMPONENTS_MAX))..]
        };
        ink.rgb = ink.space.rgb(n);
        ink.none = ink.space.paints_nothing();
        ink.pattern = pattern;
        self.state.looks[usize::from(stroke)] = None;
    }

    fn ext_state(&mut self, d: &Arc<Dict>, res: &Res) {
        let doc = self.doc.clone();
        self.state.touch();
        for (k, v) in d.entries() {
            let v = doc.resolve(v);
            match k.bytes() {
                b"LW" => {
                    if let Some(w) = v.num() {
                        self.line(|s| s.width = w.abs());
                    }
                }
                b"LC" => {
                    if let Some(v) = v.num() {
                        self.operator(b"J", &[v], &[], res, usize::MAX);
                    }
                }
                b"LJ" => {
                    if let Some(v) = v.num() {
                        self.operator(b"j", &[v], &[], res, usize::MAX);
                    }
                }
                b"ML" => {
                    if let Some(v) = v.num() {
                        self.line(|s| s.miter = v.max(1.0));
                    }
                }
                b"D" => {
                    if let Some(a) = v.arr()
                        && let Some(list) = a.first().and_then(|x| doc.nums(x, 1 << 16))
                    {
                        let phase = a.get(1).and_then(|p| doc.resolve(p).num()).unwrap_or(0.0);
                        self.dash(&list, phase);
                    }
                }
                b"Font" => {
                    if let Some(a) = v.arr() {
                        if let Some(f) = a.first().map(|f| doc.resolve(f))
                            && let Some(f) = f.dict()
                        {
                            self.state.font = Some(doc.fonts.get(&doc, f));
                        }
                        if let Some(s) = a.get(1).and_then(|s| doc.resolve(s).num()) {
                            self.state.size = s;
                        }
                    }
                }
                b"CA" => {
                    if let Some(v) = v.num() {
                        self.state.stroke_alpha = v.max(0.0).min(1.0) as f32;
                    }
                }
                b"ca" => {
                    if let Some(v) = v.num() {
                        self.state.fill_alpha = v.max(0.0).min(1.0) as f32;
                    }
                }
                b"BM" => {
                    let mode = match &v {
                        Obj::Arr(a) => a
                            .iter()
                            .find_map(|m| doc.resolve(m).name().and_then(blend_mode)),
                        v => v.name().and_then(blend_mode),
                    };
                    self.state.blend = mode.unwrap_or_default();
                }
                b"TK" => {
                    if let Obj::Bool(on) = v {
                        self.state.knockout = on;
                    }
                }
                b"SMask" => {
                    self.state.mask = match v.dict() {
                        Some(m) => self.soft_mask(&m.clone(), res),
                        None => None,
                    };
                }
                _ => {}
            }
        }
    }

    fn soft_mask(&mut self, d: &Arc<Dict>, res: &Res) -> Option<Arc<SoftMask>> {
        let key = (Arc::as_ptr(d) as usize, bits(&self.state.ctm));
        if let Some(m) = self.shared.masks.get(&key) {
            return m.clone();
        }
        if self.depth >= NESTING_DEPTH_MAX {
            return None;
        }
        let doc = self.doc.clone();
        let form = doc.get(d, b"G");
        let form = form.stream()?;
        let luminosity = doc.get(d, b"S").name() != Some(b"Alpha");
        let mut backdrop = BLACK;
        let mut inks = false;
        if luminosity {
            let group = doc.get(&form.dict, b"Group");
            let space = group
                .dict()
                .and_then(|g| g.raw(b"CS").cloned())
                .and_then(|cs| Space::load(&doc, &cs, res.as_deref()));
            if let Some(c) = doc.nums(&doc.get(d, b"BC"), COMPONENTS_MAX) {
                backdrop = match &space {
                    Some(s) => s.rgb(&c),
                    None => match c.len() {
                        1 => Space::Gray.rgb(&c),
                        4 => Space::Cmyk.rgb(&c),
                        _ => Space::Rgb.rgb(&c),
                    },
                };
            } else {
                inks = matches!(space.as_deref(), Some(Space::Cmyk));
            }
        }
        let transfer = Function::load(&doc, &doc.get(d, b"TR")).map(|f| {
            let mut t = Box::new([0.0f32; 257]);
            for (i, t) in t.iter_mut().enumerate() {
                let mut o = [0.0; COMPONENTS_MAX];
                let n = f.outs.min(COMPONENTS_MAX);
                f.eval(&[i as f64 / 256.0], &mut o[..n]);
                *t = o[0].max(0.0).min(1.0) as f32;
            }
            t
        });
        // Against masks that hold themselves.
        self.shared.masks.insert(key, None);
        let (ctm, view, base) = (self.state.ctm, self.view, self.base);
        let mut sub = self.child(ctm, view, view.map(f64::from));
        sub.base = base;
        sub.form(form, res, false);
        let list = sub.finish()?;
        let mut items = list.batches.iter().flat_map(|b| &b.items);
        if inks
            && items.all(|i| match &i.shape {
                Shape::Push(_) | Shape::Pop => true,
                Shape::Copies(c) => c.at.is_empty(),
                _ => false,
            })
        {
            // A mask of inks with nothing on it covers nothing in other
            // viewers, though it should cover everything.
            backdrop = [1.0; 3];
        }
        let m = Arc::new(SoftMask {
            id: fresh_id(),
            list: Arc::new(list),
            luminosity,
            backdrop,
            transfer,
        });
        self.shared.masks.insert(key, Some(m.clone()));
        Some(m)
    }

    // --------------------------------------------------------- painting

    /// What fills shapes now: `None` when that leaves no mark.
    fn paint(&mut self, stroke: bool) -> Option<Paint> {
        let ink = if stroke {
            &self.state.stroke
        } else {
            &self.state.fill
        };
        if ink.none {
            return None;
        }
        let Some(Pattern { obj: p, base, user }) = ink.pattern.clone() else {
            return Some(Paint::Solid(ink.rgb));
        };
        let rgb = ink.rgb;
        let d = p.dict()?.clone();
        let doc = self.doc.clone();
        let own = doc
            .nums(&doc.get(&d, b"Matrix"), 6)
            .and_then(|v| Matrix::from_slice(&v))
            .unwrap_or(Matrix::IDENTITY);
        let m = own.then(&base);
        if doc.int(&d, b"PatternType") == Some(2) {
            let key = (Arc::as_ptr(&d) as usize, bits(&m), self.view);
            if let Some(p) = self.shared.shadings.get(&key) {
                return Some(p.clone());
            }
            let s = Shading::load(&doc, &doc.get(&d, b"Shading"), None)?;
            self.shared.meshes |= s.is_mesh();
            // Patterns inside a form start from the form, not from the page.
            let back = self.back.filter(|_| user == Matrix::IDENTITY);
            let back = back.map(|b| Back { then: own, ..b });
            let p = Paint::Shader(Arc::new(s.placed(m, self.view, true).found_by(back)));
            self.shared.shadings.insert(key, p.clone());
            return Some(p);
        }
        let Obj::Stream(s) = &p else {
            return None;
        };
        let tile = Tile::read(&doc, s, m, self.shared.fine, self.dense)?;
        let color = tile.uncolored.then_some(rgb);
        self.tile(&tile, color)
    }

    /// A tiling pattern as paint. Lists and textures are made once for each
    /// matrix they are seen under.
    fn tile(&mut self, tile: &Tile, color: Option<Rgb>) -> Option<Paint> {
        let key = tile.key(color, self.view);
        if let Some(p) = self.shared.tiles.get(&key) {
            return p;
        }
        if self.depth >= NESTING_DEPTH_MAX {
            return None;
        }
        // Against patterns that paint with themselves.
        self.shared.tiles.put(key, None);
        let plan = tile.plan(self.view);
        self.shared.patterns |= self.depth > 0 && (plan.average || plan.texture);
        let paint = if plan.average {
            let average_key = tile.average_key(color);
            let c = match self.shared.tiles.average(&average_key) {
                Some(c) => c,
                None => {
                    let at = tile.square();
                    let list = self.tile_list(tile, (at.matrix, at.view), f64::MAX, color)?;
                    let c = at.average(&list);
                    self.shared.tiles.put_average(average_key, c);
                    c
                }
            };
            Paint::Shader(Arc::new(tile::Flat(c)))
        } else if plan.texture {
            let at = tile.texture(&mut self.shared.texels_left);
            let dense = tile.density(&at);
            let list = self.tile_list(tile, (at.matrix, at.view), dense, color)?;
            Paint::Shader(Arc::new(at.placed(list, tile)))
        } else {
            let list = self.tile_list(tile, (tile.matrix, plan.cell_view), self.dense, color)?;
            Paint::Shader(Arc::new(tile.copies(list, self.view)))
        };
        self.shared.tiles.put(key, Some(paint.clone()));
        Some(paint)
    }

    fn tile_list(
        &mut self,
        tile: &Tile,
        (m, view): (Matrix, Box4),
        dense: f64,
        color: Option<Rgb>,
    ) -> Option<Arc<List>> {
        let mut sub = self.child(m, view, view.map(f64::from));
        sub.dense = dense;
        if let Some(rgb) = color {
            sub.state.fill.rgb = rgb;
            sub.state.stroke.rgb = rgb;
            sub.uncolored = true;
        }
        sub.clip_box(tile.bbox);
        let data = sub.content(&tile.stream);
        let res = sub.doc.get(&tile.stream.dict, b"Resources").dict().cloned();
        sub.run(&data, &res);
        sub.finish().map(Arc::new)
    }

    fn look(&mut self, stroke: bool) -> Option<u32> {
        if let Some((batch, i)) = self.state.looks[usize::from(stroke)]
            && batch == self.batch_id
        {
            return Some(i);
        }
        let paint = self.paint(stroke)?;
        let alpha = if stroke {
            self.state.stroke_alpha
        } else {
            self.state.fill_alpha
        };
        let i = self.add_look(paint, alpha);
        self.state.looks[usize::from(stroke)] = Some((self.batch_id, i));
        Some(i)
    }

    fn add_look(&mut self, paint: Paint, alpha: f32) -> u32 {
        if let Paint::Shader(s) = &paint
            && self.batch.shaders.last().is_none_or(|l| !Arc::ptr_eq(l, s))
        {
            self.batch.shaders.push(s.clone());
        }
        self.faint |= alpha < 1.0 || self.state.mask.is_some() || matches!(paint, Paint::Shader(_));
        let clip = self.batch.clip(&self.state.clip);
        self.batch.looks.push(Look {
            paint,
            alpha,
            blend: self.state.blend,
            clip,
            mask: self.state.mask.clone(),
        });
        self.batch.looks.len() as u32 - 1
    }

    // The pixels a box can touch, given the clip.
    fn seen(&self, b: [f64; 4]) -> Option<Box4> {
        let b = intersect(b, self.state.clip.rect);
        if b[0] > b[2] || b[1] > b[3] || self.hidden > 0 {
            return None;
        }
        let r = outward(b, self.view);
        (!hollow(r)).then_some(r)
    }

    fn item(&mut self, bounds: Box4, look: u32, shape: Shape) {
        self.blended |= self.state.blend != Blend::Normal;
        self.batch.items.push(Item {
            bounds,
            look,
            shape,
        });
    }

    fn matrix(&mut self, m: Matrix) -> u32 {
        if self.batch.matrices.last() != Some(&m) {
            self.batch.matrices.push(m);
        }
        self.batch.matrices.len() as u32 - 1
    }

    // Copies the current path into the batch.
    fn geom(&mut self) -> Geom {
        let b = &mut self.batch;
        let (v0, p0) = (b.verbs.len() as u32, b.pts.len() as u32);
        b.verbs.extend_from_slice(&self.trace.path.verbs);
        b.pts.extend_from_slice(&self.trace.path.pts);
        let (v1, p1) = (b.verbs.len() as u32, b.pts.len() as u32);
        let matrix = self.matrix(self.state.ctm);
        Geom {
            verbs: [v0, v1],
            pts: [p0, p1],
            matrix,
        }
    }

    // The path as an upright rectangle in pixels.
    fn as_rect(&self) -> Option<[f64; 4]> {
        if !self.state.ctm.is_rectilinear() {
            return None;
        }
        if !self.trace.rect {
            let v = &self.trace.path.verbs;
            let p = &self.trace.path.pts;
            let n = p.len();
            let closed = matches!(v.last(), Some(Verb::Close));
            if !(n == 4 || (n == 5 && p[0] == p[4]))
                || v.len() != n + usize::from(closed)
                || v[0] != Verb::Move
                || v[1..n].iter().any(|v| *v != Verb::Line)
            {
                return None;
            }
            let flat = |a: usize, b: usize, k: usize| p[a][k] == p[b][k];
            let one = flat(0, 1, 1) && flat(1, 2, 0) && flat(2, 3, 1) && flat(3, 0, 0);
            let other = flat(0, 1, 0) && flat(1, 2, 1) && flat(2, 3, 0) && flat(3, 0, 1);
            if !one && !other {
                return None;
            }
        }
        Some(self.state.ctm.bounds(self.trace.bounds))
    }

    fn paint_path(&mut self, fill: Option<bool>, stroke: bool) {
        if !self.trace.path.is_empty() {
            let both = fill.is_some()
                && stroke
                && self.hidden == 0
                && (self.state.fill_alpha < 1.0
                    || self.state.stroke_alpha < 1.0
                    || self.state.blend != Blend::Normal
                    || self.state.mask.is_some());
            // Fill and stroke are one object: the stroke replaces the fill.
            let group = both && {
                let state = self.state.clone();
                let (_, at) = self.push_group(false, true, 1.0, Blend::Normal);
                // It need not be larger than its path.
                let b = self.state.ctm.bounds(self.trace.bounds);
                let r = self.reach();
                let bounds = self.seen([b[0] - r, b[1] - r, b[2] + r, b[3] + r]);
                self.batch.items[at].bounds = bounds.unwrap_or([0; 4]);
                if let Shape::Push(g) = &mut self.batch.items[at].shape {
                    g.sees_backdrop = state.blend != Blend::Normal;
                }
                self.state.blend = state.blend;
                self.state.mask = state.mask;
                self.state.touch();
                true
            };
            if let Some(even_odd) = fill {
                self.fill_path(even_odd);
            }
            if stroke {
                self.stroke_path();
            }
            if group {
                self.blended |= self.state.blend != Blend::Normal;
                self.pop_group(false);
                self.state.touch();
            }
            if let Some(even_odd) = self.clip_next {
                self.clip_path(even_odd);
            }
        }
        self.clip_next = None;
        self.trace.path.clear();
        self.trace.bounds = EMPTY;
        self.trace.rect = false;
    }

    // A pattern that fills everything there is to see, as the marks of its
    // cells.
    fn backdrop(&self, look: u32, r: [f64; 4]) -> Option<crate::list::Copies> {
        let look = &self.batch.looks[look as usize];
        let Paint::Shader(s) = &look.paint else {
            return None;
        };
        let whole = |r: [f64; 4]| {
            // The page itself may end half a pixel before its image.
            let v = self.view.map(f64::from);
            r[0] <= v[0] + 1e-3 && r[1] <= v[1] + 1e-3 && r[2] >= v[2] - 0.5 && r[3] >= v[3] - 0.5
        };
        let plain = look.alpha >= 1.0 && look.blend == Blend::Normal && look.mask.is_none();
        let clip = &self.batch.clips[look.clip as usize];
        if plain && clip.chain.is_none() && whole(clip.rect) && whole(r) {
            return s.copies();
        }
        None
    }

    fn fill_path(&mut self, even_odd: bool) {
        let b = self.state.ctm.bounds(self.trace.bounds);
        let Some(bounds) = self.seen(b) else {
            return;
        };
        let Some(look) = self.look(false) else {
            return;
        };
        let shape = match self.as_rect() {
            Some(r) if self.is_dust(look, r) => {
                self.dust(bounds, look, r);
                return;
            }
            Some(r) => match self.backdrop(look, r) {
                Some(copies) => Shape::Copies(Box::new(copies)),
                None => Shape::Rect(r),
            },
            None => Shape::Fill {
                geom: self.geom(),
                even_odd,
                edges: OnceLock::new(),
            },
        };
        self.item(bounds, look, shape);
    }

    // Whether a rectangle is so small that it only ever counts together with
    // others.
    fn is_dust(&self, look: u32, r: [f64; 4]) -> bool {
        let most = DUST_SIDE_MAX * f64::from(self.shared.fine.max(1));
        let look = &self.batch.looks[look as usize];
        r[2] - r[0] < most
            && r[3] - r[1] < most
            && look.alpha >= 1.0
            && look.blend == Blend::Normal
            && look.mask.is_none()
            && matches!(look.paint, Paint::Solid(_))
    }

    // Adds the ink of a tiny rectangle to its pixels. Shapes that follow each
    // other in one color mostly lie side by side, as in a drawing made of
    // points, so that their ink adds up. Painted one by one they would leave
    // some of the paper to be seen, however many there are.
    fn dust(&mut self, bounds: Box4, look: u32, r: [f64; 4]) {
        let end = self.batch.dots.len() as u32;
        let goes_on = matches!(
            self.batch.items.last(),
            Some(Item { look: l, shape: Shape::Dots(range), .. })
                if *l == look && range[1] == end && self.dust.0 == (self.batch_id, range[0])
        );
        if !goes_on {
            self.dust.0 = (self.batch_id, end);
            self.dust.1.clear();
            self.item(bounds, look, Shape::Dots([end; 2]));
        }
        for y in bounds[1]..bounds[3] {
            for x in bounds[0]..bounds[2] {
                let share = overlap(x, r[0], r[2]) * overlap(y, r[1], r[3]);
                if share <= 0.0 {
                    continue;
                }
                let dots = &mut self.batch.dots;
                match self.dust.1.entry([x, y]) {
                    Entry::Occupied(at) => dots[*at.get()].share += share,
                    Entry::Vacant(at) => {
                        at.insert(dots.len());
                        dots.push(Speck { x, y, share });
                    }
                }
            }
        }
        let end = self.batch.dots.len() as u32;
        if let Some(Item {
            bounds: b,
            shape: Shape::Dots(range),
            ..
        }) = self.batch.items.last_mut()
        {
            range[1] = end;
            *b = [
                b[0].min(bounds[0]),
                b[1].min(bounds[1]),
                b[2].max(bounds[2]),
                b[3].max(bounds[3]),
            ];
        }
    }

    // How far a stroke reaches from its path, in pixels.
    fn reach(&self) -> f64 {
        let s = &self.state.line;
        let (big, _) = self.state.ctm.scales();
        let corner = if s.join == Join::Miter {
            s.miter.max(1.5)
        } else {
            1.5
        };
        (s.width / 2.0 * big * corner).max(f64::from(self.shared.fine.max(1))) + 1.0
    }

    fn stroke_path(&mut self) {
        let b = self.state.ctm.bounds(self.trace.bounds);
        let r = self.reach();
        let Some(bounds) = self.seen([b[0] - r, b[1] - r, b[2] + r, b[3] + r]) else {
            return;
        };
        let Some(style) = self.pen() else {
            return;
        };
        let Some(look) = self.look(true) else {
            return;
        };
        let geom = self.geom();
        self.item(
            bounds,
            look,
            Shape::Stroke {
                geom,
                style,
                edges: OnceLock::new(),
            },
        );
    }

    fn pen(&mut self) -> Option<u32> {
        // The thinnest line there is stays one pixel wide.
        if self.state.line.width == 0.0 && self.shared.fine > 0 {
            let scale = self.state.ctm.mean_scale();
            let width = f64::from(self.shared.fine) / scale;
            if width.is_finite() {
                self.line(|s| s.width = width);
                let pen = self.pen();
                self.line(|s| s.width = 0.0);
                return pen;
            }
        }
        let style = &self.state.line;
        let ink = style.dash_ink(&self.state.ctm);
        if ink == Some(0.0) {
            return None;
        }
        let ink = ink.unwrap_or(1.0) as f32;
        if self
            .batch
            .pens
            .last()
            .is_none_or(|p| p.ink != ink || p.style != **style)
        {
            self.batch.pens.push(Arc::new(Pen {
                style: (**style).clone(),
                ink,
            }));
        }
        Some(self.batch.pens.len() as u32 - 1)
    }

    // ------------------------------------------------------------ clips

    /// The whole pixels that a clip along the axes touches. What a page cuts
    /// in two at one place, picture or not, is to meet without a seam.
    fn whole(&self, r: [f64; 4]) -> [f64; 4] {
        // Samples need none of this, and thin clips are often shapes.
        if self.shared.fine > 0 || r[2] - r[0] < CUT_SIDE_MIN || r[3] - r[1] < CUT_SIDE_MIN {
            return r;
        }
        [
            (r[0] + 0.001).floor(),
            (r[1] + 0.001).floor(),
            (r[2] - 0.001).ceil(),
            (r[3] - 0.001).ceil(),
        ]
    }

    fn clip_path(&mut self, even_odd: bool) {
        self.state.touch();
        if let Some(r) = self.as_rect() {
            self.state.clip.rect = intersect(self.state.clip.rect, self.whole(r));
            return;
        }
        let m = self.state.ctm;
        let b = m.bounds(self.trace.bounds);
        self.add_clip(
            ClipShape::Path {
                path: self.trace.path.clone(),
                matrix: m,
                even_odd,
            },
            b,
        );
    }

    /// Clips to a box in user space.
    /// Paints only in these rectangles, in pixels.
    pub(crate) fn only(&mut self, path: Path) {
        let shape = ClipShape::Path {
            path,
            matrix: Matrix::IDENTITY,
            even_odd: false,
        };
        self.add_clip(shape, self.view.map(f64::from));
    }

    fn clip_box(&mut self, b: [f64; 4]) {
        self.state.touch();
        let m = self.state.ctm;
        if m.is_rectilinear() {
            self.state.clip.rect = intersect(self.state.clip.rect, m.bounds(b));
            return;
        }
        let mut path = Path::default();
        path.rect(b[0], b[1], b[2] - b[0], b[3] - b[1]);
        let r = m.bounds(b);
        // A turned box that holds all there is changes nothing.
        if let Some(inv) = m.invert() {
            let c = self.state.clip.rect;
            let all = [[c[0], c[1]], [c[2], c[1]], [c[2], c[3]], [c[0], c[3]]]
                .iter()
                .all(|p| {
                    let q = inv.apply(*p);
                    q[0] >= b[0] && q[0] <= b[2] && q[1] >= b[1] && q[1] <= b[3]
                });
            if all {
                return;
            }
        }
        self.add_clip(
            ClipShape::Path {
                path,
                matrix: m,
                even_odd: false,
            },
            r,
        );
    }

    fn add_clip(&mut self, shape: ClipShape, bounds: [f64; 4]) {
        let out = [
            bounds[0].floor(),
            bounds[1].floor(),
            bounds[2].ceil(),
            bounds[3].ceil(),
        ];
        self.state.clip.rect = intersect(self.state.clip.rect, out);
        self.state.clip.chain = Some(Arc::new(ClipNode {
            id: fresh_id(),
            parent: self.state.clip.chain.take(),
            shape: Arc::new((shape, OnceLock::new())),
        }));
    }

    // ----------------------------------------------------------- groups

    /// Begins a group painted as the current state says; inside, the state
    /// starts neutral. Returns where its item is.
    fn push_group(
        &mut self,
        isolated: bool,
        knockout: bool,
        alpha: f32,
        blend: Blend,
    ) -> (u64, usize) {
        let bounds = self.seen(self.state.clip.rect).unwrap_or([0; 4]);
        let keep = self.state.blend;
        self.state.blend = blend;
        let look = self.add_look(Paint::Solid(BLACK), alpha);
        self.state.blend = keep;
        self.batch.items.push(Item {
            bounds,
            look,
            shape: Shape::Push(Box::new(Group {
                isolated,
                knockout,
                sees_backdrop: true,
            })),
        });
        self.state.fill_alpha = if knockout { self.state.fill_alpha } else { 1.0 };
        self.state.stroke_alpha = if knockout {
            self.state.stroke_alpha
        } else {
            1.0
        };
        self.state.blend = Blend::Normal;
        self.state.mask = None;
        self.state.touch();
        (self.batch_id, self.batch.items.len() - 1)
    }

    fn pop_group(&mut self, _plain: bool) {
        self.batch.items.push(Item {
            bounds: [0; 4],
            look: 0,
            shape: Shape::Pop,
        });
    }

    // ---------------------------------------------------------- objects

    fn shading_fill(&mut self, o: &Obj, res: &Res) {
        let Some(s) = Shading::load(&self.doc, o, res.as_deref()) else {
            return;
        };
        let m = self.state.ctm;
        let b = s.bbox.map_or(self.state.clip.rect, |b| m.bounds(b));
        let Some(bounds) = self.seen(b) else {
            return;
        };
        // Painted again in the same place it is the same picture.
        let at = (bits(&m), bits(&self.state.user), bounds);
        let kept = self.shaded.as_ref();
        let paint = if let Some((_, _, p)) = kept.filter(|k| Arc::ptr_eq(&k.0, &s) && k.1 == at) {
            p.clone()
        } else {
            let back = self.back.map(|b| Back {
                then: self.state.user,
                ..b
            });
            self.shared.meshes |= s.is_mesh();
            let p = Paint::Shader(Arc::new(s.placed(m, bounds, false).found_by(back)));
            self.shaded = Some((s, at, p.clone()));
            p
        };
        let look = self.add_look(paint, self.state.fill_alpha);
        self.item(bounds, look, Shape::All);
    }

    fn xobject(&mut self, s: &Arc<Stream>, res: &Res) {
        if let Some(oc) = s.dict.raw(b"OC")
            && !self.layers.shown(&self.doc, oc)
        {
            return;
        }
        match self.doc.get(&s.dict, b"Subtype").name() {
            Some(b"Image") => {
                let key = Arc::as_ptr(s) as usize;
                let img = match self.shared.images.get(&key) {
                    Some(i) => {
                        if let Some(i) = i {
                            i.shared.store(true, Ordering::Relaxed);
                        }
                        i.clone()
                    }
                    None => {
                        let i = Image::load(&self.doc, s, res.as_deref(), false);
                        self.shared.images.insert(key, i.clone());
                        i
                    }
                };
                if let Some(i) = img {
                    self.image(i);
                }
            }
            Some(b"Form") => self.form(s, res, false),
            // Damaged: tell a form by its box.
            None if s.dict.raw(b"BBox").is_some() => self.form(s, res, false),
            _ => {}
        }
    }

    /// Paints a small isolated group from a picture of it, if it can be.
    fn stamp(&mut self, s: &Arc<Stream>, bbox: &[f64; 4]) -> bool {
        let m = self.state.ctm;
        let side = f64::from(stamp::SIDE_MAX);
        let b = m.bounds(*bbox);
        if !(b[2] - b[0] <= side && b[3] - b[1] <= side) {
            return false;
        }
        let form = Arc::as_ptr(s) as usize;
        if !self.shared.stamps.used(s) || self.hidden > 0 {
            return false;
        }
        let Some(inherited) = self.inherited() else {
            return false;
        };
        let doc = self.doc.clone();
        let group = doc.get(&s.dict, b"Group");
        let Some(g) = group.dict() else {
            return false;
        };
        let flag = |k: &[u8]| matches!(doc.get(g, k), Obj::Bool(true));
        if doc.get(g, b"S").name() != Some(b"Transparency") || !flag(b"I") || flag(b"K") {
            return false;
        }
        if doc.get(&s.dict, b"Resources").dict().is_none() {
            return false;
        }
        let Some(at) = stamp::Spot::new(form, &m, bbox, inherited) else {
            return false;
        };
        let picture = match self.shared.stamps.get(&at) {
            Some(Some(p)) => p,
            Some(None) => return false,
            None => {
                if !self.shared.stamps.open() || self.depth >= NESTING_DEPTH_MAX {
                    return false;
                }
                // Against forms that paint themselves.
                self.shared.stamps.refuse(&at);
                let whole = [i32::MIN / 2, i32::MIN / 2, i32::MAX / 2, i32::MAX / 2];
                let view = outward(at.matrix.bounds(*bbox), whole);
                let state = self.state.clone();
                let uncolored = self.uncolored;
                // The form's own matrix is in `at.matrix` already.
                let mut sub = self.child(at.matrix, view, view.map(f64::from));
                sub.state = State {
                    ctm: sub.state.ctm,
                    user: sub.state.user,
                    fill_alpha: 1.0,
                    stroke_alpha: 1.0,
                    blend: Blend::Normal,
                    mask: None,
                    clip: sub.state.clip.clone(),
                    looks: [None; 2],
                    ..state
                };
                sub.uncolored = uncolored;
                sub.clip_box(*bbox);
                let data = sub.content(s);
                let own = doc.get(&s.dict, b"Resources").dict().cloned();
                sub.run(&data, &own);
                let stopped = sub.stopped;
                let list = sub.finish();
                self.stopped |= stopped;
                match list {
                    Some(l) if !stopped => {
                        self.shared.stamps.add(&at, &l, view, self.shared.fine > 0)
                    }
                    _ => return false,
                }
            }
        };
        let placed = stamp::Stamped {
            stamp: picture,
            origin: at.origin,
            scale: at.scale,
            nearest: self.shared.fine > 0,
        };
        if let Some(bounds) = self.seen(placed.bounds()) {
            let area = (bounds[2] - bounds[0]) as u64 * (bounds[3] - bounds[1]) as u64;
            self.shared.meetings += area;
            let paint = Paint::Shader(Arc::new(placed));
            let look = self.add_look(paint, self.state.fill_alpha);
            self.item(bounds, look, Shape::All);
        }
        true
    }

    /// What a form's content can see of the state around it, as a number;
    /// `None` when it is too much to tell.
    fn inherited(&self) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let st = &self.state;
        if st.fill.pattern.is_some() || st.stroke.pattern.is_some() {
            return None;
        }
        let mut h = DefaultHasher::new();
        for ink in [&st.fill, &st.stroke] {
            ink.rgb.map(f32::to_bits).hash(&mut h);
            ink.none.hash(&mut h);
        }
        // Few forms start by painting in a color space they never named.
        let l = &st.line;
        [l.width, l.miter, l.phase].map(f64::to_bits).hash(&mut h);
        (l.cap as u8, l.join as u8).hash(&mut h);
        for d in &l.dash {
            d.to_bits().hash(&mut h);
        }
        st.font
            .as_ref()
            .map(|f| Arc::as_ptr(f) as usize)
            .hash(&mut h);
        let text = [
            st.size,
            st.char_space,
            st.word_space,
            st.stretch,
            st.leading,
            st.rise,
        ];
        text.map(f64::to_bits).hash(&mut h);
        (st.mode, st.knockout).hash(&mut h);
        self.uncolored.hash(&mut h);
        Some(h.finish())
    }

    /// Paints a form: its matrix, its clip, its group and its content.
    /// With `whole`, the form is a group even if it does not say so.
    pub(crate) fn form(&mut self, s: &Arc<Stream>, res: &Res, whole: bool) {
        // A form cannot be a part of itself.
        let id = Arc::as_ptr(s) as usize;
        if self.depth >= NESTING_DEPTH_MAX || self.shared.forms.contains(&id) {
            return;
        }
        let doc = self.doc.clone();
        let d = &s.dict;
        let keep = self.state.clone();
        let base = (self.base, self.base_user);
        let old_path = std::mem::take(&mut self.trace.path);
        let old_box = std::mem::replace(&mut self.trace.bounds, EMPTY);
        let (tm, tlm) = (self.tm, self.tlm);
        let marks = std::mem::take(&mut self.marks);
        let hidden = self.hidden;
        if let Some(m) = doc
            .nums(&doc.get(d, b"Matrix"), 6)
            .and_then(|v| Matrix::from_slice(&v))
        {
            self.state.ctm = m.then(&self.state.ctm);
            self.state.user = m.then(&self.state.user);
        }
        let mut empty = false;
        if let Some(b) = doc.nums(&doc.get(d, b"BBox"), 4).filter(|b| b.len() == 4) {
            let b = [
                b[0].min(b[2]),
                b[1].min(b[3]),
                b[0].max(b[2]),
                b[1].max(b[3]),
            ];
            empty = self.stamp(s, &b);
            if !empty {
                self.clip_box(b);
                empty = is_empty(self.state.clip.rect);
            }
        }
        if !empty && self.seen(self.state.clip.rect).is_some() {
            self.base = self.state.ctm;
            self.base_user = self.state.user;
            let group = doc.get(d, b"Group");
            let group = group
                .dict()
                .filter(|g| doc.get(g, b"S").name() == Some(b"Transparency"));
            let flag = |k: &[u8]| group.is_some_and(|g| matches!(doc.get(g, k), Obj::Bool(true)));
            let (isolated, knockout) = (flag(b"I"), flag(b"K"));
            let st = &self.state;
            // On white paper some modes are no different from the normal one.
            let paper = !self.marked
                && self.batch.items.is_empty()
                && matches!(self.output, Output::Press(_));
            let normal = st.blend == Blend::Normal || paper && blend::keeps_on_white(st.blend);
            let plain = st.fill_alpha >= 1.0 && normal && st.mask.is_none();
            let was = std::mem::replace(&mut self.blended, false);
            let was_faint = std::mem::replace(&mut self.faint, false);
            self.guessed += 1;
            let outer = self.state.blend != Blend::Normal;
            let pushed = (group.is_some() || whole).then(|| {
                let (a, b) = (self.state.fill_alpha, self.state.blend);
                // Alphas start afresh inside, for knockout groups too.
                self.state.fill_alpha = 1.0;
                self.state.stroke_alpha = 1.0;
                self.push_group(isolated, knockout, a, b)
            });
            let data = self.content(s);
            let own = doc.get(d, b"Resources").dict().cloned();
            self.depth += 1;
            self.shared.forms.push(id);
            let uncolored = self.uncolored;
            self.run(&data, if own.is_some() { &own } else { res });
            self.shared.forms.pop();
            self.uncolored = uncolored;
            self.depth -= 1;
            self.guessed -= 1;
            if let Some((batch, at)) = pushed {
                let inside = self.blended;
                if batch == self.batch_id
                    && plain
                    && (!inside || !isolated && !knockout)
                    && !(knockout && self.faint)
                {
                    // The group makes no difference: paint its items as if
                    // it were not there.
                    self.batch.items[at].shape = Shape::Copies(Box::new(crate::list::Copies {
                        list: Arc::default(),
                        work: 0,
                        at: Vec::new(),
                        bounds: [0.0; 4],
                    }));
                    self.batch.items[at].bounds = [0; 4];
                } else {
                    if batch == self.batch_id
                        && let Shape::Push(g) = &mut self.batch.items[at].shape
                    {
                        g.sees_backdrop = inside;
                    }
                    self.pop_group(false);
                }
                // Outside, only the group's own blending is seen, unless
                // what is inside reaches through it.
                self.blended = was || outer || (inside && !isolated);
            } else {
                self.blended |= was;
            }
            self.faint |= was_faint;
        }
        self.state = keep;
        (self.base, self.base_user) = base;
        self.trace.path = old_path;
        self.trace.bounds = old_box;
        self.tm = tm;
        self.tlm = tlm;
        self.marks = marks;
        self.hidden = hidden;
    }

    fn image(&mut self, img: Arc<Image>) {
        let m = self.state.ctm;
        let snapped = image::Placed::snapped(&m, img.is_precise());
        let place = m.bounds([0.0, 0.0, 1.0, 1.0]);
        let b = snapped.unwrap_or(place);
        // A clip along the image's own edge would undo its filling whole
        // pixels, and show a seam between the parts of a picture.
        let clip = self.state.clip.rect;
        for k in 0..4 {
            if (clip[k] - place[k]).abs() < 0.01 {
                self.state.clip.rect[k] = if k < 2 {
                    clip[k].min(b[k])
                } else {
                    clip[k].max(b[k])
                };
            }
        }
        if snapped.is_some() && !img.is_precise() {
            self.state.clip.rect = self.whole(self.state.clip.rect);
        }
        self.image_in(img, snapped, b);
        self.state.clip.rect = clip;
    }

    fn image_in(&mut self, img: Arc<Image>, snapped: Option<[f64; 4]>, b: [f64; 4]) {
        let m = self.state.ctm;
        let Some(bounds) = self.seen(b) else {
            return;
        };
        let paint = if img.is_stencil() {
            let Some(p) = self.paint(false) else {
                return;
            };
            Some(p)
        } else {
            None
        };
        let own = self.state.mask.is_some() && img.has_soft_mask();
        let mask = if own { self.state.mask.take() } else { None };
        let placed: Arc<dyn Shade> = Arc::new(image::Placed::new(img, m, bounds, paint));
        let look = self.add_look(Paint::Shader(placed), self.state.fill_alpha);
        if own {
            self.state.mask = mask;
        }
        let shape = if let Some(r) = snapped {
            Shape::Rect(r)
        } else {
            let mut path = Path::default();
            path.rect(0.0, 0.0, 1.0, 1.0);
            let old = std::mem::replace(&mut self.trace.path, path);
            let geom = self.geom();
            self.trace.path = old;
            Shape::Fill {
                geom,
                even_odd: false,
                edges: OnceLock::new(),
            }
        };
        self.item(bounds, look, shape);
    }

    // Reads an inline image: its dictionary and where its data lies.
    fn inline_image(&self, lex: &mut Lexer<'_>, res: &Res) -> Option<(Dict, Range<usize>)> {
        let mut entries = Vec::new();
        loop {
            lex.skip_space();
            if lex.buf[lex.pos..].starts_with(b"ID") {
                lex.pos += 2;
                break;
            }
            let Some(Obj::Name(k)) = lex.object(false) else {
                return None;
            };
            // A keyword such as true is read as nothing.
            entries.push((k, lex.object(false)?));
        }
        // One white space byte ends the keyword.
        if lex
            .buf
            .get(lex.pos)
            .is_some_and(|b| crate::lex::is_space(*b))
        {
            if lex.buf[lex.pos..].starts_with(b"\r\n") {
                lex.pos += 1;
            }
            lex.pos += 1;
        }
        let dict = Dict::new(entries);
        let from = lex.pos.min(lex.buf.len());
        let (len, skip) = inline_length(&self.doc, &dict, &lex.buf[from..], res.as_deref());
        lex.pos = from + skip;
        Some((dict, from..from + len))
    }

    // ------------------------------------------------------------- text

    // Moves the next letter by thousandths of an em.
    fn shift_text(&mut self, v: f64) {
        let d = -v / 1000.0 * self.state.size;
        let vertical = self.state.font.as_ref().is_some_and(|f| f.vertical);
        let m = if vertical {
            Matrix::translate(0.0, d)
        } else {
            Matrix::translate(d * self.state.stretch, 0.0)
        };
        self.tm = m.then(&self.tm);
    }

    fn next_line(&mut self, x: f64, y: f64) {
        self.tlm = Matrix::translate(x, y).then(&self.tlm);
        self.tm = self.tlm;
    }

    fn end_text(&mut self) {
        if self.state.knockout {
            self.join_letters();
        }
        self.text_from = None;
        if !self.text_clip.is_empty() {
            let glyphs = std::mem::take(&mut self.text_clip);
            let mut b = EMPTY;
            for (p, m) in &glyphs {
                let r = m.bounds(p.bounds());
                grow(&mut b, [r[0], r[1]]);
                grow(&mut b, [r[2], r[3]]);
            }
            self.state.touch();
            self.add_clip(ClipShape::Glyphs(glyphs), b);
        }
    }

    // Makes one shape of the text object's letters where they lie over each
    // other, since what shows through them does so once.
    fn join_letters(&mut self) {
        /// Letters joined at most.
        const LETTERS_MAX: usize = 1 << 12;
        /// Pieces of text that are looked at for lying on each other.
        const TEXTS_MAX: usize = 64;
        let Some((id, first)) = self.text_from else {
            return;
        };
        // Mostly the letters are opaque.
        let through = |look: &Look| look.alpha < 1.0 || look.blend != Blend::Normal;
        let looks = &self.batch.looks;
        let mut some = self.batch.items.iter().skip(first);
        if id != self.batch_id || !some.any(|i| through(&looks[i.look as usize])) {
            return;
        }
        // Whether letters lie on others that cannot be made one shape with them.
        let mut knocks = false;
        let Batch {
            items,
            glyphs,
            matrices,
            verbs,
            pts,
            looks,
            ..
        } = &mut self.batch;
        let mut from = first;
        while from < items.len() {
            let look = items[from].look;
            let alike = |i: &Item| i.look == look && matches!(i.shape, Shape::Glyphs { .. });
            let n = items[from..].iter().take_while(|i| alike(i)).count();
            if n == 0 || !through(&looks[look as usize]) {
                from += n.max(1);
                continue;
            }
            let (v0, p0) = (verbs.len(), pts.len());
            let mut bounds = items[from].bounds;
            let (mut last, mut count) = (EMPTY, 0);
            // Letters of fonts that turn the other way would cancel out.
            let (mut over, mut turns) = (false, [false; 2]);
            'run: for item in &items[from..from + n] {
                let Shape::Glyphs { range, matrix } = item.shape else {
                    break;
                };
                let b = item.bounds;
                bounds = [
                    bounds[0].min(b[0]),
                    bounds[1].min(b[1]),
                    bounds[2].max(b[2]),
                    bounds[3].max(b[3]),
                ];
                let m = matrices[matrix as usize];
                for g in &glyphs[range[0] as usize..range[1] as usize] {
                    count += 1;
                    if count > LETTERS_MAX {
                        break 'run;
                    }
                    let area = g.outline.twice_area() * m.det();
                    if area == 0.0 {
                        continue;
                    }
                    turns[usize::from(area < 0.0)] = true;
                    let at = m.then(&Matrix::translate(g.x, g.y));
                    let here = at.bounds(g.outline.bounds());
                    over |= !is_empty(intersect(last, here));
                    last = here;
                    verbs.extend_from_slice(&g.outline.verbs);
                    pts.extend(g.outline.pts.iter().map(|p| at.apply(*p)));
                }
            }
            if !over || turns == [true; 2] || count > LETTERS_MAX {
                knocks |= over && turns == [true; 2];
                verbs.truncate(v0);
                pts.truncate(p0);
                from += n;
                continue;
            }
            matrices.push(Matrix::IDENTITY);
            let geom = Geom {
                verbs: [v0 as u32, verbs.len() as u32],
                pts: [p0 as u32, pts.len() as u32],
                matrix: matrices.len() as u32 - 1,
            };
            let shape = Shape::Fill {
                geom,
                even_odd: false,
                edges: OnceLock::new(),
            };
            let joined = Item {
                bounds,
                look,
                shape,
            };
            items.splice(from..from + n, [joined]);
            from += 1;
        }
        if self.batch.items.len() - first > TEXTS_MAX {
            return;
        }
        let items = &self.batch.items[first..];
        let looks = &self.batch.looks;
        let is_text = |i: &Item| matches!(i.shape, Shape::Glyphs { .. } | Shape::Fill { .. });
        if !items.iter().all(is_text) {
            return;
        }
        for (i, item) in items.iter().enumerate() {
            let b = item.bounds;
            // Their edges may share pixels when they only stand side by side.
            let meets = |o: &Item| {
                let (a, c) = (o.bounds, 2);
                o.look != item.look
                    && a[2].min(b[2]) - a[0].max(b[0]) > c
                    && a[3].min(b[3]) - a[1].max(b[1]) > c
            };
            knocks |= through(&looks[item.look as usize]) && items[..i].iter().any(meets);
        }
        if knocks {
            self.knock_out(first);
        }
    }

    // Puts the items from `first` on in a group in which each takes the place
    // of what the ones before left.
    fn knock_out(&mut self, first: usize) {
        let batch = &mut self.batch;
        let none = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let bounds = batch.items[first..].iter().fold(none, |a, i| {
            let b = i.bounds;
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
        let blends = |i: &Item| batch.looks[i.look as usize].blend != Blend::Normal;
        let sees_backdrop = batch.items[first..].iter().any(blends);
        let clip = batch.clip(&Clip {
            rect: bounds.map(f64::from),
            chain: None,
        });
        batch.looks.push(Look {
            paint: Paint::Solid(BLACK),
            alpha: 1.0,
            blend: Blend::Normal,
            clip,
            mask: None,
        });
        let push = Item {
            bounds,
            look: batch.looks.len() as u32 - 1,
            shape: Shape::Push(Box::new(Group {
                isolated: false,
                knockout: true,
                sees_backdrop,
            })),
        };
        batch.items.insert(first, push);
        // That one knew items by where they were.
        self.dust = ((0, 0), HashMap::new());
        self.pop_group(false);
    }

    fn show(&mut self, text: &[u8], res: &Res) {
        let Some(font) = self.state.font.take() else {
            return;
        };
        // A very long string is painted as it is read.
        for (i, part) in text.chunks(font.part_of(text)).enumerate() {
            if i > 0 {
                self.steps = CLOCK_STEPS;
                if self.out_of_time() {
                    break;
                }
                self.full();
            }
            self.show_in(&font, part, res);
        }
        self.state.font = Some(font);
    }

    // The state has no font until this returns.
    fn show_in(&mut self, font: &Arc<Font>, text: &[u8], res: &Res) {
        let s = &self.state;
        if s.mode == 0 && self.hidden == 0 && font.type3.is_none() {
            let glyph = Matrix([s.size * s.stretch, 0.0, 0.0, s.size, 0.0, s.rise]);
            let m = glyph.then(&self.tm).then(&s.ctm);
            if m.shrinks_below(TINY_TEXT)
                && let Some(grains) = font.grains(text)
            {
                self.grains(grains, &m);
                return;
            }
        }
        let mut chars = std::mem::take(&mut self.chars);
        font.decode(text, &mut chars);
        let s = &self.state;
        let (size, stretch, rise) = (s.size, s.stretch, s.rise);
        let (cs, ws, mode) = (s.char_space, s.word_space, s.mode);
        let glyph_matrix = Matrix([size * stretch, 0.0, 0.0, size, 0.0, rise]);
        let mut first = self.batch.glyphs.len();
        let mut bounds = EMPTY;
        if mode == 0 && font.type3.is_none() && self.hidden == 0 {
            let m = glyph_matrix.then(&self.tm).then(&self.state.ctm);
            if m.shrinks_below(TINY_TEXT) {
                self.tiny_text(font, &chars, &glyph_matrix);
                self.chars = chars;
                return;
            }
        }
        let fills = matches!(mode, 0 | 2 | 4 | 6);
        let strokes = matches!(mode, 1 | 2 | 5 | 6);
        for c in &chars {
            let mut at = glyph_matrix.then(&self.tm).then(&self.state.ctm);
            if font.vertical {
                at = Matrix::translate(-c.origin[0], -c.origin[1]).then(&at);
            }
            if let Some(t3) = &font.type3 {
                // By the standard no mode hides these glyphs; viewers hide
                // them all the same, and documents count on it.
                if self.hidden == 0 && mode != 3 {
                    // Its glyphs may show text without setting a font.
                    self.state.font = Some(font.clone());
                    self.type3(t3, c, &at, res);
                }
            } else if (self.hidden == 0 && mode != 3)
                && let Some(o) = font.outline(c.glyph)
                && at.is_finite()
            {
                if fills {
                    let r = at.bounds(o.bounds());
                    grow(&mut bounds, [r[0], r[1]]);
                    grow(&mut bounds, [r[2], r[3]]);
                    self.batch.glyphs.push(Glyph {
                        outline: o.clone(),
                        x: at.0[4],
                        y: at.0[5],
                    });
                }
                if strokes {
                    if fills {
                        // Each glyph is filled before it is stroked.
                        self.glyph_run(first, bounds, &at);
                        first = self.batch.glyphs.len();
                        bounds = EMPTY;
                    }
                    self.stroke_glyph(&o, &glyph_matrix, c, font.vertical);
                }
                if mode >= 4 {
                    self.text_clip.push((o, at));
                }
            }
            let mut extra = cs;
            if c.len == 1 && c.code == 32 {
                extra += ws;
            }
            let step = if font.vertical {
                Matrix::translate(0.0, c.vertical * size + extra)
            } else {
                Matrix::translate((c.width * size + extra) * stretch, 0.0)
            };
            self.tm = step.then(&self.tm);
        }
        // The glyphs of a Type 3 font may show text themselves.
        if fills && !strokes && font.type3.is_none() {
            let m = glyph_matrix.then(&self.tm).then(&self.state.ctm);
            self.glyph_run(first, bounds, &m);
        }
        self.chars = chars;
    }

    // Text of a one-byte font as points: `m` takes them to pixels.
    fn grains<'g>(
        &mut self,
        mut grains: impl Iterator<Item = (u8, &'g crate::font::Grain)>,
        m: &Matrix,
    ) {
        // Letters looked at together: the same is worked out for each.
        const TOGETHER: usize = 16;
        let s = &self.state;
        let (cs, ws) = (s.char_space, s.word_space);
        let det = m.det().abs();
        // What a letter and the space after it add to the way done, for a
        // width of 1.
        let letter = s.size * s.stretch;
        let space = [cs * s.stretch, (cs + ws) * s.stretch];
        let line = self.tm.then(&s.ctm);
        let first = self.batch.dots.len();
        let (mut done, mut bounds) = (0.0, EMPTY);
        // The cell being filled, and what it holds.
        let mut cell = [f64::NAN; 2];
        let mut ink = 0.0;
        let dots = &mut self.batch.dots;
        let mut put = |cell: [f64; 2], ink: f64| {
            if ink > 0.0 && cell[0].abs() < 1e8 && cell[1].abs() < 1e8 {
                grow(&mut bounds, cell);
                grow(&mut bounds, cell.map(|v| v + 1.0));
                dots.push(Speck {
                    x: cell[0] as i32,
                    y: cell[1] as i32,
                    share: (ink * det) as f32,
                });
            }
        };
        loop {
            let mut at = [[0.0; TOGETHER]; 3];
            let mut inks = [0.0; TOGETHER];
            let mut n = 0;
            for (i, (b, g)) in (0..TOGETHER).zip(&mut grains) {
                at[0][i] = g.dot.at[0];
                at[1][i] = g.dot.at[1];
                at[2][i] = done;
                inks[i] = g.dot.area;
                done += g.width * letter + space[usize::from(b == b' ')];
                n = i + 1;
            }
            let cells = [0, 1].map(|k| {
                let mut cells = [0.0; TOGETHER];
                for (i, c) in cells.iter_mut().enumerate() {
                    let p = m.0[k] * at[0][i] + m.0[2 + k] * at[1][i] + m.0[4 + k];
                    *c = (p + at[2][i] * line.0[k]).floor();
                }
                cells
            });
            for i in 0..n {
                let to = [cells[0][i], cells[1][i]];
                if to != cell && inks[i] > 0.0 {
                    put(cell, ink);
                    (cell, ink) = (to, 0.0);
                }
                ink += inks[i];
            }
            if n < TOGETHER {
                break;
            }
        }
        put(cell, ink);
        self.tm = Matrix::translate(done, 0.0).then(&self.tm);
        self.dots_from(first, bounds);
    }

    // Shows text too small to read by the ink of its letters.
    fn tiny_text(&mut self, font: &Font, chars: &[Char], glyph: &Matrix) {
        let s = &self.state;
        let (size, stretch) = (s.size, s.stretch);
        let (cs, ws) = (s.char_space, s.word_space);
        let mut at = glyph.then(&self.tm).then(&s.ctm);
        let det = at.det().abs();
        // Steps along the line, in pixels.
        let line = self.tm.then(&s.ctm);
        let first = self.batch.dots.len();
        let (mut done, mut bounds) = (0.0, EMPTY);
        let mut last = [i32::MIN; 2];
        for c in chars {
            if let Some(d) = font.dot(c.glyph) {
                let p = at.apply([d.at[0] - c.origin[0], d.at[1] - c.origin[1]]);
                if p[0].abs() < 1e8 && p[1].abs() < 1e8 {
                    let cell = p.map(|v| v.floor() as i32);
                    let ink = (d.area * det) as f32;
                    if cell == last {
                        if let Some(d) = self.batch.dots.last_mut() {
                            d.share += ink;
                        }
                    } else {
                        grow(&mut bounds, cell.map(f64::from));
                        grow(&mut bounds, cell.map(|v| f64::from(v) + 1.0));
                        self.batch.dots.push(Speck {
                            x: cell[0],
                            y: cell[1],
                            share: ink,
                        });
                        last = cell;
                    }
                }
            }
            let mut extra = cs;
            if c.len == 1 && c.code == 32 {
                extra += ws;
            }
            let step = if font.vertical {
                [0.0, c.vertical * size + extra]
            } else {
                [(c.width * size + extra) * stretch, 0.0]
            };
            done += step[0] + step[1];
            at.0[4] += step[0] * line.0[0] + step[1] * line.0[2];
            at.0[5] += step[0] * line.0[1] + step[1] * line.0[3];
        }
        let step = if font.vertical {
            [0.0, done]
        } else {
            [done, 0.0]
        };
        self.tm = Matrix::translate(step[0], step[1]).then(&self.tm);
        self.dots_from(first, bounds);
    }

    // Makes an item of the points from `first` on.
    fn dots_from(&mut self, first: usize, bounds: [f64; 4]) {
        let end = self.batch.dots.len();
        if first == end {
            return;
        }
        if let Some(b) = self.seen(bounds)
            && let Some(look) = self.look(false)
        {
            // Labels often follow each other in one color.
            if let Some(Item {
                bounds,
                look: l,
                shape: Shape::Dots(range),
            }) = self.batch.items.last_mut()
                && *l == look
                && range[1] as usize == first
            {
                let all = [
                    b[0].min(bounds[0]),
                    b[1].min(bounds[1]),
                    b[2].max(bounds[2]),
                    b[3].max(bounds[3]),
                ];
                if all[3] - all[1] <= BAND_ROWS / 2 {
                    *bounds = all;
                    range[1] = end as u32;
                    return;
                }
            }
            self.item(b, look, Shape::Dots([first as u32, end as u32]));
        } else {
            self.batch.dots.truncate(first);
        }
    }

    // Paints the glyphs added since `first`.
    fn glyph_run(&mut self, first: usize, bounds: [f64; 4], m: &Matrix) {
        let last = self.batch.glyphs.len();
        if first == last {
            return;
        }
        let Some(b) = self.seen(bounds) else {
            self.batch.glyphs.truncate(first);
            return;
        };
        let Some(look) = self.look(false) else {
            return;
        };
        let matrix = self.matrix(Matrix([m.0[0], m.0[1], m.0[2], m.0[3], 0.0, 0.0]));
        self.item(
            b,
            look,
            Shape::Glyphs {
                range: [first as u32, last as u32],
                matrix,
            },
        );
    }

    fn stroke_glyph(&mut self, o: &Path, glyph: &Matrix, c: &Char, vertical: bool) {
        // Into user space, where the pen is.
        let mut m = glyph.then(&self.tm);
        if vertical {
            m = Matrix::translate(-c.origin[0], -c.origin[1]).then(&m);
        }
        let mut p = o.clone();
        p.transform(&m);
        let b = p.bounds();
        let old = std::mem::replace(&mut self.trace.path, p);
        let old_box = std::mem::replace(&mut self.trace.bounds, b);
        self.stroke_path();
        self.trace.path = old;
        self.trace.bounds = old_box;
    }

    fn type3(&mut self, t3: &crate::font::Type3, c: &Char, at: &Matrix, res: &Res) {
        let Some(Some(proc)) = t3.procs.get(c.glyph as usize) else {
            return;
        };
        // A glyph that shows itself is no part of itself, like a form.
        let id = Arc::as_ptr(proc) as usize;
        if self.depth >= NESTING_DEPTH_MAX || self.shared.forms.contains(&id) {
            return;
        }
        let keep = self.state.clone();
        let (tm, tlm) = (self.tm, self.tlm);
        let old_path = std::mem::take(&mut self.trace.path);
        let old_box = std::mem::replace(&mut self.trace.bounds, EMPTY);
        let marks = std::mem::take(&mut self.marks);
        let hidden = self.hidden;
        self.state.ctm = t3.matrix.then(at);
        let back = self.back.take();
        self.state.touch();
        if self.state.ctm.is_finite() {
            let data = self.content(proc);
            let uncolored = self.uncolored;
            self.depth += 1;
            self.shared.forms.push(id);
            let own = t3.resources.dict().cloned();
            self.run(&data, if own.is_some() { &own } else { res });
            self.shared.forms.pop();
            self.depth -= 1;
            self.uncolored = uncolored;
        }
        self.back = back;
        self.state = keep;
        self.tm = tm;
        self.tlm = tlm;
        self.trace.path = old_path;
        self.trace.bounds = old_box;
        self.marks = marks;
        self.hidden = hidden;
    }

    // ------------------------------------------------------ annotations

    /// Paints the appearance of an annotation.
    pub(crate) fn annotation(&mut self, a: &Arc<Dict>) {
        let doc = self.doc.clone();
        let flags = doc.int(a, b"F").unwrap_or(0);
        // Hidden, or not meant for the screen.
        if flags & (2 | 32) != 0 || doc.get(a, b"Subtype").name() == Some(b"Popup") {
            return;
        }
        if let Some(oc) = a.raw(b"OC")
            && !self.layers.shown(&doc, oc)
        {
            return;
        }
        let ap = doc.get(a, b"AP");
        let Some(ap) = ap.dict() else {
            return;
        };
        let form = match doc.get(ap, b"N") {
            Obj::Stream(s) => s,
            Obj::Dict(d) => {
                let state = doc.get(a, b"AS");
                match state.name().map(|n| doc.get(&d, n)) {
                    Some(Obj::Stream(s)) => s,
                    _ => return,
                }
            }
            _ => return,
        };
        if let Some(oc) = form.dict.raw(b"OC")
            && !self.layers.shown(&doc, oc)
        {
            return;
        }
        let Some(r) = doc.nums(&doc.get(a, b"Rect"), 4).filter(|v| v.len() == 4) else {
            return;
        };
        let r = [
            r[0].min(r[2]),
            r[1].min(r[3]),
            r[0].max(r[2]),
            r[1].max(r[3]),
        ];
        let bbox = doc
            .nums(&doc.get(&form.dict, b"BBox"), 4)
            .filter(|v| v.len() == 4)
            .map_or([0.0, 0.0, r[2] - r[0], r[3] - r[1]], |v| {
                [v[0], v[1], v[2], v[3]]
            });
        let m = doc
            .nums(&doc.get(&form.dict, b"Matrix"), 6)
            .and_then(|v| Matrix::from_slice(&v))
            .unwrap_or(Matrix::IDENTITY);
        let t = m.bounds(bbox);
        let k = |lo: usize| {
            let (from, to) = (t[lo + 2] - t[lo], r[lo + 2] - r[lo]);
            if from > 0.0 { to / from } else { 1.0 }
        };
        let (sx, sy) = (k(0), k(1));
        let fit = Matrix([sx, 0.0, 0.0, sy, r[0] - t[0] * sx, r[1] - t[1] * sy]);
        let keep = self.state.clone();
        self.state.ctm = fit.then(&self.state.ctm);
        // PDF 2.0: the appearance is painted as a group with this mode.
        let blend = doc.get(a, b"BM").name().and_then(blend_mode);
        self.state.blend = blend.unwrap_or_default();
        self.back = None;
        self.state.touch();
        self.form(&form, &None, self.state.blend != Blend::Normal);
        self.state = keep;
    }
}

/// How long the data of an inline image is, and where the content goes on.
fn inline_length(doc: &Document, d: &Dict, rest: &[u8], res: Option<&Dict>) -> (usize, usize) {
    let after = |from: usize| {
        // Past the closing keyword, if it is near.
        let mut p = from;
        while rest.get(p).is_some_and(|b| crate::lex::is_space(*b)) {
            p += 1;
        }
        if rest[p.min(rest.len())..].starts_with(b"EI") {
            Some(p + 2)
        } else {
            None
        }
    };
    let filter = doc.get2(d, b"Filter", b"F");
    let first = match &filter {
        Obj::Arr(a) => a.first().cloned().unwrap_or_default(),
        v => v.clone(),
    };
    if first.name().is_none() {
        // Without filters the size follows from the dictionary.
        let int = |a: &[u8], b: &[u8]| doc.get2(d, a, b).int().unwrap_or(0).max(0) as usize;
        let stencil = matches!(doc.get2(d, b"ImageMask", b"IM"), Obj::Bool(true));
        let comps = if stencil {
            1
        } else {
            Space::load_short(doc, &doc.get2(d, b"ColorSpace", b"CS"), res, 0)
                .map_or(1, |s| s.comps())
        };
        let bpc = if stencil {
            1
        } else {
            int(b"BitsPerComponent", b"BPC").max(1)
        };
        let row = int(b"Width", b"W")
            .saturating_mul(comps)
            .saturating_mul(bpc)
            .div_ceil(8);
        let n = row.saturating_mul(int(b"Height", b"H"));
        if n <= rest.len()
            && let Some(end) = after(n)
        {
            return (n, end);
        }
    }
    // The data says itself where it ends.
    let parms = match doc.get2(d, b"DecodeParms", b"DP") {
        Obj::Arr(a) => a.first().map_or(Obj::Null, |o| doc.resolve(o)),
        o => o,
    };
    if let Some(name) = first.name()
        && let Some(n) = filter::coded_length(doc, name, parms.dict(), rest)
    {
        // Behind Flate data comes a checksum, or nothing.
        let sum = matches!(name, b"FlateDecode" | b"Fl").then_some(n + 4);
        for n in sum.into_iter().chain([n]) {
            if n <= rest.len()
                && let Some(end) = after(n)
            {
                return (n, end);
            }
        }
    }
    let closer: Option<&[u8]> = match first.name() {
        Some(b"ASCII85Decode" | b"A85") => Some(b"~>"),
        Some(b"ASCIIHexDecode" | b"AHx") => Some(b">"),
        _ => None,
    };
    if let Some(c) = closer
        && let Some(at) = crate::doc::find(rest, c, 0)
        && let Some(end) = after(at + c.len())
    {
        return (at + c.len(), end);
    }
    // Look for the keyword on its own, followed by something that reads as
    // content rather than data.
    let int = |a: &[u8], b: &[u8]| doc.get2(d, a, b).int().unwrap_or(0).max(0) as usize;
    let size = [int(b"Width", b"W"), int(b"Height", b"H")];
    let fax = matches!(first.name(), Some(b"CCITTFaxDecode" | b"CCF"))
        && size.iter().all(|v| (1..=1 << 16).contains(v));
    let (mut from, mut found) = (0, None);
    let mut tries = 0;
    while let Some(p) = crate::doc::find(rest, b"EI", from) {
        from = p + 1;
        let before = p == 0 || crate::lex::is_space(rest[p - 1]);
        let behind = rest.get(p + 2).is_none_or(|b| !is_regular(*b));
        if !before || !behind {
            continue;
        }
        let next = &rest[p + 2..rest.len().min(p + 2 + 24)];
        if next
            .iter()
            .all(|b| matches!(b, 9 | 10 | 12 | 13 | 32..=126 | 0))
        {
            let at = (p.saturating_sub(usize::from(p > 0)), p + 2);
            // Fax data can hold the keyword too, but then rows are missing.
            if !fax || image::fax(doc, &rest[..at.0], parms.dict(), size, true).is_some() {
                return at;
            }
            found = found.or(Some(at));
            tries += 1;
            if tries == FAX_TRIES_MAX {
                break;
            }
        }
    }
    found.unwrap_or((rest.len(), rest.len()))
}

//! Large page contents, decoded and read by several threads at once.
//!
//! The decoded contents are cut into pieces after operators. That a piece
//! starts between two operators is a guess: whoever runs the pieces in order
//! checks it, because the piece before says where it really ended.
//!
//! Pieces that can be run apart come back as errands: any thread runs them,
//! and what they paint is handed out in the order they were given.
use crate::ahead::Plan;
use crate::doc::Document;
use crate::filter;
use crate::interp::{Drawn, Errand};
use crate::lex::{is_regular, is_space};
use crate::obj::Stream;
use crate::sync::lock;
use crate::tape::{End, Tape};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// Bytes in a piece, but for the last operator. Tests want many pieces.
const PIECE_BYTES: usize = if cfg!(test) { 3 << 10 } else { 192 << 10 };
/// How far back from there to look for the end of an operator.
const CUT_BYTES: usize = 4096;
/// Pieces of one stream that may wait to be run.
const PIECES_MAX: usize = 96;
/// Errands that may wait to be run, or for the ones before them.
const ERRANDS_MAX: usize = 32;
/// Streams decoded at the same time.
const STREAMS_AHEAD: usize = 4;

/// Bytes of contents that lie in a larger buffer.
#[derive(Debug, Default)]
pub(crate) struct Chunk {
    buffer: Vec<u8>,
    within: Range<usize>,
}

impl Chunk {
    fn new(buffer: Vec<u8>) -> Self {
        let within = 0..buffer.len();
        Self { buffer, within }
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.buffer[self.within.clone()]
    }
}

/// Contents in pieces: the bytes, what was read from them, and why reading
/// stopped.
#[derive(Debug)]
pub(crate) struct Piece {
    pub(crate) data: Chunk,
    pub(crate) tape: Tape,
    pub(crate) end: End,
    pub(crate) plan: Option<Plan>,
}

/// What comes next for the one who runs the contents.
pub(crate) enum Next {
    Piece(Box<Piece>),
    /// What the first errand painted that has not been handed out.
    Drawn(Drawn),
    Nothing,
}

enum Slot {
    Raw(Chunk),
    // A thread is reading it.
    Taken,
    Read(Box<Piece>),
}

#[derive(Default)]
struct Queue {
    slots: VecDeque<Slot>,
    // How many slots are gone, and how many were ever read or taken.
    gone: usize,
    taken: usize,
    complete: bool,
}

struct State {
    // The streams not yet run to their end.
    streams: VecDeque<Queue>,
    // How many streams were.
    done: usize,
    // Errands to run, and what was painted: `None` until it is. The number
    // of an errand counts from the first one ever.
    errands: VecDeque<(usize, Errand)>,
    drawn: VecDeque<Option<Drawn>>,
    drawn_gone: usize,
    // Buffers to use again.
    bytes: Vec<Vec<u8>>,
    tapes: Vec<Tape>,
    // Nobody runs the pieces any more.
    closed: bool,
}

pub(crate) struct Feed {
    streams: Vec<Arc<Stream>>,
    // Whether pieces may be run apart.
    apart: bool,
    next_stream: AtomicUsize,
    state: Mutex<State>,
    // For those who read pieces, who decode, and who runs them.
    raw: Condvar,
    room: Condvar,
    read: Condvar,
}

fn wait<'a, T>(c: &Condvar, g: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    c.wait(g).unwrap_or_else(PoisonError::into_inner)
}

/// Lets the threads of a feed go home.
pub(crate) struct Closer<'a>(pub(crate) &'a Feed);

impl Drop for Closer<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).closed = true;
        self.0.raw.notify_all();
        self.0.room.notify_all();
        self.0.read.notify_all();
    }
}

impl Feed {
    pub(crate) fn new(streams: Vec<Arc<Stream>>, apart: bool) -> Self {
        let queues = streams.iter().map(|_| Queue::default()).collect();
        Self {
            streams,
            apart,
            next_stream: AtomicUsize::new(0),
            state: Mutex::new(State {
                streams: queues,
                done: 0,
                errands: VecDeque::new(),
                drawn: VecDeque::new(),
                drawn_gone: 0,
                bytes: Vec::new(),
                tapes: Vec::new(),
                closed: false,
            }),
            raw: Condvar::new(),
            room: Condvar::new(),
            read: Condvar::new(),
        }
    }

    /// Threads worth having for decoding.
    pub(crate) fn decoders(&self) -> usize {
        self.streams.len().min(STREAMS_AHEAD)
    }

    /// Decodes streams until there are no more, each on up to `threads`
    /// threads if it is large.
    pub(crate) fn decode(&self, doc: &Document, max: usize, threads: usize) {
        loop {
            let i = self.next_stream.fetch_add(1, Ordering::Relaxed);
            let Some(s) = self.streams.get(i) else {
                return;
            };
            let mut pieces = Pieces {
                feed: self,
                stream: i,
                rest: Vec::new(),
                count: 0,
            };
            let done = filter::decode_buffers(doc, s, max, threads, &mut pieces);
            let Pieces {
                mut rest, count, ..
            } = pieces;
            // What came before the damage is the same however it is decoded.
            let mut skip = if done { usize::MAX } else { count };
            let mut slowly = |bytes: &[u8]| {
                let known = skip.min(bytes.len());
                skip -= known;
                for part in bytes[known..].chunks(PIECE_BYTES / 4) {
                    rest.extend_from_slice(part);
                    if rest.len() >= PIECE_BYTES
                        && let Some(at) = cut(&rest)
                    {
                        let mut new = self.buffer();
                        new.clear();
                        new.extend_from_slice(&rest[at..]);
                        rest.truncate(at);
                        self.push(i, Chunk::new(std::mem::replace(&mut rest, new)));
                    }
                }
            };
            if !done {
                filter::decode_parts(doc, s, max, &mut slowly);
            }
            // The streams of a page are joined by white space.
            rest.push(b'\n');
            self.push(i, Chunk::new(rest));
            let mut state = lock(&self.state);
            if let Some(q) = i
                .checked_sub(state.done)
                .and_then(|i| state.streams.get_mut(i))
            {
                q.complete = true;
            }
            drop(state);
            self.read.notify_all();
        }
    }

    fn buffer(&self) -> Vec<u8> {
        lock(&self.state).bytes.pop().unwrap_or_default()
    }

    fn push(&self, stream: usize, data: Chunk) {
        let mut state = lock(&self.state);
        while !state.closed
            && stream
                .checked_sub(state.done)
                .and_then(|i| state.streams.get(i))
                .is_some_and(|q| q.slots.len() >= PIECES_MAX)
        {
            state = wait(&self.room, state);
        }
        if state.closed {
            return;
        }
        if let Some(q) = stream
            .checked_sub(state.done)
            .and_then(|i| state.streams.get_mut(i))
        {
            q.slots.push_back(Slot::Raw(data));
        }
        drop(state);
        self.raw.notify_one();
        self.read.notify_all();
    }

    // Takes the first piece nobody has read: its stream, its number and what
    // it holds.
    fn take(state: &mut State) -> Option<(usize, usize, Chunk, Tape)> {
        for (i, q) in state.streams.iter_mut().enumerate() {
            let number = q.taken.max(q.gone);
            if let Some(slot) = q.slots.get_mut(number - q.gone)
                && let Slot::Raw(data) = slot
            {
                let data = std::mem::take(data);
                *slot = Slot::Taken;
                q.taken = number + 1;
                let tape = state.tapes.pop().unwrap_or_default();
                return Some((state.done + i, number, data, tape));
            }
        }
        None
    }

    // Runs an errand or reads a piece, if there is anything to do.
    fn work<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        run: &mut dyn FnMut(Errand) -> Drawn,
    ) -> (MutexGuard<'a, State>, bool) {
        if let Some((number, errand)) = state.errands.pop_front() {
            drop(state);
            let mut drawn = run(errand);
            if let Some(piece) = drawn.piece.take() {
                self.give_back(piece);
            }
            let mut state = lock(&self.state);
            let at = number - state.drawn_gone;
            state.drawn[at] = Some(drawn);
            self.read.notify_all();
            return (state, true);
        }
        let Some((stream, number, data, mut tape)) = Self::take(&mut state) else {
            return (state, false);
        };
        drop(state);
        tape.clear();
        let end = tape.read(data.bytes(), 0, usize::MAX, false);
        let plan = if self.apart && end == End::Done {
            Plan::of(&tape)
        } else {
            None
        };
        let piece = Box::new(Piece {
            data,
            tape,
            end,
            plan,
        });
        let mut state = lock(&self.state);
        if let Some(q) = stream
            .checked_sub(state.done)
            .and_then(|i| state.streams.get_mut(i))
            && let Some(slot) = number.checked_sub(q.gone).and_then(|i| q.slots.get_mut(i))
        {
            *slot = Slot::Read(piece);
        }
        self.read.notify_all();
        (state, true)
    }

    /// Reads pieces and runs errands until there are no more.
    pub(crate) fn serve(&self, run: &mut dyn FnMut(Errand) -> Drawn) {
        let mut state = lock(&self.state);
        while !state.closed {
            let (s, worked) = self.work(state, run);
            state = if worked { s } else { wait(&self.raw, s) };
        }
    }

    /// Has a piece run by any thread.
    pub(crate) fn send(&self, errand: Errand) {
        let mut state = lock(&self.state);
        let number = state.drawn_gone + state.drawn.len();
        state.drawn.push_back(None);
        state.errands.push_back((number, errand));
        drop(state);
        self.raw.notify_one();
    }

    /// The next piece to run, in order, or what an errand painted. With
    /// `finish`, no more pieces until all errands are done. Helps the others
    /// while it has to wait.
    pub(crate) fn next(&self, finish: bool, run: &mut dyn FnMut(Errand) -> Drawn) -> Next {
        let mut state = lock(&self.state);
        loop {
            if let Some(Some(_)) = state.drawn.front() {
                state.drawn_gone += 1;
                if let Some(Some(drawn)) = state.drawn.pop_front() {
                    return Next::Drawn(drawn);
                }
            }
            let waiting = state.drawn.len();
            if finish {
                if waiting == 0 {
                    return Next::Nothing;
                }
            } else if let Some(q) = state.streams.front_mut() {
                if waiting < ERRANDS_MAX && matches!(q.slots.front(), Some(Slot::Read(_))) {
                    let slot = q.slots.pop_front();
                    q.gone += 1;
                    drop(state);
                    self.room.notify_all();
                    return match slot {
                        Some(Slot::Read(p)) => Next::Piece(p),
                        _ => Next::Nothing,
                    };
                }
                if q.slots.is_empty() && q.complete {
                    state.streams.pop_front();
                    state.done += 1;
                    continue;
                }
            } else if waiting == 0 {
                return Next::Nothing;
            }
            let (s, worked) = self.work(state, run);
            state = if worked { s } else { wait(&self.read, s) };
        }
    }

    /// Adds the bytes of the next pieces, up to `count`; `false` when there
    /// are none. All errands must be done.
    pub(crate) fn join(&self, data: &mut Cow<'_, [u8]>, count: usize) -> bool {
        for i in 0..count {
            // Without errands there is none to run.
            let Next::Piece(p) = self.next(false, &mut |_| Drawn::default()) else {
                return i > 0;
            };
            data.to_mut().extend_from_slice(p.data.bytes());
            self.give_back(p);
        }
        true
    }

    /// Takes a piece's buffers to use them again.
    pub(crate) fn give_back(&self, piece: Box<Piece>) {
        let Piece { data, tape, .. } = *piece;
        let mut state = lock(&self.state);
        state.bytes.push(data.buffer);
        state.tapes.push(tape);
    }
}

/// Cuts what is decoded of a stream into pieces, in the buffers it comes in.
struct Pieces<'a> {
    feed: &'a Feed,
    stream: usize,
    // What follows the last piece: the next buffer begins with it.
    rest: Vec<u8>,
    // Bytes that came.
    count: usize,
}

impl pdfc_flate::Buffers for Pieces<'_> {
    fn fresh(&mut self) -> Vec<u8> {
        self.feed.buffer()
    }

    fn full(&mut self, buffer: Vec<u8>, new: Range<usize>) {
        self.count += new.len();
        let from = new.start - self.rest.len();
        let to = cut(&buffer[from..new.end]).map_or(new.end, |at| from + at);
        self.rest.clear();
        self.rest.extend_from_slice(&buffer[to..new.end]);
        let within = from..to;
        self.feed.push(self.stream, Chunk { buffer, within });
    }
}

// Where to cut before the end: after an operator and the white space
// behind it.
fn cut(data: &[u8]) -> Option<usize> {
    let low = data.len().saturating_sub(CUT_BYTES).max(1);
    let mut fallback = None;
    let mut at = data.len();
    while at > low {
        at -= 1;
        if !is_space(data[at]) || is_space(data[at - 1]) {
            continue;
        }
        fallback = fallback.or(Some(at + 1));
        let mut from = at;
        while from > low && is_regular(data[from - 1]) {
            from -= 1;
        }
        let word = &data[from..at];
        let letters = word.iter().all(|b| b.is_ascii_alphabetic() || *b == b'*');
        if (1..=3).contains(&word.len()) && letters && is_space(data[from - 1]) {
            return Some(at + 1);
        }
    }
    fallback
}

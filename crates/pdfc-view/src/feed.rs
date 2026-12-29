//! Large page contents, decoded and read by several threads at once.
//!
//! The decoded contents are cut into pieces after operators. That a piece
//! starts between two operators is a guess: whoever runs the pieces in order
//! checks it, because the piece before says where it really ended.
use crate::doc::Document;
use crate::filter;
use crate::lex::{is_regular, is_space};
use crate::obj::Stream;
use crate::sync::lock;
use crate::tape::{End, Tape};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// Bytes in a piece, but for the last operator.
const PIECE_BYTES: usize = 192 << 10;
/// How far back from there to look for the end of an operator.
const CUT_BYTES: usize = 4096;
/// Pieces of one stream that may wait to be run.
const PIECES_MAX: usize = 96;
/// Streams decoded at the same time.
const STREAMS_AHEAD: usize = 4;

/// Contents in pieces: the bytes, what was read from them, and why reading
/// stopped.
#[derive(Debug)]
pub(crate) struct Piece {
    pub(crate) data: Vec<u8>,
    pub(crate) tape: Tape,
    pub(crate) end: End,
}

enum Slot {
    Raw(Vec<u8>),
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
    // Buffers to use again.
    bytes: Vec<Vec<u8>>,
    tapes: Vec<Tape>,
    // Nobody runs the pieces any more.
    closed: bool,
}

pub(crate) struct Feed {
    streams: Vec<Arc<Stream>>,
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
    pub(crate) fn new(streams: Vec<Arc<Stream>>) -> Self {
        let queues = streams.iter().map(|_| Queue::default()).collect();
        Self {
            streams,
            next_stream: AtomicUsize::new(0),
            state: Mutex::new(State {
                streams: queues,
                done: 0,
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

    /// Decodes streams until there are no more.
    pub(crate) fn decode(&self, doc: &Document, max: usize) {
        loop {
            let i = self.next_stream.fetch_add(1, Ordering::Relaxed);
            let Some(s) = self.streams.get(i) else {
                return;
            };
            let mut rest: Vec<u8> = Vec::new();
            filter::decode_parts(doc, s, max, &mut |bytes: &[u8]| {
                for part in bytes.chunks(PIECE_BYTES / 4) {
                    rest.extend_from_slice(part);
                    if rest.len() >= PIECE_BYTES
                        && let Some(at) = cut(&rest)
                    {
                        let mut new = self.buffer();
                        new.extend_from_slice(&rest[at..]);
                        rest.truncate(at);
                        self.push(i, std::mem::replace(&mut rest, new));
                    }
                }
            });
            // The streams of a page are joined by white space.
            rest.push(b'\n');
            self.push(i, rest);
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

    fn push(&self, stream: usize, data: Vec<u8>) {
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
    fn take(state: &mut State) -> Option<(usize, usize, Vec<u8>, Tape)> {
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

    // Reads one piece, if there is one to read.
    fn work<'a>(&'a self, mut state: MutexGuard<'a, State>) -> (MutexGuard<'a, State>, bool) {
        let Some((stream, number, data, mut tape)) = Self::take(&mut state) else {
            return (state, false);
        };
        drop(state);
        tape.clear();
        let end = tape.read(&data, 0, usize::MAX, false);
        let piece = Box::new(Piece { data, tape, end });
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

    /// Reads pieces until there are no more.
    pub(crate) fn serve(&self) {
        let mut state = lock(&self.state);
        while !state.closed {
            let (s, worked) = self.work(state);
            state = if worked { s } else { wait(&self.raw, s) };
        }
    }

    /// The next piece to run, in order. Helps reading while it has to wait.
    pub(crate) fn next(&self) -> Option<Box<Piece>> {
        let mut state = lock(&self.state);
        loop {
            let q = state.streams.front_mut()?;
            if matches!(q.slots.front(), Some(Slot::Read(_))) {
                let slot = q.slots.pop_front();
                q.gone += 1;
                drop(state);
                self.room.notify_all();
                return match slot {
                    Some(Slot::Read(p)) => Some(p),
                    _ => None,
                };
            }
            if q.slots.is_empty() && q.complete {
                state.streams.pop_front();
                state.done += 1;
                continue;
            }
            let (s, worked) = self.work(state);
            state = if worked { s } else { wait(&self.read, s) };
        }
    }

    /// Adds the bytes of the next pieces, up to `count`; `false` when there
    /// are none.
    pub(crate) fn join(&self, data: &mut Cow<'_, [u8]>, count: usize) -> bool {
        for i in 0..count {
            let Some(p) = self.next() else {
                return i > 0;
            };
            data.to_mut().extend_from_slice(&p.data);
            self.give_back(p);
        }
        true
    }

    /// Takes a piece's buffers to use them again.
    pub(crate) fn give_back(&self, piece: Box<Piece>) {
        let Piece { mut data, tape, .. } = *piece;
        data.clear();
        let mut state = lock(&self.state);
        state.bytes.push(data);
        state.tapes.push(tape);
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

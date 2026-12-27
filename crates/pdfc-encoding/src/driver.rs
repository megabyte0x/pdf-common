//! The Standard's "process a queue" loop for one decoder handler, used for
//! state carried between calls and for error recovery. Each decoder also has
//! a fast path for the common byte patterns; this loop handles the rest
//! exactly as the Standard's handler algorithms do, including restoring
//! bytes to the input queue.

use crate::sink::Sink;

/// Result of one handler step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Output (if any) was written; read the next byte.
    Continue,
    /// A decoding error: the driver writes U+FFFD.
    Error,
    /// End of queue reached with no pending state.
    Finished,
}

/// Bytes a handler step restores to the front of the input queue, in order.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Restore {
    bytes: [u8; RESTORE_BYTES_MAX],
    len: usize,
}

/// Most bytes one step can restore (gb18030 restores three).
const RESTORE_BYTES_MAX: usize = 3;
/// Capacity of the replay stack: one restore on top of a partly replayed one.
const REPLAY_BYTES_MAX: usize = 2 * RESTORE_BYTES_MAX;

impl Restore {
    /// Restores `bytes` (in queue order) to the front of the input.
    pub(crate) fn set(&mut self, bytes: &[u8]) {
        assert!(bytes.len() <= RESTORE_BYTES_MAX && self.len == 0);
        self.bytes[..bytes.len()].copy_from_slice(bytes);
        self.len = bytes.len();
    }
}

/// A decoder's handler algorithm: consumes one byte (or end of queue).
pub(crate) trait Handler {
    /// Runs the handler on `byte` (`None` is end of queue), writing any
    /// code points to `out`.
    fn step<S: Sink>(&mut self, byte: Option<u8>, out: &mut S, restore: &mut Restore) -> Step;
    /// Whether the handler holds no state, so the fast path may resume.
    fn is_idle(&self) -> bool;
}

/// Bytes restored and waiting to be read again, top of stack first.
struct Replay {
    stack: [u8; REPLAY_BYTES_MAX],
    len: usize,
}

impl Replay {
    fn new() -> Self {
        Self {
            stack: [0; REPLAY_BYTES_MAX],
            len: 0,
        }
    }

    fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.stack[self.len])
    }

    fn push_front(&mut self, restore: &Restore) {
        assert!(self.len + restore.len <= REPLAY_BYTES_MAX);
        for &byte in restore.bytes[..restore.len].iter().rev() {
            self.stack[self.len] = byte;
            self.len += 1;
        }
    }
}

/// Feeds `src[pos..]` to `handler` byte by byte: at least one byte (when
/// any is left), then, with `stop_when_idle`, until the handler is idle with
/// nothing left to replay, so that a fast path can take over. Returns the position reached (all of
/// `src` when it ran out) and whether an error occurred.
pub(crate) fn drive<H: Handler, S: Sink>(
    handler: &mut H,
    src: &[u8],
    mut pos: usize,
    out: &mut S,
    stop_when_idle: bool,
) -> (usize, bool) {
    assert!(pos <= src.len());
    let mut errors = false;
    let mut replay = Replay::new();
    // Every pass reads one byte from `replay` or `src`. A restore puts back
    // at most the bytes just read and leaves the handler idle or with
    // strictly fewer held bytes, so this terminates; the bound is a guard.
    let steps_max = 4 * (src.len() - pos) + 4 * REPLAY_BYTES_MAX + 4;
    for step in 0..steps_max {
        if stop_when_idle && step > 0 && replay.len == 0 && handler.is_idle() {
            return (pos, errors);
        }
        let byte = if let Some(byte) = replay.pop() {
            byte
        } else if pos < src.len() {
            pos += 1;
            src[pos - 1]
        } else {
            return (pos, errors);
        };
        let mut restore = Restore::default();
        if handler.step(Some(byte), out, &mut restore) == Step::Error {
            out.push_replacement();
            errors = true;
        }
        replay.push_front(&restore);
    }
    debug_assert!(false, "decoder handler made no progress");
    (pos, errors)
}

/// Finishes a sequence left open by the previous call: runs the handler
/// until it is idle, or does nothing when it already is.
pub(crate) fn resume<H: Handler, S: Sink>(
    handler: &mut H,
    src: &[u8],
    out: &mut S,
) -> (usize, bool) {
    if handler.is_idle() {
        return (0, false);
    }
    drive(handler, src, 0, out, true)
}

/// Feeds end of queue to `handler` until it reports finished; returns
/// whether an error occurred. Bytes restored at end of queue are replayed
/// before end of queue is fed again.
pub(crate) fn finish<H: Handler, S: Sink>(handler: &mut H, out: &mut S) -> bool {
    let mut errors = false;
    let mut replay = Replay::new();
    for _ in 0..4 * REPLAY_BYTES_MAX + 8 {
        let byte = replay.pop();
        let mut restore = Restore::default();
        match handler.step(byte, out, &mut restore) {
            Step::Finished if replay.len == 0 && restore.len == 0 => return errors,
            Step::Error => {
                out.push_replacement();
                errors = true;
            }
            Step::Continue | Step::Finished => {}
        }
        replay.push_front(&restore);
    }
    debug_assert!(false, "decoder handler did not finish");
    errors
}

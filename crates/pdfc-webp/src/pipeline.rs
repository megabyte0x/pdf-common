//! Two-thread decoding of one frame: the calling thread reads the
//! entropy-coded data, one helper thread turns it into pixels. Work passes
//! between them in a fixed set of reused buffers, in order, through
//! bounded queues, so memory stays bounded and the output is the same as
//! on one thread.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

/// Frames of at least this many pixels (half a megapixel, as in
/// pdfc-jpeg) use a helper thread by default; below it, starting the
/// thread and waiting for it costs too much of the frame's time.
pub(crate) const PARALLEL_FRAME_PIXELS_MIN: usize = 1 << 19;
/// Threads one frame uses at most: the calling thread and one helper.
pub(crate) const THREADS_MAX: usize = 2;
/// Buffers in flight between the two threads. Enough that the calling
/// thread rarely waits when the helper is briefly descheduled on a busy
/// machine (measured: 4 buffers were 5-15% slower at load 5 on 4 cores).
/// Lossy rows take 24 blocks of 32 bytes per macroblock, lossless
/// batches 16 rows of 4-byte pixels: at most 16 MiB for a 16384-pixel
/// wide frame.
pub(crate) const BUFFERS_IN_FLIGHT: usize = 16;

/// The number of threads (1 or 2) to decode a frame of `pixels` with,
/// for a requested count (0: automatic).
pub(crate) fn threads_for_frame(requested: usize, pixels: usize) -> usize {
    if cfg!(target_family = "wasm") {
        return 1;
    }
    let wanted = match requested {
        0 if pixels < PARALLEL_FRAME_PIXELS_MIN => 1,
        0 => std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        n => n,
    };
    wanted.clamp(1, THREADS_MAX)
}

/// Hands filled buffers to the helper thread.
pub(crate) struct Feeder<'q, T> {
    free: Vec<T>,
    full: SyncSender<T>,
    empty: &'q Receiver<T>,
}

impl<T> Feeder<'_, T> {
    /// Fills a free buffer with `fill` and queues it for the helper. A
    /// buffer whose fill fails is not queued.
    pub(crate) fn send_with<E>(
        &mut self,
        fill: impl FnOnce(&mut T) -> Result<(), E>,
    ) -> Result<(), E> {
        // When every buffer is in flight, wait for the helper to return
        // one. It only stops returning them if it panicked, which the
        // enclosing scope re-raises.
        let Some(mut item) = self.free.pop().or_else(|| self.empty.recv().ok()) else {
            return Ok(());
        };
        fill(&mut item)?;
        // An error means the helper panicked; see above.
        let _ = self.full.send(item);
        Ok(())
    }
}

/// What [`run`] did.
pub(crate) enum Outcome<C, E> {
    /// `drive` ran to its end (or error) and the helper consumed every
    /// buffer it queued.
    Done(Result<(), E>),
    /// No helper thread could be started; nothing ran, and the consumer
    /// state is returned to finish the work on the calling thread.
    NotStarted(C),
}

/// Runs `drive` on the calling thread, which queues buffers through its
/// [`Feeder`], while a helper thread applies `consume` to each buffer in
/// order with the state `consumer`. `buffers` are the reused buffers.
pub(crate) fn run<T, C, E>(
    buffers: Vec<T>,
    consumer: C,
    consume: impl FnMut(&mut C, &T) + Send,
    drive: impl FnOnce(&mut Feeder<'_, T>) -> Result<(), E>,
) -> Outcome<C, E>
where
    T: Send,
    C: Send,
{
    let depth = buffers.len();
    assert!((1..=BUFFERS_IN_FLIGHT).contains(&depth));
    // Each queue can hold every buffer, so no send blocks for long.
    let (full_tx, full_rx) = sync_channel::<T>(depth);
    let (empty_tx, empty_rx) = sync_channel::<T>(depth);
    let (state_tx, state_rx) = sync_channel::<C>(1);
    std::thread::scope(|scope| {
        let mut consume = consume;
        let helper = std::thread::Builder::new()
            .name("pdfc-webp".into())
            .spawn_scoped(scope, move || {
                let Ok(mut state) = state_rx.recv() else {
                    return;
                };
                // Ends when the calling thread drops its sender.
                for item in full_rx {
                    consume(&mut state, &item);
                    if empty_tx.send(item).is_err() {
                        break;
                    }
                }
            });
        if helper.is_err() {
            return Outcome::NotStarted(consumer);
        }
        // Fails only if the helper panicked, which the scope re-raises.
        let _ = state_tx.send(consumer);
        let mut feeder = Feeder {
            free: buffers,
            full: full_tx,
            empty: &empty_rx,
        };
        let result = drive(&mut feeder);
        // Closing the queue lets the helper finish; the scope waits for it.
        drop(feeder);
        Outcome::Done(result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_thread_count() {
        assert_eq!(threads_for_frame(0, PARALLEL_FRAME_PIXELS_MIN - 1), 1);
        assert_eq!(threads_for_frame(1, usize::MAX), 1);
        assert_eq!(threads_for_frame(3, 1), THREADS_MAX);
        assert!((1..=THREADS_MAX).contains(&threads_for_frame(0, PARALLEL_FRAME_PIXELS_MIN)));
    }

    #[test]
    fn items_arrive_in_order_and_errors_stop_the_driver() {
        let seen = std::sync::Mutex::new(Vec::new());
        let outcome = run(
            vec![0u64; BUFFERS_IN_FLIGHT],
            &seen,
            |seen, &item| seen.lock().unwrap().push(item),
            |feeder| {
                for i in 0..1000u64 {
                    feeder.send_with(|slot| {
                        *slot = i;
                        if i == 700 { Err(i) } else { Ok(()) }
                    })?;
                }
                Ok::<(), u64>(())
            },
        );
        assert!(matches!(outcome, Outcome::Done(Err(700))));
        assert_eq!(*seen.lock().unwrap(), (0..700).collect::<Vec<u64>>());
    }
}

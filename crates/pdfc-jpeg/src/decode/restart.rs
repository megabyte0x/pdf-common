//! Entropy-decoding state shared by all scan types: the bit reader, DC
//! predictors, the end-of-band run, restart intervals (T.81 F.1.2.3,
//! F.2.2.4, G.1.2.2) and recovery from damaged data.
//!
//! Damage (an invalid code, data running out) marks the rest of the
//! current restart interval as lost: its blocks stay zero. At the next
//! restart boundary the reader looks for the expected `RSTn` marker. A
//! marker one to three numbers ahead means whole intervals were lost,
//! which are skipped; a marker behind is stale and passed over; any other
//! marker ends the scan's data. Without restart intervals, damage loses
//! the rest of the scan. In strict mode every such event is an error.

use super::bits::BitReader;
use crate::DecodeError;

const RST0: u8 = 0xD0;
/// Restart numbers ahead of the expected one that count as lost intervals
/// rather than a stale marker.
const LOST_INTERVALS_MAX: u8 = 3;

/// Per-scan entropy decoding state.
pub(crate) struct Entropy<'a> {
    pub(crate) reader: BitReader<'a>,
    /// DC predictors, one per scan component.
    pub(crate) predictors: [i32; 4],
    /// Blocks left in the current end-of-band run (progressive AC scans).
    pub(crate) eobrun: u32,
    /// Units per restart interval; 0 when there are no restart markers.
    interval: usize,
    /// Units left before the next restart marker is due.
    units_to_restart: usize,
    /// Number of the next expected `RSTn`.
    next_restart: u8,
    /// Units to leave zero because their interval was lost.
    skip_units: usize,
    /// The current interval is damaged: leave its remaining units zero.
    damaged: bool,
    /// The scan's data has ended: leave every remaining unit zero.
    finished: bool,
    strict: bool,
    /// Concealed problems.
    pub(crate) warnings: u32,
}

impl<'a> Entropy<'a> {
    pub(crate) fn new(data: &'a [u8], start: usize, interval: u16, strict: bool) -> Self {
        Self {
            reader: BitReader::new(data, start.min(data.len())),
            predictors: [0; 4],
            eobrun: 0,
            interval: usize::from(interval),
            units_to_restart: usize::from(interval),
            next_restart: 0,
            skip_units: 0,
            damaged: false,
            finished: false,
            strict,
            warnings: 0,
        }
    }

    /// Prepares for the next unit (MCU, or block of a non-interleaved
    /// scan). Returns whether to decode it; `false` leaves it zero.
    #[inline(always)]
    pub(crate) fn begin_unit(&mut self) -> Result<bool, DecodeError> {
        if self.interval != 0 {
            if self.units_to_restart == 0 {
                self.restart()?;
            }
            self.units_to_restart -= 1;
        }
        if self.skip_units > 0 {
            self.skip_units -= 1;
            return Ok(false);
        }
        Ok(!self.damaged && !self.finished)
    }

    /// Whether no further units in this scan can be decoded.
    #[inline(always)]
    pub(crate) fn is_exhausted(&self) -> bool {
        self.finished || (self.damaged && self.interval == 0)
    }

    /// Maximum number of units an active end-of-band run can skip right now
    /// (bounded by `remaining`, `eobrun`, and any active restart interval).
    #[inline]
    pub(crate) fn eobrun_skip_limit(&self, remaining: usize) -> usize {
        if self.eobrun == 0 || self.damaged || self.finished || self.skip_units > 0 {
            return 0;
        }
        let mut limit = (self.eobrun as usize).min(remaining);
        if self.interval != 0 {
            limit = limit.min(self.units_to_restart);
        }
        limit
    }

    /// Fast-forwards an active end-of-band run in an AC first or refinement
    /// scan, returning the number of units skipped without reading entropy bits.
    #[inline]
    pub(crate) fn skip_eobrun(&mut self, remaining: usize) -> usize {
        let skip = self.eobrun_skip_limit(remaining);
        if skip == 0 {
            return 0;
        }
        if self.interval != 0 {
            self.units_to_restart -= skip;
        }
        self.eobrun -= skip as u32;
        skip
    }

    /// Checks a decoded unit for overrun into padding.
    #[inline(always)]
    pub(crate) fn end_unit(&mut self) -> Result<(), DecodeError> {
        if self.reader.overrun() {
            return self.damage("entropy-coded data ends early");
        }
        Ok(())
    }

    /// Records damage: an error in strict mode, otherwise the rest of the
    /// interval is lost.
    #[cold]
    pub(crate) fn damage(&mut self, what: &'static str) -> Result<(), DecodeError> {
        if self.strict {
            return Err(DecodeError::Corrupt(what));
        }
        if !self.damaged && !self.finished {
            self.warnings += 1;
        }
        self.damaged = true;
        Ok(())
    }

    fn warn(&mut self, what: &'static str) -> Result<(), DecodeError> {
        if self.strict {
            return Err(DecodeError::Corrupt(what));
        }
        self.warnings += 1;
        Ok(())
    }

    /// Handles a restart boundary.
    #[cold]
    fn restart(&mut self) -> Result<(), DecodeError> {
        self.predictors = [0; 4];
        self.eobrun = 0;
        self.units_to_restart = self.interval;
        let was_damaged = std::mem::replace(&mut self.damaged, false);
        if self.finished {
            return Ok(());
        }
        // Each pass steps over one marker, so the loop ends with the data.
        loop {
            let Some((marker, skipped)) = self.reader.seek_marker() else {
                self.finished = true;
                return if was_damaged {
                    Ok(())
                } else {
                    self.warn("missing restart marker")
                };
            };
            if !(RST0..RST0 + 8).contains(&marker) {
                self.finished = true;
                return if was_damaged {
                    Ok(())
                } else {
                    self.warn("missing restart marker")
                };
            }
            self.reader.skip_marker();
            let number = marker - RST0;
            let ahead = number.wrapping_sub(self.next_restart) & 7;
            if ahead > LOST_INTERVALS_MAX {
                self.warn("stale restart marker")?;
                continue;
            }
            if (skipped || ahead > 0) && !was_damaged {
                self.warn("restart marker out of place")?;
            }
            let lost = usize::from(ahead) * self.interval;
            self.skip_units = lost;
            self.units_to_restart = lost + self.interval;
            self.next_restart = (number + 1) & 7;
            return Ok(());
        }
    }
}

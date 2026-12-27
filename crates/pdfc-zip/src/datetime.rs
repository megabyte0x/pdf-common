//! MS-DOS date and time fields (APPNOTE 4.4.6).

use crate::ZipError;

/// A last-modified timestamp in the MS-DOS format used by ZIP: local time,
/// two-second resolution, years 1980–2107.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DosDateTime {
    /// Year, 1980..=2107.
    pub year: u16,
    /// Month, 1..=12.
    pub month: u8,
    /// Day of month, 1..=31.
    pub day: u8,
    /// Hour, 0..=23.
    pub hour: u8,
    /// Minute, 0..=59.
    pub minute: u8,
    /// Second, 0..=59; stored rounded down to an even number.
    pub second: u8,
}

impl Default for DosDateTime {
    /// 1980-01-01 00:00:00, the earliest representable time.
    fn default() -> Self {
        Self {
            year: 1980,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
        }
    }
}

impl DosDateTime {
    /// Packs into the (time, date) field pair.
    pub(crate) fn to_dos(self) -> Result<(u16, u16), ZipError> {
        let valid = (1980..=2107).contains(&self.year)
            && (1..=12).contains(&self.month)
            && (1..=31).contains(&self.day)
            && self.hour <= 23
            && self.minute <= 59
            && self.second <= 59;
        if !valid {
            return Err(ZipError::InvalidDateTime);
        }
        let time = (u16::from(self.hour) << 11)
            | (u16::from(self.minute) << 5)
            | u16::from(self.second / 2);
        let date = ((self.year - 1980) << 9) | (u16::from(self.month) << 5) | u16::from(self.day);
        // The pair of `from_dos`: the fields survive the round trip, apart
        // from the odd second the format cannot hold.
        let rounded = Self {
            second: self.second & !1,
            ..self
        };
        assert_eq!(Self::from_dos(time, date), rounded);
        Ok((time, date))
    }

    /// Unpacks a (time, date) field pair. Fields are decoded as stored, even
    /// if an archive contains out-of-range values.
    pub(crate) fn from_dos(time: u16, date: u16) -> Self {
        Self {
            year: 1980 + (date >> 9),
            month: ((date >> 5) & 0x0F) as u8,
            day: (date & 0x1F) as u8,
            hour: (time >> 11) as u8,
            minute: ((time >> 5) & 0x3F) as u8,
            second: ((time & 0x1F) * 2) as u8,
        }
    }
}

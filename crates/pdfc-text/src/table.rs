//! Small lookup tables filled in any order and then read many times.

/// Values by key, in one sorted allocation. When a key is pushed twice, the
/// later value counts.
pub(crate) struct Table<K, V> {
    rows: Vec<(K, V)>,
    /// The rows are in strictly ascending key order.
    sorted: bool,
}

impl<K, V> Default for Table<K, V> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            sorted: true,
        }
    }
}

impl<K: Copy + Ord, V: Copy> Table<K, V> {
    pub(crate) fn push(&mut self, key: K, value: V) {
        self.sorted &= self.rows.last().is_none_or(|row| row.0 < key);
        self.rows.push((key, value));
    }

    /// Orders the rows. Must follow the last `push` and precede any `get`.
    pub(crate) fn finish(&mut self) {
        if !self.sorted {
            // Stable, so equal keys stay in the order they were pushed.
            self.rows.sort_by_key(|row| row.0);
            self.rows.dedup_by(|later, kept| {
                let same = later.0 == kept.0;
                if same {
                    kept.1 = later.1;
                }
                same
            });
            self.sorted = true;
        }
        debug_assert!(self.rows.is_sorted_by(|a, b| a.0 < b.0));
    }

    pub(crate) fn get(&self, key: K) -> Option<V> {
        debug_assert!(self.sorted);
        let row = self.rows.binary_search_by_key(&key, |row| row.0).ok()?;
        Some(self.rows[row].1)
    }

    pub(crate) fn rows(&self) -> &[(K, V)] {
        debug_assert!(self.sorted);
        &self.rows
    }
}

/// A range of a [`Texts`] buffer.
#[derive(Clone, Copy, Default)]
pub(crate) struct Span {
    start: u32,
    end: u32,
}

/// Many short strings in one allocation.
#[derive(Default)]
pub(crate) struct Texts {
    buffer: String,
}

impl Texts {
    /// Appends what `write` adds and returns where it is, or nothing when
    /// `write` fails or the buffer would pass 4 GB.
    pub(crate) fn add(&mut self, write: impl FnOnce(&mut String) -> bool) -> Option<Span> {
        let start = self.buffer.len();
        let written = write(&mut self.buffer);
        debug_assert!(self.buffer.len() >= start);
        let span = Span {
            start: u32::try_from(start).ok()?,
            end: u32::try_from(self.buffer.len()).ok()?,
        };
        written.then_some(span)
    }

    pub(crate) fn get(&self, span: Span) -> &str {
        debug_assert!(span.start <= span.end);
        &self.buffer[span.start as usize..span.end as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_values_replace_earlier_ones() {
        let mut table = Table::default();
        for (key, value) in [
            (5u16, 'a'),
            (2, 'b'),
            (5, 'c'),
            (9, 'd'),
            (2, 'e'),
            (5, 'f'),
        ] {
            table.push(key, value);
        }
        table.finish();
        assert_eq!(table.rows(), [(2, 'e'), (5, 'f'), (9, 'd')]);
        assert_eq!(table.get(5), Some('f'));
        assert_eq!(table.get(3), None);
        assert_eq!(table.get(u16::MAX), None);
    }

    #[test]
    fn repeated_last_key_is_not_ascending() {
        let mut table = Table::default();
        table.push(1u8, 1);
        table.push(1, 2);
        table.finish();
        assert_eq!(table.rows(), [(1, 2)]);
        let mut empty = Table::<u8, u8>::default();
        empty.finish();
        assert_eq!(empty.get(0), None);
    }

    #[test]
    fn texts_keep_their_ranges() {
        let mut texts = Texts::default();
        let add = |texts: &mut Texts, s: &str| {
            texts.add(|out| {
                out.push_str(s);
                true
            })
        };
        let first = add(&mut texts, "fi").unwrap_or_default();
        let empty = add(&mut texts, "").unwrap_or_default();
        assert!(
            texts
                .add(|out| {
                    out.push('x');
                    false
                })
                .is_none()
        );
        let last = add(&mut texts, "\u{1F600}").unwrap_or_default();
        assert_eq!(texts.get(first), "fi");
        assert_eq!(texts.get(empty), "");
        assert_eq!(texts.get(last), "\u{1F600}");
        assert_eq!(texts.get(Span::default()), "");
    }
}

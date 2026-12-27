//! Compact representation for flat programs with short integer operands.
//! Defer all callbacks until the whole program is recognized. Other syntax
//! (including references, inline images and escapes) uses the core parser.
//!
//! A recognized program is one byte-class scan into fixed-size commands and
//! one shared integer vector. Commands carry an operator code instead of the
//! name, and the walk reuses one [`Operation`] per operator code, so operators
//! without visitor events (`q`, `Q`, `cm`) never build an [`Operation`].

use crate::ops;
use pdfc_core::{Object, StringFormat, content::Operation};
use pdfc_raster::Transform;

/// Most integer operands in one command.
const NUMBERS_PER_COMMAND_MAX: usize = 6;
/// Most commands in one flat program; longer programs use the core parser.
const COMMANDS_MAX: usize = 16_384;
/// Most digits in one integer operand, which keeps every value inside `i32`.
const DIGITS_MAX: usize = 9;
/// Most program bytes, so that offsets fit the `u32` command fields.
const PROGRAM_BYTES_MAX: usize = 1 << 30;
/// Program bytes per command and per integer assumed for the initial
/// reservations (`0 0 1 1 re` is five tokens in eleven bytes).
const COMMAND_BYTES_TYPICAL: usize = 6;
const NUMBER_BYTES_TYPICAL: usize = 2;

/// Byte classes for the scanner, as bit flags.
const SPACE: u8 = 1;
const DIGIT: u8 = 2;
const MINUS: u8 = 4;
const ALPHA: u8 = 8;
const STAR: u8 = 16;
const SLASH: u8 = 32;
const OPEN: u8 = 64;
/// Bytes that continue an operator name.
const NAME: u8 = ALPHA | STAR;

const CLASSES: [u8; 256] = {
    let mut table = [0; 256];
    let mut b = 0;
    while b < 256 {
        table[b] = match b as u8 {
            b' ' | b'\n' | b'\r' | b'\t' | 0 | 12 => SPACE,
            b'0'..=b'9' => DIGIT,
            b'-' => MINUS,
            b'a'..=b'z' | b'A'..=b'Z' => ALPHA,
            b'*' => STAR,
            b'/' => SLASH,
            b'(' => OPEN,
            _ => 0,
        };
        b += 1;
    }
    table
};

fn class(b: u8) -> u8 {
    CLASSES[usize::from(b)]
}

/// One operator with its operands. Integers live in [`Program::numbers`],
/// in command order.
#[derive(Clone, Copy)]
pub(super) struct Command {
    /// Offset of the non-numeric first operand, including its `/` or `(`.
    first: u32,
    /// Length of that operand in bytes; zero when absent.
    first_len: u32,
    /// Operator code, or [`ops::UNKNOWN`].
    pub(super) operator: u8,
    /// Integer operands.
    count: u8,
}

impl Command {
    /// Operand count as the core parser would report it.
    pub(super) fn operands(self) -> usize {
        usize::from(self.count) + usize::from(self.first_len > 0)
    }

    /// Whether the command carries only integer operands.
    pub(super) fn is_numeric(self) -> bool {
        self.first_len == 0
    }
}

/// A recognized flat program.
pub(super) struct Program<'a> {
    bytes: &'a [u8],
    commands: Vec<Command>,
    numbers: Vec<i32>,
    /// Operand objects the program consumed.
    pub(super) objects: u32,
}

impl Program<'_> {
    /// Number of commands.
    pub(super) fn len(&self) -> usize {
        self.commands.len()
    }

    /// Commands with their integer operands, in program order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Command, &[i32])> + '_ {
        let mut next = 0usize;
        self.commands.iter().map(move |&command| {
            let start = next;
            next += usize::from(command.count);
            (command, &self.numbers[start..next])
        })
    }

    fn first(&self, command: Command) -> Option<(u8, &[u8])> {
        let start = command.first as usize;
        let end = start + command.first_len as usize;
        self.bytes
            .get(start..end)?
            .split_first()
            .map(|(&kind, bytes)| (kind, bytes))
    }
}

/// The transform of a numeric `cm` command, read as [`crate::matrix`] reads it.
pub(super) fn matrix(numbers: &[i32]) -> Option<Transform> {
    let [a, b, c, d, e, f] = *numbers else {
        return None;
    };
    let v = |n: i32| f64::from(n) as f32;
    Some(Transform::new(v(a), v(b), v(c), v(d), v(e), v(f)))
}

/// One reusable [`Operation`] per operator code. An operation keeps its
/// operator name and its operand allocations between commands.
#[derive(Default)]
pub(super) struct Operations {
    slots: Vec<Slot>,
}

struct Slot {
    op: Operation,
    /// Set when the operands are exactly this many integers.
    integers: Option<usize>,
}

impl Operations {
    /// Loads `command` into the slot of its operator and returns it.
    pub(super) fn load(
        &mut self,
        program: &Program<'_>,
        command: Command,
        numbers: &[i32],
    ) -> &Operation {
        let code = usize::from(command.operator);
        assert!(code < ops::COUNT, "only known operators are loaded");
        if self.slots.len() <= code {
            self.slots.resize_with(code + 1, || Slot {
                op: Operation::new("", Vec::new()),
                integers: None,
            });
        }
        let slot = &mut self.slots[code];
        if slot.op.operator.is_empty() {
            slot.op
                .operator
                .extend_from_slice(ops::name(command.operator));
        }
        let first = program.first(command);
        if first.is_none() && slot.integers == Some(numbers.len()) {
            for (operand, &value) in slot.op.operands.iter_mut().zip(numbers) {
                if let Object::Integer(v) = operand {
                    *v = i64::from(value);
                }
            }
        } else {
            load_operands(&mut slot.op.operands, first, numbers);
            slot.integers = first.is_none().then_some(numbers.len());
        }
        debug_assert!(
            slot.op.operands.len() == usize::from(first.is_some()) + numbers.len()
                && slot.op.operands[usize::from(first.is_some())..]
                    .iter()
                    .zip(numbers)
                    .all(|(o, &v)| *o == Object::Integer(i64::from(v)))
        );
        &slot.op
    }
}

/// Replaces `operands` with an optional first operand and integers,
/// reusing allocations of operands of the same kind.
fn load_operands(operands: &mut Vec<Object<'static>>, first: Option<(u8, &[u8])>, numbers: &[i32]) {
    let total = usize::from(first.is_some()) + numbers.len();
    operands.truncate(total);
    let mut index = 0;
    if let Some((kind, bytes)) = first {
        set_first(operands, kind, bytes);
        index = 1;
    }
    for &value in numbers {
        let value = i64::from(value);
        match operands.get_mut(index) {
            Some(Object::Integer(slot)) => *slot = value,
            Some(slot) => *slot = Object::Integer(value),
            None => operands.push(Object::Integer(value)),
        }
        index += 1;
    }
    debug_assert_eq!(operands.len(), total);
}

/// Stores a name (`/`) or literal string (`(`) as the first operand,
/// reusing the existing allocation when the slot already holds that kind.
fn set_first(operands: &mut Vec<Object<'static>>, kind: u8, bytes: &[u8]) {
    match (operands.first_mut(), kind) {
        (Some(Object::Name(name)), b'/') => {
            name.clear();
            name.extend_from_slice(bytes);
        }
        (Some(Object::String(text, format)), b'(') => {
            text.clear();
            text.extend_from_slice(bytes);
            *format = StringFormat::Literal;
        }
        (slot, _) => {
            let object = if kind == b'/' {
                Object::name(bytes)
            } else {
                Object::string_literal(bytes)
            };
            match slot {
                Some(slot) => *slot = object,
                None => operands.push(object),
            }
        }
    }
}

/// Position after the separator that must end a token at `end`: a space,
/// or the end of the program.
fn separated(bytes: &[u8], end: usize) -> Option<usize> {
    match bytes.get(end) {
        None => Some(end),
        Some(&b) if class(b) == SPACE => Some(end + 1),
        Some(_) => None,
    }
}

/// Reads the unsigned integer token at `pos`: its value and the position
/// after its separator, or `None` for no digits, more than [`DIGITS_MAX`]
/// digits or a missing separator.
fn integer(bytes: &[u8], pos: usize) -> Option<(i32, usize)> {
    let mut value = 0i32;
    let mut end = pos;
    loop {
        match bytes.get(end) {
            Some(&b) if b.is_ascii_digit() => {
                if end - pos >= DIGITS_MAX {
                    return None;
                }
                value = value * 10 + i32::from(b - b'0');
                end += 1;
            }
            Some(&b) => {
                return (end > pos && class(b) == SPACE).then_some((value, end + 1));
            }
            None => return (end > pos).then_some((value, end)),
        }
    }
}

/// Reads the operator token at `pos`: its code and the position after its
/// separator, or `None` for a missing separator and for the keywords that
/// need the core parser (references, inline images, object keywords).
fn operator(bytes: &[u8], pos: usize) -> Option<(u8, usize)> {
    let mut end = pos + 1;
    let next = loop {
        match bytes.get(end) {
            Some(&b) if class(b) & NAME != 0 => end += 1,
            Some(&b) if class(b) == SPACE => break end + 1,
            Some(_) => return None,
            None => break end,
        }
    };
    let code = match bytes[pos..end] {
        [b'R'] | [b'B', b'I'] | [b'R', b'*', ..] => return None,
        [a] => ops::code_of_key(ops::key_of(1, a, 0, 0)),
        [a, b] => ops::code_of_key(ops::key_of(2, a, b, 0)),
        [a, b, c] => ops::code_of_key(ops::key_of(3, a, b, c)),
        ref name if matches!(name, b"true" | b"false" | b"null") => return None,
        _ => ops::UNKNOWN,
    };
    Some((code, next))
}

/// Recognizes a flat program of at most `ops` commands and `objects`
/// operand objects, or returns `None` for the core parser.
///
/// Tokens are integers of at most [`DIGITS_MAX`] digits, operator names,
/// and one leading `/name` or `(string)` operand per command. Each token
/// ends at a space or at the end of the program.
pub(super) fn parse(bytes: &[u8], ops: usize, objects: u32) -> Option<Program<'_>> {
    if bytes.len() > PROGRAM_BYTES_MAX {
        return None;
    }
    let limit = ops.min(COMMANDS_MAX);
    let mut commands = Vec::with_capacity((bytes.len() / COMMAND_BYTES_TYPICAL).min(limit));
    let mut numbers = Vec::with_capacity(
        (bytes.len() / NUMBER_BYTES_TYPICAL).min(limit * NUMBERS_PER_COMMAND_MAX),
    );
    let mut count = 0usize;
    let mut first = (0usize, 0usize);
    let mut firsts = 0usize;
    let mut pos = 0;
    // Every pass consumes at least one byte or returns.
    while let Some(&b) = bytes.get(pos) {
        let kind = class(b);
        if kind == SPACE {
            pos += 1;
        } else if kind & (DIGIT | MINUS) != 0 {
            let negative = kind == MINUS;
            let (value, next) = integer(bytes, pos + usize::from(negative))?;
            if count >= NUMBERS_PER_COMMAND_MAX {
                return None;
            }
            numbers.push(if negative { -value } else { value });
            count += 1;
            pos = next;
        } else if kind == ALPHA {
            let (operator, next) = operator(bytes, pos)?;
            if commands.len() >= limit {
                return None;
            }
            commands.push(Command {
                first: first.0 as u32,
                first_len: first.1 as u32,
                operator,
                count: count as u8,
            });
            first = (0, 0);
            count = 0;
            pos = next;
        } else if kind & (SLASH | OPEN) != 0 && count == 0 && first.1 == 0 {
            let end = if kind == SLASH {
                let mut end = pos + 1;
                while bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
                    end += 1;
                }
                first = (pos, end - pos);
                end
            } else {
                let close = bytes[pos + 1..]
                    .iter()
                    .position(|b| matches!(b, b'(' | b')' | b'\\' | b'\r'))?
                    + pos
                    + 1;
                if bytes[close] != b')' {
                    return None;
                }
                first = (pos, close - pos);
                close + 1
            };
            firsts += 1;
            pos = separated(bytes, end)?;
        } else {
            return None;
        }
    }
    if count != 0 || first.1 != 0 {
        return None;
    }
    let objects = u32::try_from(numbers.len() + firsts)
        .ok()
        .filter(|&n| n <= objects)?;
    debug_assert!(commands.len() <= limit);
    Some(Program {
        bytes,
        commands,
        numbers,
        objects,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{DIGITS_MAX, Operations, parse};
    use crate::ops;
    use pdfc_core::content::{ContentLimits, parse_program};

    #[test]
    fn operations_and_budget_match_core() {
        let bytes = b"q 1 0 0 1 -42 0007 cm\n0 0 4 8 re f* Q BT /F1 9 Tf (abc\n\x80) Tj ET \
            /F2 10 Tf (x) Tj () Tj /F1 Tf 1 2 3 4 re 5 6 l 999999999 -999999999 m";
        let mut budget = 40;
        let expected = parse_program(bytes, &ContentLimits::default(), &mut budget).unwrap();
        let program = parse(bytes, expected.len(), 40).unwrap();
        assert_eq!(40 - program.objects, budget);
        assert_eq!(program.len(), expected.len());
        let mut slots = Operations::default();
        for ((command, numbers), original) in program.iter().zip(expected) {
            assert_eq!(command.operands(), original.operands.len());
            assert_eq!(ops::name(command.operator), original.operator);
            assert_eq!(slots.load(&program, command, numbers), &original);
        }
        assert!(parse(bytes, program.len() - 1, 40).is_none());
        assert!(parse(bytes, program.len(), program.objects - 1).is_none());
        assert!(parse(bytes, program.len(), program.objects).is_some());
    }

    #[test]
    fn unknown_operators_are_left_for_the_walk_to_reject() {
        let program = parse(b"1 2 xyz ABCD", 16, 16).unwrap();
        let codes: Vec<u8> = program.iter().map(|(c, _)| c.operator).collect();
        assert_eq!(codes, [ops::UNKNOWN, ops::UNKNOWN]);
    }

    #[test]
    fn defer_complex_and_dangling_operands() {
        for input in [
            "1 0 R*",
            "1 2 R",
            "q (a\\nb) Tj",
            "(a\rb) Tj",
            "(a(b)) Tj",
            "BI ID EI",
            "/F#31 12 Tf",
            "q 42",
            "true op",
            "- m",
            "q 1.5 w",
            "1 2 3 4 5 6 7 cm",
            "1234567890 w",
            "/a /b op",
            "1 /a op",
            "(a)Tj",
            "q\x01Q",
            "/F1",
        ] {
            assert!(parse(input.as_bytes(), 16, 16).is_none(), "{input}");
        }
        assert!(parse(b"123456789 -123456789 m", 16, 16).is_some());
    }

    #[test]
    fn integers_match_the_core_parser() {
        let digits = b"9081726354999999999900000000001234567890";
        for len in 1..=DIGITS_MAX {
            for offset in 0..digits.len() - len {
                for sign in ["", "-"] {
                    let text = std::str::from_utf8(&digits[offset..offset + len]).unwrap();
                    let program = format!("{sign}{text} w");
                    let mut budget = 4;
                    let expected =
                        parse_program(program.as_bytes(), &ContentLimits::default(), &mut budget)
                            .unwrap();
                    let parsed = parse(program.as_bytes(), 4, 4).unwrap();
                    let (command, numbers) = parsed.iter().next().unwrap();
                    let mut slots = Operations::default();
                    assert_eq!(slots.load(&parsed, command, numbers), &expected[0]);
                }
            }
        }
        assert!(parse(b"1234567890 w", 4, 4).is_none());
        assert!(parse(b"-1234567890 w", 4, 4).is_none());
    }
}

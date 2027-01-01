//! Listing and filling in form fields.

use pdfc_core::Document;
use pdfc_ops::forms::{
    CHOICE_OPTIONS_MAX, FIELDS_MAX, FieldKind, FieldValue, list_fields, set_field,
};

use crate::failure::Failure;
use crate::pages::{open, save};
use crate::wire::{Reader, Writer};

/// Stands for a number that is not there.
const NONE: usize = u32::MAX as usize;

/// The value of a field, in a request and in an answer.
#[derive(Clone, Debug)]
enum Value<'a> {
    /// 0: no value.
    None,
    /// 1: `text`. The text of a text field, the chosen button of a check box
    /// or radio group, or one entry of a choice field.
    Text(&'a str),
    /// 2: `u32` count, and each chosen entry as `text`.
    Choices(Vec<String>),
    /// 3: `u8` 1 to tick a check box, 0 to clear it. Only in requests.
    Ticked(bool),
}

impl<'a> Value<'a> {
    fn read(request: &mut Reader<'a>) -> Result<Self, Failure> {
        Ok(match request.u8()? {
            0 => Self::None,
            1 => Self::Text(request.text()?),
            2 => Self::Choices(request.list(CHOICE_OPTIONS_MAX, |r| r.text().map(str::to_owned))?),
            3 => Self::Ticked(request.flag()?),
            _ => return Err(Failure::invalid("the request holds an unknown value")),
        })
    }
}

/// Answer: `u32` count, and for each field `text` name, `u8` kind (0 unknown,
/// 1 text, 2 check box, 3 radio group, 4 push button, 5 choice, 6 signature),
/// `u32` properties (from the lowest bit: read only, required, several lines,
/// password, drop-down list, other values may be typed in, several entries
/// may be chosen), the value (see [`Value`]), `u32` count of entries or
/// states and each as `text` value and `text` label, `u32` longest text or
/// 2^32 - 1, `u32` count of places and each as `u32` page (0 when it is on
/// none) and four `f64` left, bottom, right and top.
pub(crate) fn fields(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let document = Document::load(request)?;
    if document.is_encrypted() {
        return Err(Failure::encrypted());
    }
    let fields = list_fields(&document)?;
    let mut answer = Writer::default();
    answer.count(fields.len())?;
    for field in fields {
        answer.bytes(field.name.as_bytes())?;
        let mut is = [
            field.read_only,
            field.required,
            false,
            false,
            false,
            false,
            false,
        ];
        answer.u8(match field.kind {
            FieldKind::Text {
                multiline,
                password,
                ..
            } => {
                [is[2], is[3]] = [multiline, password];
                1
            }
            FieldKind::CheckBox => 2,
            FieldKind::Radio => 3,
            FieldKind::PushButton => 4,
            FieldKind::Choice {
                combo,
                editable,
                multiple,
            } => {
                [is[4], is[5], is[6]] = [combo, editable, multiple];
                5
            }
            FieldKind::Signature => 6,
            _ => 0,
        });
        answer.count(
            is.iter()
                .zip(0..)
                .map(|(&on, bit)| usize::from(on) << bit)
                .sum(),
        )?;
        match &field.value {
            FieldValue::None => answer.u8(0),
            FieldValue::Text(text) | FieldValue::State(text) => {
                answer.u8(1);
                answer.bytes(text.as_bytes())?;
            }
            FieldValue::Choices(chosen) => {
                answer.u8(2);
                answer.count(chosen.len())?;
                for entry in chosen {
                    answer.bytes(entry.as_bytes())?;
                }
            }
        }
        answer.count(field.options.len())?;
        for option in &field.options {
            answer.bytes(option.export.as_bytes())?;
            answer.bytes(option.display.as_bytes())?;
        }
        answer.count(field.max_len.map_or(NONE, |length| length.min(NONE - 1)))?;
        answer.count(field.widgets.len())?;
        for place in &field.widgets {
            answer.count(place.page.map_or(0, |page| page + 1))?;
            for side in place.rect {
                answer.f64(side);
            }
        }
    }
    Ok(answer.finish())
}

/// Request: `u8` 1 to remove signatures, `u32` count, and for each field
/// `text` name and its value (see [`Value`]), `rest` the PDF.
pub(crate) fn fill(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let values = request.list(FIELDS_MAX, |r| Ok((r.text()?, Value::read(r)?)))?;
    let mut document = open(request.rest(), remove_signatures)?;
    let fields = list_fields(&document)?;
    let mut missing = 0;
    for (name, value) in values {
        let field = fields
            .iter()
            .find(|field| field.name == name)
            .ok_or_else(|| Failure::invalid(format!("there is no field named {name:?}")))?;
        let value = match (value, field.kind) {
            (Value::None, _) => FieldValue::None,
            (Value::Text(text), FieldKind::CheckBox | FieldKind::Radio) => {
                FieldValue::State(text.to_owned())
            }
            (Value::Text(text), FieldKind::Choice { .. }) => {
                FieldValue::Choices(vec![text.to_owned()])
            }
            (Value::Text(text), _) => FieldValue::Text(text.to_owned()),
            (Value::Choices(chosen), _) => FieldValue::Choices(chosen),
            (Value::Ticked(on), FieldKind::CheckBox) => FieldValue::State(
                field
                    .options
                    .first()
                    .filter(|_| on)
                    .map_or(if on { "Yes" } else { "Off" }, |state| &state.export)
                    .to_owned(),
            ),
            (Value::Ticked(_), _) => {
                return Err(Failure::invalid("only a check box takes true or false")
                    .at(format!("{name:?}")));
            }
        };
        missing += set_field(&mut document, name, &value)
            .map_err(|error| Failure::from(error).at(format!("{name:?}")))?;
    }
    let mut answer = Writer::default();
    answer.count(missing)?;
    answer.raw(&save(&mut document));
    Ok(answer.finish())
}

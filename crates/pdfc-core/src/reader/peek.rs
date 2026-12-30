//! Reading the catalog of a file without the rest of it.

use std::collections::BTreeMap;

use super::{LoadOptions, Loader, ObjectStream, find_header};
use crate::document::Document;
use crate::error::Result;
use crate::object::{Object, ObjectId};
use crate::parser::{Parser, Scratch};
use crate::xref::XrefEntry;

/// Object numbers and the slices their objects lie in, up to the next
/// offset the cross-reference data names.
struct Offsets<'a, 'e> {
    data: &'a [u8],
    shift: usize,
    entries: &'e BTreeMap<u32, XrefEntry>,
}

impl<'a> Offsets<'a, '_> {
    /// The body of the uncompressed object `id`, after its header. `None`
    /// when the entry does not point at the object: the full loader then
    /// searches for it.
    fn body(&self, id: ObjectId) -> Option<&'a [u8]> {
        let XrefEntry::Normal { offset, generation } = *self.entries.get(&id.0)? else {
            return None;
        };
        if generation != id.1 {
            return None;
        }
        // The full loader ends an object where the next one starts.
        let next = self.entries.values().filter_map(|entry| match *entry {
            XrefEntry::Normal { offset: other, .. } if other > offset => Some(other),
            _ => None,
        });
        let start = usize::try_from(offset).ok()?;
        let end = next.min().and_then(|end| usize::try_from(end).ok());
        let end = end.unwrap_or(self.data.len());
        let shifts = [0, self.shift];
        let shifts = &shifts[..if self.shift == 0 { 1 } else { 2 }];
        shifts.iter().find_map(|&shift| {
            let start = start.checked_add(shift)?;
            let end = end.checked_add(shift)?.min(self.data.len());
            let bytes = self.data.get(start..end)?;
            let mut parser = Parser::new(bytes, 0, 0);
            (parser.object_header().ok()? == id).then(|| &bytes[parser.position()..])
        })
    }

    /// The value of a stream's `/Length`, direct or in an uncompressed
    /// object.
    fn length(&self, length: &Object<'_>) -> Option<usize> {
        let value = match length {
            Object::Integer(value) => *value,
            Object::Reference(id) => {
                let mut parser = Parser::new(self.body(*id)?, 0, 0);
                parser.object().ok()?.as_i64().ok()?
            }
            _ => return None,
        };
        usize::try_from(value).ok()
    }
}

/// The first object on the way along `path` that `document` does not hold.
fn first_unread(document: &Document<'_>, root: ObjectId, path: &[&[u8]]) -> Option<ObjectId> {
    let mut holder = document.objects.get(&root)?.as_dict().ok()?;
    for key in path {
        let value = match holder.get_optional(key)? {
            Object::Reference(id) => match document.objects.get(id) {
                Some(value) => value,
                None => return Some(*id),
            },
            value => value,
        };
        holder = value.as_dict().ok()?;
    }
    None
}

/// The object stream decoded last: the objects a caller follows often lie
/// in the one that holds the catalog.
type LastContainer = Option<(u32, ObjectStream)>;

impl<'a, 'o> Loader<'a, 'o> {
    /// See [`Document::load_catalog`].
    pub(crate) fn peek(
        data: &'a [u8],
        options: &'o LoadOptions,
        paths: &[&[&[u8]]],
    ) -> Option<Document<'a>> {
        let (header_offset, version) = find_header(data).ok()?;
        let mut loader = Loader::new(data, options, header_offset);
        let chain = loader.read_chain().ok()?;
        if chain.trailer.has(b"Encrypt") {
            return None;
        }
        let root = chain.trailer.get(b"Root").ok()?.as_reference().ok()?;
        let offsets = Offsets {
            data,
            shift: header_offset,
            entries: &chain.entries,
        };
        let mut last = None;
        let mut document = Document::with_version(version);
        let catalog = loader.peek_object(&offsets, root, &mut last).ok()??;
        // The full loader looks for another catalog.
        catalog.as_dict().ok()?;
        document.objects.insert(root, catalog);
        for path in paths {
            // Every pass reads one object of the path, so there is at most
            // one per key.
            for _ in *path {
                let Some(id) = first_unread(&document, root, path) else {
                    break;
                };
                // An object the file does not have is absent from a full
                // load too.
                if !chain.entries.get(&id.0).is_some_and(XrefEntry::is_in_use) {
                    break;
                }
                let object = loader.peek_object(&offsets, id, &mut last).ok()??;
                if matches!(object, Object::Reference(_)) {
                    return None;
                }
                document.objects.insert(id, object);
            }
        }
        document.trailer = chain.trailer;
        document.xref_section_count = chain.sections;
        document.recompute_max_id();
        Some(document)
    }

    /// Reads object `id`, compressed or not. `Ok(None)` when the full
    /// loader would have to search or repair.
    fn peek_object(
        &self,
        offsets: &Offsets<'a, '_>,
        id: ObjectId,
        last: &mut LastContainer,
    ) -> Result<Option<Object<'a>>> {
        let container = match offsets.entries.get(&id.0) {
            Some(XrefEntry::Normal { .. }) => return self.peek_uncompressed(offsets, id),
            Some(&XrefEntry::Compressed { container, .. }) if id.1 == 0 => container,
            _ => return Ok(None),
        };
        if last.as_ref().is_none_or(|(number, _)| *number != container) {
            let stream = self.peek_uncompressed(offsets, (container, 0))?;
            let Some(Object::Stream(stream)) = stream else {
                return Ok(None);
            };
            *last = self
                .object_stream_data(&stream)?
                .map(|decoded| (container, decoded));
        }
        let Some((_, decoded)) = last else {
            return Ok(None);
        };
        for index in 0..decoded.starts.len() {
            let (number, bytes) = decoded.member(index);
            if number == id.0 {
                return self.parse_member(bytes, &mut Scratch::default());
            }
        }
        Ok(None)
    }

    fn peek_uncompressed(
        &self,
        offsets: &Offsets<'a, '_>,
        id: ObjectId,
    ) -> Result<Option<Object<'a>>> {
        let Some(body) = offsets.body(id) else {
            return Ok(None);
        };
        let mut parser = Parser::new(body, 0, self.options.max_nesting);
        let object = parser.indirect_body(&mut |length| offsets.length(length))?;
        if let Object::Stream(stream) = &object {
            // With a wrong length the end is searched for, and the full
            // loader may search further.
            let declared = stream.dict.get_optional(b"Length");
            let declared = declared.and_then(|length| offsets.length(length));
            if declared != Some(stream.content.len()) {
                return Ok(None);
            }
        }
        Ok(Some(object))
    }
}

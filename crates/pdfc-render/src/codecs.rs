//! Terminal image filters consume the bytes left by the core decoder.
use pdfc_content::{check_stream, invalid};
use pdfc_core::{DecodeOptions, Decoded, Dictionary, Document, Error, Object, Result, Stream};

const STREAM_LIMIT: usize = 32 << 20;

pub(super) fn terminal(s: &Stream<'_>) -> Result<Option<&'static [u8]>> {
    let mut codec = None;
    for name in s.filters() {
        if codec.is_some() {
            return Err(invalid("nonterminal image filter"));
        }
        codec = match name {
            b"JPXDecode" => Some(b"JPXDecode".as_slice()),
            b"CCITTFaxDecode" | b"CCF" => Some(b"CCITTFaxDecode"),
            b"JBIG2Decode" => Some(b"JBIG2Decode"),
            b"DCTDecode" | b"DCT" => Some(b"DCTDecode"),
            _ => None,
        };
    }
    Ok(codec)
}

fn charge(budget: &mut u64, bytes: usize) -> Result<()> {
    *budget = budget
        .checked_sub(bytes as u64)
        .ok_or(Error::Limit("image work"))?;
    Ok(())
}

fn budget_cap(budget: u64) -> usize {
    usize::try_from(budget).unwrap_or(usize::MAX)
}

// A packed plane says little about the size of its encoded segments.
// Decode one prefix at a time so unused capacity stays in the page budget.
pub(super) fn encoded(s: &Stream<'_>, budget: &mut u64) -> Result<Decoded> {
    let filters = s.filters();
    let stages = filters.len();
    if stages == 1 {
        // The input charge covers the core decoder's copy.
        return s.decode(&DecodeOptions {
            max_output: STREAM_LIMIT,
        });
    }
    let params = s
        .dict
        .get(b"DecodeParms")
        .or_else(|_| s.dict.get(b"DP"))
        .ok();
    let mut previous: Option<Vec<u8>> = None;
    for (i, name) in filters.into_iter().enumerate() {
        if name.len() > 32 {
            return Err(Error::Unsupported("image filter name"));
        }
        // check_stream already bounded the parameter dictionaries and values.
        let param = match params {
            Some(Object::Array(items)) => items.get(i),
            other if i == 0 => other,
            _ => None,
        };
        let mut dict = Dictionary::new();
        dict.set("Filter", Object::name(name));
        if let Some(Object::Dictionary(d)) = param {
            dict.set("DecodeParms", d.clone());
        }
        // PNG prediction retains both the tagged rows and the reconstructed
        // buffer. There is at most one tag per output byte.
        let png = matches!(name, b"Fl" | b"FlateDecode" | b"LZW" | b"LZWDecode")
            && param
                .and_then(|p| p.as_dict().ok())
                .and_then(|d| d.get(b"Predictor").ok())
                .and_then(|p| p.as_i64().ok())
                .is_some_and(|kind| (10..=15).contains(&kind));
        let input = previous.as_deref().unwrap_or(&s.content);
        let stage = Stream::borrowed(dict, input);
        let max_output = STREAM_LIMIT.min(budget_cap(*budget) / if png { 2 } else { 1 });
        // Crypt and terminal image filters copy their input without checking max_output.
        if (name == b"Crypt" || i + 1 == stages) && input.len() > max_output {
            return Err(Error::Limit("image work"));
        }
        match stage.decode(&DecodeOptions { max_output })? {
            Decoded::Data(bytes) => {
                if png {
                    charge(budget, (2 * bytes.len()).min(max_output))?;
                }
                charge(budget, bytes.len())?;
                previous = Some(bytes);
            }
            image @ Decoded::Image { .. } => {
                charge(budget, input.len())?;
                return Ok(image);
            }
        }
    }
    Err(invalid("missing image filter"))
}

// Decodes an indirect JBIG2Globals stream stage-by-stage under the shared
// image budget, rejecting recursive image or pass-through Crypt filters.
fn decode_jbig2_globals(
    doc: &Document<'_>,
    params: Option<&Dictionary<'_>>,
    budget: &mut u64,
) -> Result<Vec<u8>> {
    let Some(entry) = params.and_then(|d| d.get(b"JBIG2Globals").ok()) else {
        return Ok(Vec::new());
    };
    let id = entry.as_reference()?;
    let stream = doc.get_object(id)?.as_stream()?;
    check_stream(stream)?;
    let filters = stream.filters();
    if filters.iter().any(|&name| {
        matches!(
            name,
            b"Crypt"
                | b"DCT"
                | b"DCTDecode"
                | b"JPXDecode"
                | b"JBIG2Decode"
                | b"CCF"
                | b"CCITTFaxDecode"
        )
    }) {
        return Err(Error::Unsupported("JBIG2 globals filter"));
    }
    charge(budget, stream.content.len())?;
    if filters.is_empty() {
        return Ok(stream.content.to_vec());
    }
    let parms = stream
        .dict
        .get(b"DecodeParms")
        .or_else(|_| stream.dict.get(b"DP"))
        .ok();
    let mut previous: Option<Vec<u8>> = None;
    for (i, name) in filters.into_iter().enumerate() {
        if name.len() > 32 {
            return Err(Error::Unsupported("JBIG2 globals filter"));
        }
        let param = match parms {
            Some(Object::Array(items)) => items.get(i),
            other if i == 0 => other,
            _ => None,
        };
        let mut dict = Dictionary::new();
        dict.set("Filter", Object::name(name));
        if let Some(Object::Dictionary(d)) = param {
            dict.set("DecodeParms", d.clone());
        }
        let png = matches!(name, b"Fl" | b"FlateDecode" | b"LZW" | b"LZWDecode")
            && param
                .and_then(|p| p.as_dict().ok())
                .and_then(|d| d.get(b"Predictor").ok())
                .and_then(|p| p.as_i64().ok())
                .is_some_and(|kind| (10..=15).contains(&kind));
        let input = previous.as_deref().unwrap_or(&stream.content);
        let stage = Stream::borrowed(dict, input);
        let max_output = STREAM_LIMIT.min(budget_cap(*budget) / if png { 2 } else { 1 });
        match stage.decode(&DecodeOptions { max_output })? {
            Decoded::Data(bytes) => {
                if png {
                    charge(budget, (2 * bytes.len()).min(max_output))?;
                }
                charge(budget, bytes.len())?;
                previous = Some(bytes);
            }
            Decoded::Image { .. } => return Err(Error::Unsupported("JBIG2 globals filter")),
        }
    }
    previous.ok_or(invalid("JBIG2 globals"))
}

fn fax_params(dict: Option<&Dictionary<'_>>) -> Result<(pdfc_ccitt::Params, u32)> {
    let mut p = pdfc_ccitt::Params::default();
    let mut damaged = 0u32;
    let Some(d) = dict else {
        return Ok((p, damaged));
    };
    for (key, value) in d.iter() {
        match key {
            b"K" => p.k = value.as_i64()?.try_into().map_err(|_| invalid("fax K"))?,
            b"Columns" => {
                p.columns = value
                    .as_i64()?
                    .try_into()
                    .map_err(|_| invalid("fax columns"))?;
            }
            b"Rows" => {
                p.rows = value
                    .as_i64()?
                    .try_into()
                    .map_err(|_| invalid("fax rows"))?;
            }
            b"EndOfLine" => p.end_of_line = value.as_bool()?,
            b"EncodedByteAlign" => p.encoded_byte_align = value.as_bool()?,
            b"EndOfBlock" => p.end_of_block = value.as_bool()?,
            b"BlackIs1" => p.black_is_1 = value.as_bool()?,
            b"DamagedRowsBeforeError" => {
                damaged = value
                    .as_i64()?
                    .try_into()
                    .map_err(|_| invalid("fax damaged rows"))?;
            }
            _ => {}
        }
    }
    Ok((p, damaged))
}

pub(super) fn bilevel(
    doc: &Document<'_>,
    filter: &[u8],
    data: &[u8],
    params: Option<&Dictionary<'_>>,
    width: u32,
    height: u32,
    budget: &mut u64,
) -> Result<Vec<u8>> {
    match filter {
        b"CCITTFaxDecode" => {
            use pdfc_ccitt::Error as Fax;
            let (params, damaged) = fax_params(params)?;
            let size = (width as usize).div_ceil(8) * height as usize;
            charge(budget, size)?;
            pdfc_ccitt::decode_with_recovery(data, width, height, params, size, damaged)
                .map(|(samples, _)| samples)
                .map_err(|e| match e {
                    Fax::Malformed => invalid("CCITT data"),
                    Fax::Unsupported => Error::Unsupported("CCITT mode"),
                    Fax::Limit => Error::Limit("CCITT work"),
                })
        }
        b"JBIG2Decode" => {
            use pdfc_jbig2::Error as Jbig;
            let globals = decode_jbig2_globals(doc, params, budget)?;
            let available = budget_cap(*budget);
            let image = pdfc_jbig2::decode(data, &globals, width, height, available).map_err(
                |e| match e {
                    Jbig::Malformed => invalid("JBIG2 data"),
                    Jbig::Unsupported => Error::Unsupported("JBIG2 mode"),
                    Jbig::Limit => Error::Limit("JBIG2 work"),
                },
            )?;
            charge(budget, image.work_bytes)?;
            Ok(image.samples)
        }
        _ => Err(Error::Unsupported("bilevel image filter")),
    }
}

fn jpx_error(e: pdfc_jpx::Error) -> Error {
    match e {
        pdfc_jpx::Error::Malformed => invalid("JPX data"),
        pdfc_jpx::Error::Unsupported => Error::Unsupported("JPX profile"),
        pdfc_jpx::Error::Limit => Error::Limit("JPX work"),
    }
}

pub(super) fn jpx(
    data: &[u8],
    width: u32,
    height: u32,
    expected_components: Option<u8>,
    budget: &mut u64,
) -> Result<(Vec<u8>, u8)> {
    let info = pdfc_jpx::inspect(data).map_err(jpx_error)?;
    if (width, height, 8) != (info.width, info.height, info.bits_per_component) {
        return Err(invalid("JPX image geometry"));
    }
    if let Some(expected) = expected_components {
        if info.components != expected {
            return Err(invalid("JPX image geometry"));
        }
    } else {
        // A bare codestream has no JP2 colour specification box.
        if data.starts_with(&[0xff, 0x4f]) {
            return Err(invalid("missing JPEG 2000 colour space"));
        }
        if !matches!(info.components, 1 | 3) {
            return Err(Error::Unsupported("JPX color space"));
        }
    }
    charge(budget, info.work_bytes)?;
    let samples = pdfc_jpx::decode(data, info.work_bytes).map_err(jpx_error)?;
    Ok((samples, info.components))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_charges_decoded_bytes_and_terminal_copy() -> Result<()> {
        let mut dict = Dictionary::new();
        dict.set(
            "Filter",
            Object::Array(vec![
                Object::name("AHx"),
                Object::name("Crypt"),
                Object::name("CCF"),
            ]),
        );
        let stream = Stream::borrowed(dict, b"80080080>");
        let mut budget = 12;
        assert!(
            matches!(encoded(&stream,&mut budget)?,Decoded::Image {data,..} if data==[0x80,8,0,0x80])
        );
        assert_eq!(budget, 0);
        let mut short = 11;
        assert!(matches!(encoded(&stream, &mut short), Err(Error::Limit(_))));
        Ok(())
    }
}

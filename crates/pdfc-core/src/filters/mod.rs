//! Standard stream filters (ISO 32000-1 §7.4).
//!
//! Every decoder takes an output cap and fails with [`Error::Limit`] rather
//! than allocating more than that, so a few bytes of hostile input cannot
//! expand into gigabytes.

mod ascii;
mod flate;
mod lzw;
mod predictor;
mod runlength;

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::object::Object;
use crate::stream::{Decoded, Stream};

pub(crate) use ascii::hex_value;
pub(crate) use predictor::{Predictor, encode_png_up};

/// Decodes a stream's full filter chain.
pub(crate) fn decode_stream(stream: &Stream<'_>, max_output: usize) -> Result<Decoded> {
    let names = stream.filters();
    if names.is_empty() {
        if stream.content.len() > max_output {
            return Err(Error::Limit("decoded stream size"));
        }
        return Ok(Decoded::Data(stream.content.to_vec()));
    }
    let params = decode_params(&stream.dict, names.len());
    let mut data: Option<Vec<u8>> = None;
    for (index, name) in names.iter().enumerate() {
        let param = params.get(index).copied().flatten();
        let input = data.as_deref().unwrap_or(&stream.content);
        if is_image_filter(name) {
            return Ok(Decoded::Image {
                data: input.to_vec(),
                filter: canonical_name(name).to_vec(),
                params: param.map(|p| p.clone().into_owned()),
            });
        }
        data = Some(apply(name, input, param, max_output)?);
    }
    Ok(Decoded::Data(data.unwrap_or_default()))
}

/// `/DecodeParms` aligned with the filter list (`None` for a null entry).
fn decode_params<'d, 'a>(
    dict: &'d Dictionary<'a>,
    count: usize,
) -> Vec<Option<&'d Dictionary<'a>>> {
    match dict.get(b"DecodeParms").or_else(|_| dict.get(b"DP")) {
        Ok(Object::Dictionary(params)) => {
            let mut out = vec![None; count];
            if let Some(first) = out.first_mut() {
                *first = Some(params);
            }
            out
        }
        Ok(Object::Array(items)) => (0..count)
            .map(|index| match items.get(index) {
                Some(Object::Dictionary(params)) => Some(params),
                _ => None,
            })
            .collect(),
        _ => vec![None; count],
    }
}

/// Maps abbreviated inline-image filter names to their full names.
fn canonical_name(name: &[u8]) -> &[u8] {
    match name {
        b"AHx" => b"ASCIIHexDecode",
        b"A85" => b"ASCII85Decode",
        b"LZW" => b"LZWDecode",
        b"Fl" => b"FlateDecode",
        b"RL" => b"RunLengthDecode",
        b"CCF" => b"CCITTFaxDecode",
        b"DCT" => b"DCTDecode",
        other => other,
    }
}

fn is_image_filter(name: &[u8]) -> bool {
    matches!(
        canonical_name(name),
        b"DCTDecode" | b"JPXDecode" | b"CCITTFaxDecode" | b"JBIG2Decode"
    )
}

/// Brotli as PDF uses it: the bare stream of RFC 7932, with the large
/// window of RFC 9841 that the extension requires readers to accept.
#[cfg(feature = "brotli")]
fn brotli_decode(input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    pdfc_brotli::decompress_large_window(input, max_output).map_err(|error| match error {
        pdfc_brotli::BrotliError::LimitExceeded(_) => Error::Limit("decoded stream size"),
        _ => Error::Filter {
            filter: "BrotliDecode",
            reason: "corrupt brotli data",
        },
    })
}

#[cfg(not(feature = "brotli"))]
fn brotli_decode(_input: &[u8], _max_output: usize) -> Result<Vec<u8>> {
    Err(Error::Unsupported(
        "BrotliDecode stream filter (the `brotli` feature of pdfc-core is off)",
    ))
}

/// Applies one non-image filter.
pub(crate) fn apply(
    name: &[u8],
    input: &[u8],
    params: Option<&Dictionary<'_>>,
    max_output: usize,
) -> Result<Vec<u8>> {
    match canonical_name(name) {
        b"FlateDecode" => {
            let raw = flate::decode(input, max_output)?;
            Predictor::from_params(params)?.apply(raw, max_output)
        }
        b"LZWDecode" => {
            let early_change = params
                .and_then(|p| p.get(b"EarlyChange").ok())
                .and_then(|o| o.as_i64().ok())
                .is_none_or(|value| value != 0);
            let raw = lzw::decode(input, early_change, max_output)?;
            Predictor::from_params(params)?.apply(raw, max_output)
        }
        b"BrotliDecode" => {
            // The same parameters as FlateDecode ("Brotli compression in
            // PDF", PDF Association).
            let raw = brotli_decode(input, max_output)?;
            Predictor::from_params(params)?.apply(raw, max_output)
        }
        b"ASCIIHexDecode" => ascii::hex_decode(input, max_output),
        b"ASCII85Decode" => ascii::ascii85_decode(input, max_output),
        b"RunLengthDecode" => runlength::decode(input, max_output),
        // After decryption a /Crypt filter is the identity transform.
        b"Crypt" => Ok(input.to_vec()),
        _ => Err(Error::Unsupported("unknown stream filter")),
    }
}

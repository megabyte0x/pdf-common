//! Recognition of one text line image.
//!
//! The line is scaled to the network's input height (keeping its aspect
//! ratio), its black and white levels are estimated from the local minima
//! and maxima of the middle row, and the pixels are mapped so that black is
//! -1 and white is +1 before quantization to signed bytes.

use crate::OcrError;
use crate::decode::{self, DecodedChar};
use crate::image::GrayImage;
use crate::lexicon::Lexicon;
use crate::model::Model;
use crate::model::network::Layer;
use crate::net::{self, Plane};
use crate::preprocess::resize;

/// How network outputs are turned into characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoder {
    /// The most likely class at each timestep (fastest).
    Greedy,
    /// Beam search over code sequences with the given beam width (1 to 64).
    Beam(u8),
}

impl Default for Decoder {
    fn default() -> Self {
        Self::Beam(8)
    }
}

/// Characters of one line and how timesteps map to pixels of the line
/// image.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LineResult {
    pub(crate) chars: Vec<DecodedChar>,
    /// Width in line-image pixels of one timestep.
    pub(crate) pixels_per_step: f32,
}

/// Recognises the text in `line` (a crop around one line of text), optionally
/// guiding beam search with `lexicon`.
pub(crate) fn recognize_line(
    model: &Model,
    line: &GrayImage,
    decoder: Decoder,
    lexicon: Option<&Lexicon>,
) -> Result<LineResult, OcrError> {
    let height = model.network.input_height;
    let scale = height as f32 / line.height() as f32;
    let width = ((line.width() as f32 * scale).round() as u32).max(1);
    let scaled = resize(line, width, height as u32);
    let input = input_plane(&scaled)?;
    let Layer::Series(layers) = &model.network.body else {
        return Err(OcrError::Invalid("network body"));
    };
    let Some((Layer::FullyConnected(_, output_weights), hidden)) = layers.split_last() else {
        return Err(OcrError::Invalid("network output layer"));
    };
    let mut plane = input;
    for layer in hidden {
        plane = net::forward(layer, plane)?;
    }
    let probs = net::softmax(&plane, output_weights)?;
    let classes = model.network.classes;
    let chars = match decoder {
        Decoder::Greedy => decode::decode_greedy(&probs, classes, model.null_code, &model.recoder),
        Decoder::Beam(width) => decode::decode_beam_with_lexicon(
            &probs,
            classes,
            model.null_code,
            &model.recoder,
            usize::from(width.clamp(1, 64)),
            lexicon.map(|lex| (lex, &model.unicharset)),
        ),
    };
    let reduction = x_reduction(&model.network.body, false) as f32;
    Ok(LineResult {
        chars,
        pixels_per_step: reduction / scale,
    })
}

/// Converts a scaled line to the network input.
fn input_plane(scaled: &GrayImage) -> Result<Plane, OcrError> {
    let (black, white) = black_white(scaled);
    let contrast = if white > black {
        (white - black) / 2.0
    } else {
        1.0
    };
    let mut plane = Plane::zeros(scaled.height() as usize, scaled.width() as usize, 1)?;
    for (dst, &p) in plane.data.iter_mut().zip(scaled.pixels()) {
        let value = (f32::from(p) - black) / contrast - 1.0;
        *dst = (value * 128.0).round().clamp(-127.0, 127.0) as i8;
    }
    Ok(plane)
}

/// Black and white levels: the first quartile of the local minima and the
/// third quartile of the local maxima along the middle row.
fn black_white(image: &GrayImage) -> (f32, f32) {
    let row = image.row(image.height() / 2);
    let mut minima = Vec::new();
    let mut maxima = Vec::new();
    for window in row.windows(3) {
        let (prev, curr, next) = (window[0], window[1], window[2]);
        if (curr < prev && curr <= next) || (curr <= prev && curr < next) {
            minima.push(curr);
        }
        if (curr > prev && curr >= next) || (curr >= prev && curr > next) {
            maxima.push(curr);
        }
    }
    let black = quantile(&mut minima, 0.25).unwrap_or(0.0);
    let white = quantile(&mut maxima, 0.75).unwrap_or(255.0);
    (black, white)
}

fn quantile(values: &mut [u8], fraction: f32) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let index = ((values.len() - 1) as f32 * fraction).round() as usize;
    Some(f32::from(values[index]))
}

/// How many input columns one output timestep covers.
fn x_reduction(layer: &Layer, transposed: bool) -> usize {
    match layer {
        Layer::Series(children) => children
            .iter()
            .map(|c| x_reduction(c, transposed))
            .product(),
        Layer::Parallel(children) => children.first().map_or(1, |c| x_reduction(c, transposed)),
        Layer::Reversed(flip, child) => {
            let t = transposed ^ (*flip == crate::model::network::Flip::Transpose);
            x_reduction(child, t)
        }
        Layer::Maxpool { x, y } | Layer::Reconfig { x, y } => {
            if transposed {
                *y
            } else {
                *x
            }
        }
        Layer::Convolve { .. } | Layer::FullyConnected(..) | Layer::Lstm(_) => 1,
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    #[test]
    fn black_and_white_levels_of_a_stripe_pattern() {
        let mut pixels = Vec::new();
        for x in 0..40 {
            pixels.push(if x % 4 == 0 { 20 } else { 230 });
        }
        let img = GrayImage::from_parts(40, 1, pixels);
        let (black, white) = black_white(&img);
        assert_eq!((black, white), (20.0, 230.0));
        let flat = GrayImage::from_parts(5, 1, vec![9; 5]);
        assert_eq!(black_white(&flat), (0.0, 255.0));
    }

    #[test]
    fn input_maps_black_to_minus_one() {
        let pixels: Vec<u8> = (0..36).map(|x| if x % 3 == 0 { 0 } else { 255 }).collect();
        let img = GrayImage::from_parts(36, 1, pixels);
        let plane = input_plane(&img).expect("small plane");
        assert_eq!(plane.data[0], -127);
        assert_eq!(plane.data[1], 127);
    }
}

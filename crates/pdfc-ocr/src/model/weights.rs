//! Weight matrices, held as signed 8-bit integers with one scale per row.
//!
//! The serialized form begins with a mode byte: bit 0 marks 8-bit integer
//! weights, bit 2 marks Adam training state and bit 7 marks the current
//! (double precision) layout; older layouts are not supported. Integer
//! matrices hold the row and column counts (32-bit each, the last column
//! being the bias), one padding element, the weights row by row, then a
//! count and one 64-bit float scale per row. Float matrices hold the counts,
//! a padding element and 64-bit floats, followed by training state when the
//! layer was saved in training mode; they are quantized here to 8 bits per
//! weight with one scale per row, as the integer models are.

use super::reader::Reader;
use crate::OcrError;

/// Mode bit: weights are stored as signed bytes.
const MODE_INT8: u8 = 1;
/// Mode bit: Adam optimizer state follows (training only).
const MODE_ADAM: u8 = 4;
/// Mode bit: the current serialization layout.
const MODE_CURRENT: u8 = 128;

/// Columns are padded to a multiple of this, so kernels can work on whole
/// blocks; the padding weights are zero.
pub(crate) const COLUMN_BLOCK: usize = 16;

/// Rows are grouped in blocks of this many for the kernels' panel layout.
pub(crate) const ROW_BLOCK: usize = 16;

/// Largest magnitude of a quantized weight or activation.
pub(crate) const INT8_SCALE: f32 = 127.0;

/// One layer's weights: `rows` outputs, each a dot product over `cols`
/// inputs plus a bias.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Weights {
    rows: usize,
    cols: usize,
    stride: usize,
    data: Vec<i8>,
    /// Bias of each row, already multiplied by [`INT8_SCALE`]; zero-padded
    /// to a whole number of row blocks.
    bias: Vec<i32>,
    /// Per-row factor that turns an integer dot product into a float:
    /// the stored scale divided by [`INT8_SCALE`]; padded like `bias`.
    scale: Vec<f32>,
    /// The weights again, in the order the kernels read them: for each
    /// block of [`ROW_BLOCK`] rows and each pair of columns, the two
    /// weights of every row of the block in turn (missing rows are zero).
    panel: Vec<i8>,
    /// The weights in the order of the byte dot-product kernel: for each
    /// block of [`ROW_BLOCK`] rows and each group of four columns, the four
    /// weights of every row of the block in turn (missing rows are zero).
    quad_panel: Vec<i8>,
    /// Per row, the bias minus 128 times the sum of the row's weights, in
    /// integer dot-product units; padded like `bias`. A kernel that adds
    /// 128 to every input (to make it unsigned) starts from this value
    /// and ends with the same sum as one that does not.
    unsigned_offset: Vec<i32>,
}

impl Weights {
    /// Reads one matrix; `training` says whether training state follows a
    /// float matrix; `weights_left` is the remaining weight budget.
    pub(crate) fn parse(
        reader: &mut Reader<'_>,
        training: bool,
        width_max: u32,
        weights_left: &mut u64,
    ) -> Result<Self, OcrError> {
        let mode = reader.u8("weight mode")?;
        if mode & MODE_CURRENT == 0 {
            return Err(OcrError::Unsupported("weight layout older than version 4"));
        }
        let rows = reader.count("weight rows", width_max)? as usize;
        let cols_with_bias = reader.count("weight columns", width_max.saturating_add(1))? as usize;
        if rows == 0 || cols_with_bias == 0 {
            return Err(OcrError::Invalid("empty weight matrix"));
        }
        let count = (rows * cols_with_bias) as u64;
        if count > *weights_left {
            return Err(OcrError::LimitExceeded {
                what: "network weight count",
                value: count,
                limit: *weights_left,
            });
        }
        *weights_left -= count;
        if mode & MODE_INT8 != 0 {
            parse_int(reader, rows, cols_with_bias)
        } else {
            let weights = parse_float(reader, rows, cols_with_bias)?;
            if training {
                skip_float_matrix(reader, rows, cols_with_bias)?;
                if mode & MODE_ADAM != 0 {
                    skip_float_matrix(reader, rows, cols_with_bias)?;
                }
            }
            Ok(weights)
        }
    }

    /// Builds integer weights from rows of `cols + 1` values (the bias
    /// last) and per-row stored scales.
    pub(crate) fn from_int_rows(
        rows: usize,
        cols_with_bias: usize,
        values: &[i8],
        scales: &[f64],
    ) -> Self {
        assert!(
            cols_with_bias >= 1 && values.len() == rows * cols_with_bias && scales.len() == rows
        );
        let cols = cols_with_bias - 1;
        let stride = cols.div_ceil(COLUMN_BLOCK).max(1) * COLUMN_BLOCK;
        let mut data = vec![0i8; rows * stride];
        let mut bias = Vec::with_capacity(rows);
        for (row, src) in values.chunks_exact(cols_with_bias).enumerate() {
            data[row * stride..row * stride + cols].copy_from_slice(&src[..cols]);
            bias.push(i32::from(src[cols]) * INT8_SCALE as i32);
        }
        let scale = scales
            .iter()
            .map(|&s| (s / f64::from(INT8_SCALE)) as f32)
            .collect();
        Self::assemble(rows, cols, data, bias, scale)
    }

    /// Completes a matrix from row-major `data` (rows `stride` long) and
    /// per-row bias and scale: pads them and builds the panel.
    fn assemble(
        rows: usize,
        cols: usize,
        data: Vec<i8>,
        mut bias: Vec<i32>,
        mut scale: Vec<f32>,
    ) -> Self {
        let stride = cols.div_ceil(COLUMN_BLOCK).max(1) * COLUMN_BLOCK;
        assert!(data.len() == rows * stride && bias.len() == rows && scale.len() == rows);
        let rows_padded = rows.div_ceil(ROW_BLOCK) * ROW_BLOCK;
        bias.resize(rows_padded, 0);
        scale.resize(rows_padded, 0.0);
        let mut panel = vec![0i8; rows_padded * stride];
        // Only the x86-64 byte dot-product kernel reads the quad panel;
        // other targets don't build it.
        let build_quad = cfg!(target_arch = "x86_64");
        let mut quad_panel = if build_quad {
            vec![0i8; rows_padded * stride]
        } else {
            Vec::new()
        };
        let mut unsigned_offset = bias.clone();
        for (row, src) in data.chunks_exact(stride).enumerate() {
            let (block, lane) = (row / ROW_BLOCK, row % ROW_BLOCK);
            for (pair, weights) in src.as_chunks::<2>().0.iter().enumerate() {
                let at = ((block * stride / 2 + pair) * ROW_BLOCK + lane) * 2;
                panel[at..at + 2].copy_from_slice(weights);
            }
            if build_quad {
                for (quad, weights) in src.as_chunks::<4>().0.iter().enumerate() {
                    let at = ((block * stride / 4 + quad) * ROW_BLOCK + lane) * 4;
                    quad_panel[at..at + 4].copy_from_slice(weights);
                }
            }
            let sum: i32 = src.iter().map(|&w| i32::from(w)).sum();
            unsigned_offset[row] = bias[row].wrapping_sub(sum.wrapping_mul(128));
        }
        Self {
            rows,
            cols,
            stride,
            data,
            bias,
            scale,
            panel,
            quad_panel,
            unsigned_offset,
        }
    }

    /// Number of outputs.
    pub(crate) fn rows(&self) -> usize {
        self.rows
    }

    /// Number of inputs, excluding the bias.
    pub(crate) fn cols(&self) -> usize {
        self.cols
    }

    /// Row length in memory: `cols` rounded up to [`COLUMN_BLOCK`].
    pub(crate) fn stride(&self) -> usize {
        self.stride
    }

    /// All rows, each `stride` long and zero-padded.
    pub(crate) fn data(&self) -> &[i8] {
        &self.data
    }

    /// Per-row bias in integer dot-product units.
    pub(crate) fn bias(&self) -> &[i32] {
        &self.bias[..self.rows]
    }

    /// Per-row factor from integer dot product to float.
    pub(crate) fn scale(&self) -> &[f32] {
        &self.scale[..self.rows]
    }

    /// [`Self::bias`] zero-padded to a whole number of row blocks.
    pub(crate) fn bias_padded(&self) -> &[i32] {
        &self.bias
    }

    /// [`Self::scale`] zero-padded to a whole number of row blocks.
    pub(crate) fn scale_padded(&self) -> &[f32] {
        &self.scale
    }

    /// The panel layout described on the field: `stride / 2` pairs of
    /// columns per block, [`ROW_BLOCK`] rows of two bytes per pair.
    pub(crate) fn panel(&self) -> &[i8] {
        &self.panel
    }

    /// The layout described on `quad_panel`: `stride / 4` groups of four
    /// columns per block, [`ROW_BLOCK`] rows of four bytes per group.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn quad_panel(&self) -> &[i8] {
        &self.quad_panel
    }

    /// The per-row starting sums described on `unsigned_offset`, padded to
    /// a whole number of row blocks.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn unsigned_offset(&self) -> &[i32] {
        &self.unsigned_offset
    }

    /// Splits the columns at `at`: the left part keeps the bias, the right
    /// part gets a zero bias; both keep the row scales. Used to separate an
    /// LSTM's input weights from its recurrent weights.
    pub(crate) fn split_columns(&self, at: usize) -> (Self, Self) {
        assert!(at > 0 && at < self.cols);
        let part = |start: usize, cols: usize, bias: Vec<i32>| {
            let stride = cols.div_ceil(COLUMN_BLOCK).max(1) * COLUMN_BLOCK;
            let mut data = vec![0i8; self.rows * stride];
            for row in 0..self.rows {
                let src = &self.data[row * self.stride + start..row * self.stride + start + cols];
                data[row * stride..row * stride + cols].copy_from_slice(src);
            }
            Self::assemble(self.rows, cols, data, bias, self.scale().to_vec())
        };
        (
            part(0, at, self.bias().to_vec()),
            part(at, self.cols - at, vec![0; self.rows]),
        )
    }

    /// Stacks matrices with the same column count into one, so several
    /// gates can be computed in one pass over the input.
    pub(crate) fn stack(parts: &[&Self]) -> Self {
        assert_ne!(parts.len(), 0);
        let cols = parts[0].cols;
        let stride = parts[0].stride;
        assert!(parts.iter().all(|p| p.cols == cols && p.stride == stride));
        let (mut rows, mut data, mut bias, mut scale) = (0, Vec::new(), Vec::new(), Vec::new());
        for part in parts {
            rows += part.rows;
            data.extend_from_slice(&part.data);
            bias.extend_from_slice(part.bias());
            scale.extend_from_slice(part.scale());
        }
        Self::assemble(rows, cols, data, bias, scale)
    }
}

fn parse_int(
    reader: &mut Reader<'_>,
    rows: usize,
    cols_with_bias: usize,
) -> Result<Weights, OcrError> {
    let _padding = reader.i8("weight padding")?;
    let bytes = reader.take(rows * cols_with_bias, "integer weights")?;
    let values: Vec<i8> = bytes.iter().map(|&b| b as i8).collect();
    let scale_count = reader.u32("weight scale count")?;
    if scale_count as usize != rows {
        return Err(OcrError::Invalid(
            "weight scale count differs from the row count",
        ));
    }
    let mut scales = Vec::with_capacity(rows);
    for _ in 0..rows {
        let scale = reader.f64("weight scales")?;
        if !scale.is_finite() || scale < 0.0 {
            return Err(OcrError::Invalid("weight scale"));
        }
        scales.push(scale);
    }
    Ok(Weights::from_int_rows(
        rows,
        cols_with_bias,
        &values,
        &scales,
    ))
}

fn parse_float(
    reader: &mut Reader<'_>,
    rows: usize,
    cols_with_bias: usize,
) -> Result<Weights, OcrError> {
    let _padding = reader.f64("weight padding")?;
    let mut values = vec![0i8; rows * cols_with_bias];
    let mut scales = Vec::with_capacity(rows);
    let mut row_values = vec![0f64; cols_with_bias];
    for row in 0..rows {
        for value in &mut row_values {
            *value = reader.f64("float weights")?;
            if !value.is_finite() {
                return Err(OcrError::Invalid("weight is not finite"));
            }
        }
        let max_abs = row_values.iter().fold(0f64, |m, v| m.max(v.abs()));
        let scale = max_abs / f64::from(INT8_SCALE);
        for (dst, &v) in values[row * cols_with_bias..(row + 1) * cols_with_bias]
            .iter_mut()
            .zip(&row_values)
        {
            *dst = if scale > 0.0 {
                (v / scale).round().clamp(-127.0, 127.0) as i8
            } else {
                0
            };
        }
        scales.push(scale);
    }
    Ok(Weights::from_int_rows(
        rows,
        cols_with_bias,
        &values,
        &scales,
    ))
}

fn skip_float_matrix(
    reader: &mut Reader<'_>,
    rows: usize,
    cols_with_bias: usize,
) -> Result<(), OcrError> {
    let stored_rows = reader.u32("training state rows")? as usize;
    let stored_cols = reader.u32("training state columns")? as usize;
    if stored_rows != rows || stored_cols != cols_with_bias {
        return Err(OcrError::Invalid("training state shape"));
    }
    reader.take(8 * (1 + rows * cols_with_bias), "training state")?;
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
pub(crate) mod tests {
    use super::*;

    /// Serializes an integer matrix in the model's format.
    pub(crate) fn int_matrix_bytes(
        rows: usize,
        cols_with_bias: usize,
        values: &[i8],
        scale: f64,
    ) -> Vec<u8> {
        let mut out = vec![MODE_INT8 | MODE_CURRENT];
        out.extend_from_slice(&(rows as u32).to_le_bytes());
        out.extend_from_slice(&(cols_with_bias as u32).to_le_bytes());
        out.push(0);
        out.extend(values.iter().map(|&v| v as u8));
        out.extend_from_slice(&(rows as u32).to_le_bytes());
        for _ in 0..rows {
            out.extend_from_slice(&scale.to_le_bytes());
        }
        out
    }

    #[test]
    fn int_matrix_round_trip() {
        let bytes = int_matrix_bytes(2, 3, &[1, -2, 3, 4, 5, -6], 0.5);
        let mut budget = 100;
        let w = Weights::parse(&mut Reader::new(&bytes), false, 64, &mut budget).expect("valid");
        assert_eq!((w.rows(), w.cols(), w.stride()), (2, 2, COLUMN_BLOCK));
        assert_eq!(&w.data()[..2], &[1, -2]);
        assert_eq!(&w.data()[COLUMN_BLOCK..COLUMN_BLOCK + 2], &[4, 5]);
        assert_eq!(w.bias(), &[3 * 127, -6 * 127]);
        assert!((w.scale()[0] - 0.5 / 127.0).abs() < 1e-9);
        assert_eq!(budget, 94);
    }

    #[test]
    fn float_matrix_is_quantized() {
        let mut bytes = vec![MODE_CURRENT, 1, 0, 0, 0, 2, 0, 0, 0];
        for v in [0.0f64, 0.5, -1.0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let mut budget = 100;
        let w = Weights::parse(&mut Reader::new(&bytes), false, 64, &mut budget).expect("valid");
        assert_eq!(w.data()[0], 64);
        assert_eq!(w.bias(), &[-127 * 127]);
    }

    #[test]
    fn rejects_bad_matrices() {
        let mut budget = 100;
        assert!(Weights::parse(&mut Reader::new(&[1]), false, 64, &mut budget).is_err());
        let bytes = int_matrix_bytes(2, 3, &[1, -2, 3, 4, 5, -6], 0.5);
        let mut small = 5;
        assert!(Weights::parse(&mut Reader::new(&bytes), false, 64, &mut small).is_err());
        assert!(Weights::parse(&mut Reader::new(&bytes), false, 1, &mut budget).is_err());
        let mut bad_scale = bytes.clone();
        let n = bad_scale.len();
        bad_scale[n - 8..].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(Weights::parse(&mut Reader::new(&bad_scale), false, 64, &mut budget).is_err());
        for cut in 0..bytes.len() {
            let mut b = 100;
            assert!(Weights::parse(&mut Reader::new(&bytes[..cut]), false, 64, &mut b).is_err());
        }
    }
}

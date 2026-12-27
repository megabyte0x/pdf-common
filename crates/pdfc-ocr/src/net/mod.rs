//! Running the network: quantized activations flow between layers as
//! signed bytes (value / 127), weights are signed bytes with a float scale
//! per output, and the gate arithmetic of the LSTM cells is done in float.

pub(crate) mod activation;
mod conv;
mod kernel;
#[cfg(target_arch = "x86_64")]
mod kernel_avx2;
#[cfg(all(target_arch = "x86_64", pdfc_avx512))]
#[clippy::msrv = "1.89"]
mod kernel_vnni;

use activation::{logistic, logistic_slice, quantize_slice, tanh, tanh_slice};
pub(crate) use kernel::gemm;

use crate::OcrError;
use crate::model::network::{Activation, Flip, Layer, LstmWeights};
use crate::model::weights::Weights;

/// Largest activation plane, in bytes, that a layer may produce.
const PLANE_BYTES_MAX: usize = 1 << 30;
/// Limit on the LSTM cell state, as in the training code.
const STATE_CLIP: f32 = 100.0;
/// Most floats of gate or layer outputs buffered per batch.
const BATCH_FLOATS_MAX: usize = 1 << 18;
/// Most sequences advanced together by an LSTM layer.
const ROWS_BATCH_MAX: usize = 256;

/// A height x width grid of feature vectors, stored `[y][x][feature]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plane {
    pub(crate) height: usize,
    pub(crate) width: usize,
    pub(crate) depth: usize,
    pub(crate) data: Vec<i8>,
}

impl Plane {
    /// An all-zero plane, refusing absurd sizes.
    pub(crate) fn zeros(height: usize, width: usize, depth: usize) -> Result<Self, OcrError> {
        let bytes = height
            .checked_mul(width)
            .and_then(|n| n.checked_mul(depth))
            .filter(|&n| n <= PLANE_BYTES_MAX)
            .ok_or(OcrError::LimitExceeded {
                what: "activation plane bytes",
                value: u64::MAX,
                limit: PLANE_BYTES_MAX as u64,
            })?;
        Ok(Self {
            height,
            width,
            depth,
            data: vec![0; bytes],
        })
    }

    fn at(&self, y: usize, x: usize) -> &[i8] {
        let start = (y * self.width + x) * self.depth;
        &self.data[start..start + self.depth]
    }

    fn at_mut(&mut self, y: usize, x: usize) -> &mut [i8] {
        let start = (y * self.width + x) * self.depth;
        &mut self.data[start..start + self.depth]
    }

    fn flipped(&self, flip: Flip) -> Self {
        let (height, width) = match flip {
            Flip::Transpose => (self.width, self.height),
            Flip::X | Flip::Y => (self.height, self.width),
        };
        let mut out = Self {
            height,
            width,
            depth: self.depth,
            data: vec![0; self.data.len()],
        };
        for y in 0..self.height {
            for x in 0..self.width {
                let (oy, ox) = match flip {
                    Flip::X => (y, self.width - 1 - x),
                    Flip::Y => (self.height - 1 - y, x),
                    Flip::Transpose => (x, y),
                };
                out.at_mut(oy, ox).copy_from_slice(self.at(y, x));
            }
        }
        out
    }
}

/// Runs `layer` on `input`. The final softmax is not handled here; see
/// [`softmax`].
pub(crate) fn forward(layer: &Layer, input: Plane) -> Result<Plane, OcrError> {
    match layer {
        Layer::Series(children) => series(children, input),
        Layer::Parallel(children) => parallel(children, &input),
        Layer::Reversed(flip, child) => {
            let output = forward(child, input.flipped(*flip))?;
            Ok(output.flipped(*flip))
        }
        Layer::Convolve { half_x, half_y } => convolve(&input, *half_x, *half_y),
        Layer::Maxpool { x, y } => pool(&input, *x, *y, true),
        Layer::Reconfig { x, y } => pool(&input, *x, *y, false),
        Layer::FullyConnected(activation, weights) => dense(&input, *activation, weights),
        Layer::Lstm(lstm) => lstm_forward(&input, lstm),
    }
}

/// Runs `children` in turn, fusing a convolution with the fully connected
/// layer that follows it when [`conv::fits`] allows.
fn series(children: &[Layer], input: Plane) -> Result<Plane, OcrError> {
    let mut value = input;
    let mut index = 0;
    while index < children.len() {
        if let (
            Layer::Convolve { half_x, half_y },
            Some(Layer::FullyConnected(activation, weights)),
        ) = (&children[index], children.get(index + 1))
            && *activation != Activation::Softmax
            && conv::fits(&value, *half_x, *half_y, weights)
        {
            value = conv::conv_dense(&value, *half_x, *half_y, *activation, weights)?;
            index += 2;
            continue;
        }
        value = forward(&children[index], value)?;
        index += 1;
    }
    Ok(value)
}

fn parallel(children: &[Layer], input: &Plane) -> Result<Plane, OcrError> {
    let outputs = children
        .iter()
        .map(|child| forward(child, input.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let first = outputs
        .first()
        .ok_or(OcrError::Invalid("empty parallel layer"))?;
    let (height, width) = (first.height, first.width);
    if outputs
        .iter()
        .any(|o| o.height != height || o.width != width)
    {
        return Err(OcrError::Unsupported(
            "parallel branches change the grid differently",
        ));
    }
    let depth = outputs.iter().map(|o| o.depth).sum();
    let mut out = Plane::zeros(height, width, depth)?;
    for y in 0..height {
        for x in 0..width {
            let mut offset = 0;
            for o in &outputs {
                out.at_mut(y, x)[offset..offset + o.depth].copy_from_slice(o.at(y, x));
                offset += o.depth;
            }
        }
    }
    Ok(out)
}

/// Stacks each position's neighbourhood (x outer, y inner); positions
/// outside the grid contribute zeros.
fn convolve(input: &Plane, half_x: usize, half_y: usize) -> Result<Plane, OcrError> {
    let depth = input.depth;
    let window_y = 2 * half_y + 1;
    let mut out = Plane::zeros(
        input.height,
        input.width,
        depth * (2 * half_x + 1) * window_y,
    )?;
    for y in 0..input.height {
        for x in 0..input.width {
            let dst = out.at_mut(y, x);
            for dx in 0..=2 * half_x {
                for dy in 0..window_y {
                    let (Some(sx), Some(sy)) =
                        ((x + dx).checked_sub(half_x), (y + dy).checked_sub(half_y))
                    else {
                        continue;
                    };
                    if sx < input.width && sy < input.height {
                        let offset = (dx * window_y + dy) * depth;
                        if depth == 1 {
                            // The common case (a gray image): a plain store
                            // is much cheaper than a one-byte copy call.
                            dst[offset] = input.data[sy * input.width + sx];
                        } else {
                            dst[offset..offset + depth].copy_from_slice(input.at(sy, sx));
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Maximum (`max`) or stacking (x outer, y inner) over `fx` by `fy`
/// blocks; partial blocks at the right and bottom edges are dropped.
fn pool(input: &Plane, fx: usize, fy: usize, max: bool) -> Result<Plane, OcrError> {
    assert!(fx >= 1 && fy >= 1);
    let depth = input.depth;
    let out_depth = if max { depth } else { depth * fx * fy };
    let mut out = Plane::zeros(input.height / fy, input.width / fx, out_depth)?;
    for oy in 0..out.height {
        for ox in 0..out.width {
            let dst = out.at_mut(oy, ox);
            if max {
                dst.fill(i8::MIN);
            }
            for dx in 0..fx {
                for dy in 0..fy {
                    let src = input.at(oy * fy + dy, ox * fx + dx);
                    if max {
                        for (d, &s) in dst.iter_mut().zip(src) {
                            *d = (*d).max(s);
                        }
                    } else {
                        let offset = (dx * fy + dy) * depth;
                        dst[offset..offset + depth].copy_from_slice(src);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Copies the feature vectors of positions `start..start + count` into
/// rows of `stride` bytes (the padding stays zero).
fn pack(plane: &Plane, start: usize, count: usize, stride: usize, packed: &mut [i8]) {
    let depth = plane.depth;
    debug_assert!(depth <= stride && packed.len() >= count * stride);
    let src = &plane.data[start * depth..(start + count) * depth];
    for (dst, features) in packed
        .chunks_exact_mut(stride)
        .zip(src.chunks_exact(depth.max(1)))
    {
        dst[..depth].copy_from_slice(features);
    }
}

/// How many positions to process per batch so that `per_position` floats
/// each stay within [`BATCH_FLOATS_MAX`].
fn batch_size(per_position: usize, total: usize) -> usize {
    (BATCH_FLOATS_MAX / per_position.max(1)).clamp(1, total.max(1))
}

fn dense(input: &Plane, activation: Activation, weights: &Weights) -> Result<Plane, OcrError> {
    if activation == Activation::Softmax {
        return Err(OcrError::Unsupported("softmax before the last layer"));
    }
    assert_eq!(input.depth, weights.cols());
    let rows = weights.rows();
    let mut out = Plane::zeros(input.height, input.width, rows)?;
    let positions = input.height * input.width;
    let batch = batch_size(rows, positions);
    let mut packed = vec![0i8; batch * weights.stride()];
    let mut pre = vec![0f32; batch * rows];
    for start in (0..positions).step_by(batch) {
        let count = batch.min(positions - start);
        pack(input, start, count, weights.stride(), &mut packed);
        let values = &mut pre[..count * rows];
        gemm(weights, &packed[..count * weights.stride()], count, values);
        match activation {
            Activation::Tanh => tanh_slice(values),
            Activation::Logistic => logistic_slice(values),
            _ => values.iter_mut().for_each(|v| *v = apply(activation, *v)),
        }
        quantize_slice(values, &mut out.data[start * rows..(start + count) * rows]);
    }
    Ok(out)
}

fn apply(activation: Activation, x: f32) -> f32 {
    match activation {
        Activation::Tanh => tanh(x),
        Activation::Logistic => logistic(x),
        Activation::Relu => x.max(0.0),
        Activation::Posclip => x.clamp(0.0, 1.0),
        Activation::Linear | Activation::Symclip | Activation::Softmax => x,
    }
}

/// Runs the LSTM along x on every row; a summarizing LSTM keeps only the
/// output of the last step of each row. Rows are independent sequences, so
/// a batch of rows advances together: the input part of the gates is
/// computed for a block of timesteps at once, the recurrent part one
/// timestep at a time for the whole batch.
fn lstm_forward(input: &Plane, lstm: &LstmWeights) -> Result<Plane, OcrError> {
    assert_eq!(input.depth, lstm.inputs);
    let (cells, gates) = (lstm.cells, 4 * lstm.cells);
    let out_width = if lstm.summary {
        input.width.min(1)
    } else {
        input.width
    };
    let mut out = Plane::zeros(input.height, out_width, cells)?;
    let rows_batch = batch_size(gates, input.height).min(ROWS_BATCH_MAX);
    for first_row in (0..input.height).step_by(rows_batch) {
        let rows = rows_batch.min(input.height - first_row);
        lstm_rows(input, lstm, first_row, rows, &mut out);
    }
    Ok(out)
}

/// Runs rows `first_row..first_row + rows` of [`lstm_forward`].
fn lstm_rows(input: &Plane, lstm: &LstmWeights, first_row: usize, rows: usize, out: &mut Plane) {
    let (cells, gates) = (lstm.cells, 4 * lstm.cells);
    let (stride_in, stride_rec) = (lstm.input_gates.stride(), lstm.recurrent_gates.stride());
    let steps_batch = batch_size(rows * gates, input.width);
    let mut packed = vec![0i8; steps_batch * rows * stride_in];
    let mut projected = vec![0f32; steps_batch * rows * gates];
    let mut recurrent = vec![0f32; rows * gates];
    let mut previous = vec![0i8; rows * stride_rec];
    let mut state = vec![0f32; rows * cells];
    let mut scratch = vec![0f32; cells];
    for first_step in (0..input.width).step_by(steps_batch) {
        let steps = steps_batch.min(input.width - first_step);
        for t in 0..steps {
            for r in 0..rows {
                let position = (first_row + r) * input.width + first_step + t;
                let offset = (t * rows + r) * stride_in;
                pack(
                    input,
                    position,
                    1,
                    stride_in,
                    &mut packed[offset..offset + stride_in],
                );
            }
        }
        let count = steps * rows;
        gemm(
            &lstm.input_gates,
            &packed[..count * stride_in],
            count,
            &mut projected[..count * gates],
        );
        for t in 0..steps {
            gemm(&lstm.recurrent_gates, &previous, rows, &mut recurrent);
            for r in 0..rows {
                let pre = &mut projected[(t * rows + r) * gates..(t * rows + r + 1) * gates];
                for (p, &q) in pre.iter_mut().zip(&recurrent[r * gates..(r + 1) * gates]) {
                    *p += q;
                }
                let h = &mut previous[r * stride_rec..r * stride_rec + cells];
                lstm_cells(pre, &mut state[r * cells..(r + 1) * cells], &mut scratch, h);
                if !lstm.summary {
                    out.at_mut(first_row + r, first_step + t).copy_from_slice(h);
                }
            }
        }
    }
    if lstm.summary && input.width > 0 {
        for r in 0..rows {
            out.at_mut(first_row + r, 0)
                .copy_from_slice(&previous[r * stride_rec..r * stride_rec + cells]);
        }
    }
}

/// One LSTM step from the stacked gate pre-activations (overwritten with
/// the gate values); `scratch` holds `cells` floats.
fn lstm_cells(pre: &mut [f32], state: &mut [f32], scratch: &mut [f32], out: &mut [i8]) {
    let cells = state.len();
    debug_assert_eq!(pre.len(), 4 * cells);
    let (cell_in, rest) = pre.split_at_mut(cells);
    let (gates, gate_out) = rest.split_at_mut(2 * cells);
    tanh_slice(cell_in);
    logistic_slice(gates);
    logistic_slice(gate_out);
    let (gate_in, gate_forget) = gates.split_at(cells);
    for c in 0..cells {
        let s =
            (state[c] * gate_forget[c] + cell_in[c] * gate_in[c]).clamp(-STATE_CLIP, STATE_CLIP);
        state[c] = s;
        scratch[c] = s;
    }
    tanh_slice(scratch);
    for (s, &g) in scratch.iter_mut().zip(gate_out.iter()) {
        *s *= g;
    }
    quantize_slice(scratch, out);
}

/// The final layer: per-timestep probabilities over the classes, from a
/// one-row plane. Returns `width * classes` values.
pub(crate) fn softmax(input: &Plane, weights: &Weights) -> Result<Vec<f32>, OcrError> {
    if input.height > 1 {
        return Err(OcrError::Unsupported(
            "network output has more than one row",
        ));
    }
    assert_eq!(input.depth, weights.cols());
    let classes = weights.rows();
    let steps = if input.height == 0 { 0 } else { input.width };
    let mut out = vec![0f32; steps * classes];
    let batch = batch_size(classes, steps);
    let mut packed = vec![0i8; batch * weights.stride()];
    for start in (0..steps).step_by(batch) {
        let count = batch.min(steps - start);
        pack(input, start, count, weights.stride(), &mut packed);
        let values = &mut out[start * classes..(start + count) * classes];
        gemm(weights, &packed[..count * weights.stride()], count, values);
    }
    for probs in out.chunks_exact_mut(classes.max(1)) {
        let max = probs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut total = 0f32;
        for p in probs.iter_mut() {
            *p = (*p - max).exp();
            total += *p;
        }
        for p in probs.iter_mut() {
            *p /= total;
        }
    }
    Ok(out)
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

    fn plane(height: usize, width: usize, depth: usize) -> Plane {
        let mut p = Plane::zeros(height, width, depth).unwrap_or_else(|_| unreachable!());
        for (i, v) in p.data.iter_mut().enumerate() {
            *v = (i % 100) as i8;
        }
        p
    }

    #[test]
    fn flips_are_their_own_inverse() {
        let p = plane(3, 5, 2);
        for flip in [Flip::X, Flip::Y, Flip::Transpose] {
            assert_eq!(p.flipped(flip).flipped(flip), p);
        }
        let t = p.flipped(Flip::Transpose);
        assert_eq!((t.height, t.width), (5, 3));
        assert_eq!(t.at(4, 2), p.at(2, 4));
    }

    #[test]
    fn convolution_stacks_neighbours() {
        let p = plane(2, 2, 1);
        let c = convolve(&p, 1, 1).unwrap_or_else(|_| unreachable!());
        assert_eq!(c.depth, 9);
        // Position (0,0): x offsets -1,0,1 outer; y offsets -1,0,1 inner.
        assert_eq!(c.at(0, 0), &[0, 0, 0, 0, 0, 2, 0, 1, 3]);
    }

    #[test]
    fn pooling_drops_partial_blocks() {
        let p = plane(4, 7, 1);
        let m = pool(&p, 3, 3, true).unwrap_or_else(|_| unreachable!());
        assert_eq!((m.height, m.width), (1, 2));
        assert_eq!(m.at(0, 0), &[16]);
        let r = pool(&p, 2, 2, false).unwrap_or_else(|_| unreachable!());
        assert_eq!((r.height, r.width, r.depth), (2, 3, 4));
        assert_eq!(r.at(0, 0), &[0, 7, 1, 8]);
    }

    #[test]
    fn oversized_planes_are_refused() {
        assert!(Plane::zeros(1 << 20, 1 << 20, 4).is_err());
        assert!(Plane::zeros(usize::MAX, 2, 1).is_err());
    }
}

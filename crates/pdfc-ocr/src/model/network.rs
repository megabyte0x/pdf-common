//! The network graph stored in the LSTM component.
//!
//! Every layer starts with a header: a type byte (0 followed by the type
//! name as a length-prefixed string, or directly a type number in older
//! files), a training-state byte, a backprop byte, 32-bit flags, input and
//! output widths and weight count, and a name string. Type-specific data
//! follows: container layers list their children (and optionally one
//! learning rate per child), the input layer its shape, convolutions their
//! half-window, pooling layers their factors, fully connected layers one
//! weight matrix and LSTM layers their gate matrices.

use super::reader::Reader;
use super::weights::Weights;
use crate::{Limits, OcrError};

/// Header flag: container layers store one learning rate per child.
const FLAG_LAYER_SPECIFIC_LR: i32 = 64;
/// Longest layer name or type name read.
const NAME_BYTES_MAX: u32 = 256;
/// Largest convolution half-window or pooling factor.
const WINDOW_MAX: i32 = 16;
/// Training-state byte that means weights are followed by training data.
const TRAINING_ENABLED: i8 = 1;

/// Non-linearity applied by a fully connected layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Activation {
    /// Hyperbolic tangent.
    Tanh,
    /// Logistic sigmoid.
    Logistic,
    /// Rectified linear, clipped to 1 by quantization.
    Relu,
    /// Identity, clipped to [-1, 1] by quantization.
    Linear,
    /// Clip to [0, 1].
    Posclip,
    /// Clip to [-1, 1].
    Symclip,
    /// Softmax over the outputs (only as the final layer).
    Softmax,
}

/// Which axes a reversing container flips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flip {
    /// Right to left.
    X,
    /// Bottom to top.
    Y,
    /// Swap x and y.
    Transpose,
}

/// One layer of the network.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Layer {
    /// Children applied in order.
    Series(Vec<Layer>),
    /// Children applied to the same input; outputs concatenated.
    Parallel(Vec<Layer>),
    /// The child sees a flipped or transposed input; its output is flipped
    /// back.
    Reversed(Flip, Box<Layer>),
    /// Stacks the `(2 * half_x + 1) * (2 * half_y + 1)` neighbourhood of
    /// each position into its features.
    Convolve { half_x: usize, half_y: usize },
    /// Maximum over `x` by `y` blocks.
    Maxpool { x: usize, y: usize },
    /// Stacks `x` by `y` blocks into the features.
    Reconfig { x: usize, y: usize },
    /// A dense layer applied at every position.
    FullyConnected(Activation, Weights),
    /// A one-dimensional LSTM along x; `summary` keeps only the last step.
    Lstm(Box<LstmWeights>),
}

/// Gate weights of an LSTM layer, stacked: cell input, input gate, forget
/// gate and output gate, each `cells` rows. The columns are split into the
/// part applied to the layer input (`inputs` columns, with the bias) and
/// the part applied to the previous output (`cells` columns).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LstmWeights {
    pub(crate) inputs: usize,
    pub(crate) cells: usize,
    pub(crate) summary: bool,
    pub(crate) input_gates: Weights,
    pub(crate) recurrent_gates: Weights,
}

/// A parsed network: its input height and the layers after the input.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Network {
    /// Height that line images are scaled to.
    pub(crate) input_height: usize,
    /// All layers after the input layer, as a series.
    pub(crate) body: Layer,
    /// Width of the final softmax.
    pub(crate) classes: usize,
}

/// Parsing state shared by the recursive calls.
struct Parser<'r, 'a> {
    reader: &'r mut Reader<'a>,
    limits: &'r Limits,
    layers: u32,
    weights_left: u64,
}

/// Header fields common to every layer.
struct Header {
    kind: Kind,
    training: bool,
    flags: i32,
    inputs: usize,
    outputs: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Input,
    Convolve,
    Maxpool,
    Parallel,
    Series,
    Reconfig,
    Reversed(Flip),
    Lstm { summary: bool },
    Dense(Activation),
}

impl Network {
    /// Parses the network at the start of `reader`.
    pub(crate) fn parse(reader: &mut Reader<'_>, limits: &Limits) -> Result<Self, OcrError> {
        let mut parser = Parser {
            reader,
            limits,
            layers: 0,
            weights_left: limits.weights_max,
        };
        let root = parser.layer(0)?;
        let (Layer::Series(children), Some(input_height)) = (root.layer, root.input_height) else {
            return Err(OcrError::Unsupported(
                "network does not start with an input layer",
            ));
        };
        let classes = match children.last() {
            Some(Layer::FullyConnected(Activation::Softmax, w)) => w.rows(),
            _ => return Err(OcrError::Unsupported("network does not end with a softmax")),
        };
        Ok(Self {
            input_height,
            body: Layer::Series(children),
            classes,
        })
    }
}

/// A parsed layer with the widths it was checked against.
struct Parsed {
    layer: Layer,
    inputs: usize,
    outputs: usize,
    /// Set when this layer is, or starts with, the input layer.
    input_height: Option<usize>,
}

impl Parser<'_, '_> {
    fn layer(&mut self, depth: u32) -> Result<Parsed, OcrError> {
        OcrError::check_limit(
            "network depth",
            u64::from(depth),
            u64::from(self.limits.network_depth_max.min(64)),
        )?;
        OcrError::check_limit(
            "network layer count",
            u64::from(self.layers) + 1,
            u64::from(self.limits.network_layers_max),
        )?;
        self.layers += 1;
        let header = self.header()?;
        match header.kind {
            Kind::Input if depth == 1 => self.input(&header),
            Kind::Input => Err(OcrError::Invalid("input layer inside the network")),
            Kind::Convolve => self.convolve(&header),
            Kind::Maxpool | Kind::Reconfig => self.pool(&header),
            Kind::Series | Kind::Parallel | Kind::Reversed(_) => self.container(&header, depth),
            Kind::Lstm { summary } => self.lstm(&header, summary),
            Kind::Dense(activation) => self.dense(&header, activation),
        }
    }

    fn header(&mut self) -> Result<Header, OcrError> {
        let type_byte = self.reader.i8("layer type")?;
        let kind = if type_byte == 0 {
            kind_from_name(self.reader.string("layer type name", NAME_BYTES_MAX)?)?
        } else {
            kind_from_number(type_byte)?
        };
        let training = self.reader.i8("layer training state")? == TRAINING_ENABLED;
        let _needs_backprop = self.reader.i8("layer backprop flag")?;
        let flags = self.reader.i32("layer flags")?;
        let width_max = self.limits.layer_width_max;
        let inputs = self.reader.count("layer input width", width_max)? as usize;
        let outputs = self.reader.count("layer output width", width_max)? as usize;
        let _weight_count = self.reader.i32("layer weight count")?;
        let _name = self.reader.string("layer name", NAME_BYTES_MAX)?;
        Ok(Header {
            kind,
            training,
            flags,
            inputs,
            outputs,
        })
    }

    fn input(&mut self, header: &Header) -> Result<Parsed, OcrError> {
        let _batch = self.reader.i32("input shape")?;
        let height = self.reader.i32("input shape")?;
        let _width = self.reader.i32("input shape")?;
        let depth = self.reader.i32("input shape")?;
        let _loss = self.reader.i32("input shape")?;
        if depth != 1 {
            return Err(OcrError::Unsupported(
                "colour or one-dimensional network input",
            ));
        }
        if height < 8
            || height as u32 > self.limits.layer_width_max
            || height as usize != header.inputs
        {
            return Err(OcrError::Unsupported("network input height"));
        }
        Ok(Parsed {
            layer: Layer::Series(Vec::new()),
            inputs: header.inputs,
            outputs: 1,
            input_height: Some(height as usize),
        })
    }

    fn convolve(&mut self, header: &Header) -> Result<Parsed, OcrError> {
        let half_x = self.window("convolution half-width", 0)?;
        let half_y = self.window("convolution half-height", 0)?;
        let expected = header.inputs * (2 * half_x + 1) * (2 * half_y + 1);
        expect_width(header.outputs, expected)?;
        Ok(leaf(Layer::Convolve { half_x, half_y }, header))
    }

    fn pool(&mut self, header: &Header) -> Result<Parsed, OcrError> {
        let x = self.window("pooling width", 1)?;
        let y = self.window("pooling height", 1)?;
        let layer = if header.kind == Kind::Maxpool {
            expect_width(header.outputs, header.inputs)?;
            Layer::Maxpool { x, y }
        } else {
            expect_width(header.outputs, header.inputs * x * y)?;
            Layer::Reconfig { x, y }
        };
        Ok(leaf(layer, header))
    }

    fn window(&mut self, what: &'static str, min: i32) -> Result<usize, OcrError> {
        let value = self.reader.i32(what)?;
        if !(min..=WINDOW_MAX).contains(&value) {
            return Err(OcrError::Invalid(what));
        }
        Ok(value as usize)
    }

    fn container(&mut self, header: &Header, depth: u32) -> Result<Parsed, OcrError> {
        // The fixed header fields occupy three bytes and five 32-bit words.
        const HEADER_BYTES_MIN: usize = 3 + 5 * 4;
        let count = self
            .reader
            .count("child count", self.limits.network_layers_max)?;
        OcrError::check_limit(
            "network layer count",
            u64::from(self.layers) + u64::from(count),
            u64::from(self.limits.network_layers_max),
        )?;
        if count as usize > self.reader.remaining() / HEADER_BYTES_MIN {
            return Err(OcrError::Truncated("child layer headers"));
        }
        let mut children = Vec::with_capacity((count as usize).min(256));
        for _ in 0..count {
            children.push(self.layer(depth + 1)?);
        }
        if header.flags & FLAG_LAYER_SPECIFIC_LR != 0 {
            let rates = self
                .reader
                .count("learning rate count", self.limits.network_layers_max)?;
            let bytes = (rates as usize)
                .checked_mul(4)
                .ok_or(OcrError::Invalid("learning rate count"))?;
            self.reader.take(bytes, "learning rates")?;
        }
        match header.kind {
            Kind::Series => series(children, header),
            Kind::Parallel => parallel(children, header),
            Kind::Reversed(flip) => {
                let [child]: [Parsed; 1] = children
                    .try_into()
                    .map_err(|_| OcrError::Invalid("reversing layer needs one child"))?;
                expect_width(child.inputs, header.inputs)?;
                expect_width(child.outputs, header.outputs)?;
                Ok(leaf(Layer::Reversed(flip, Box::new(child.layer)), header))
            }
            _ => Err(OcrError::Invalid("layer type")),
        }
    }

    fn dense(&mut self, header: &Header, activation: Activation) -> Result<Parsed, OcrError> {
        let weights = self.weights(header.training)?;
        expect_width(weights.rows(), header.outputs)?;
        expect_width(weights.cols(), header.inputs)?;
        Ok(leaf(Layer::FullyConnected(activation, weights), header))
    }

    fn lstm(&mut self, header: &Header, summary: bool) -> Result<Parsed, OcrError> {
        let combined =
            self.reader
                .count("LSTM combined width", self.limits.layer_width_max)? as usize;
        let cells = header.outputs;
        if combined == header.inputs + 2 * cells {
            return Err(OcrError::Unsupported("two-dimensional LSTM"));
        }
        expect_width(combined, header.inputs + cells)?;
        let mut gates = Vec::with_capacity(4);
        for _ in 0..4 {
            let w = self.weights(header.training)?;
            expect_width(w.rows(), cells)?;
            expect_width(w.cols(), combined)?;
            gates.push(w);
        }
        if header.inputs == 0 || cells == 0 {
            return Err(OcrError::Invalid("empty LSTM layer"));
        }
        let stacked = Weights::stack(&gates.iter().collect::<Vec<_>>());
        let (input_gates, recurrent_gates) = stacked.split_columns(header.inputs);
        let lstm = LstmWeights {
            inputs: header.inputs,
            cells,
            summary,
            input_gates,
            recurrent_gates,
        };
        Ok(leaf(Layer::Lstm(Box::new(lstm)), header))
    }

    fn weights(&mut self, training: bool) -> Result<Weights, OcrError> {
        Weights::parse(
            self.reader,
            training,
            self.limits.layer_width_max,
            &mut self.weights_left,
        )
    }
}

fn leaf(layer: Layer, header: &Header) -> Parsed {
    Parsed {
        layer,
        inputs: header.inputs,
        outputs: header.outputs,
        input_height: None,
    }
}

fn expect_width(found: usize, expected: usize) -> Result<(), OcrError> {
    if found != expected {
        return Err(OcrError::Invalid("layer widths do not chain"));
    }
    Ok(())
}

fn series(children: Vec<Parsed>, header: &Header) -> Result<Parsed, OcrError> {
    let mut input_height = None;
    let mut width = header.inputs;
    let mut layers = Vec::with_capacity(children.len());
    for (index, child) in children.into_iter().enumerate() {
        if let Some(height) = child.input_height {
            if index != 0 {
                return Err(OcrError::Invalid("input layer inside the network"));
            }
            input_height = Some(height);
            width = child.outputs;
            continue;
        }
        expect_width(child.inputs, width)?;
        width = child.outputs;
        layers.push(child.layer);
    }
    if layers.is_empty() {
        return Err(OcrError::Invalid("empty series"));
    }
    expect_width(width, header.outputs)?;
    Ok(Parsed {
        layer: Layer::Series(layers),
        inputs: header.inputs,
        outputs: header.outputs,
        input_height,
    })
}

fn parallel(children: Vec<Parsed>, header: &Header) -> Result<Parsed, OcrError> {
    if children.is_empty() || children.iter().any(|c| c.input_height.is_some()) {
        return Err(OcrError::Invalid("parallel layer children"));
    }
    let mut total = 0usize;
    for child in &children {
        expect_width(child.inputs, header.inputs)?;
        total += child.outputs;
    }
    expect_width(total, header.outputs)?;
    let layers = children.into_iter().map(|c| c.layer).collect();
    Ok(leaf(Layer::Parallel(layers), header))
}

fn kind_from_name(name: &str) -> Result<Kind, OcrError> {
    Ok(match name {
        "Input" => Kind::Input,
        "Convolve" => Kind::Convolve,
        "Maxpool" => Kind::Maxpool,
        "Parallel" | "ParBidiLSTM" | "DepParUDLSTM" | "Par2dLSTM" => Kind::Parallel,
        "Series" => Kind::Series,
        "Reconfig" => Kind::Reconfig,
        "RTLReversed" => Kind::Reversed(Flip::X),
        "TTBReversed" => Kind::Reversed(Flip::Y),
        "XYTranspose" => Kind::Reversed(Flip::Transpose),
        "LSTM" => Kind::Lstm { summary: false },
        "SummLSTM" => Kind::Lstm { summary: true },
        "Logistic" => Kind::Dense(Activation::Logistic),
        "LinLogistic" => Kind::Dense(Activation::Posclip),
        "LinTanh" => Kind::Dense(Activation::Symclip),
        "Tanh" => Kind::Dense(Activation::Tanh),
        "Relu" => Kind::Dense(Activation::Relu),
        "Linear" => Kind::Dense(Activation::Linear),
        "Softmax" => Kind::Dense(Activation::Softmax),
        _ => return Err(OcrError::Unsupported("network layer type")),
    })
}

/// Older files store the type as its position in the same list of types.
fn kind_from_number(number: i8) -> Result<Kind, OcrError> {
    const NAMES: [&str; 23] = [
        "",
        "Input",
        "Convolve",
        "Maxpool",
        "Parallel",
        "Replicated",
        "ParBidiLSTM",
        "DepParUDLSTM",
        "Par2dLSTM",
        "Series",
        "Reconfig",
        "RTLReversed",
        "TTBReversed",
        "XYTranspose",
        "LSTM",
        "SummLSTM",
        "Logistic",
        "LinLogistic",
        "LinTanh",
        "Tanh",
        "Relu",
        "Linear",
        "Softmax",
    ];
    let index = usize::try_from(number).map_err(|_| OcrError::Invalid("layer type number"))?;
    kind_from_name(NAMES.get(index).copied().unwrap_or(""))
}

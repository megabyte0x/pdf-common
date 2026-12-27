//! Loading Tesseract `.traineddata` LSTM models.
//!
//! The format was worked out from the files themselves (`tessdata_fast` and
//! `tessdata_best`, Apache-2.0) and is described in each submodule. Only the
//! LSTM recognizer, its unicharset and its recoder are read; the
//! dictionaries and the legacy-engine components are ignored.

mod container;
pub(crate) mod network;
mod reader;
pub(crate) mod recoder;
pub(crate) mod unicharset;
pub(crate) mod weights;

use container::{
    COMPONENT_LSTM, COMPONENT_LSTM_RECODER, COMPONENT_LSTM_UNICHARSET, COMPONENT_VERSION, Container,
};
use network::Network;
use reader::Reader;
use recoder::Recoder;
use unicharset::Unicharset;

use crate::{Limits, OcrError};

/// Training flag: network outputs are recoder codes, not unichar ids.
const FLAG_RECODED: i32 = 64;
/// Longest network description string read.
const SPEC_BYTES_MAX: u32 = 4096;

/// A loaded recognition model: the LSTM network, its character set and
/// the mapping between the two.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub(crate) network: Network,
    pub(crate) unicharset: Unicharset,
    pub(crate) recoder: Recoder,
    /// Network output that means "no character here".
    pub(crate) null_code: u32,
    spec: String,
    version: String,
}

impl Model {
    /// Loads a model from the bytes of a `.traineddata` file, with the
    /// default [`Limits`].
    ///
    /// # Errors
    /// See [`Model::from_bytes_with`].
    pub fn from_bytes(data: &[u8]) -> Result<Self, OcrError> {
        Self::from_bytes_with(data, &Limits::default())
    }

    /// Loads a model from the bytes of a `.traineddata` file.
    ///
    /// # Errors
    /// [`OcrError::MissingComponent`] when the file holds no LSTM model
    /// (legacy-only files), [`OcrError::Unsupported`] for network layouts
    /// this crate cannot run, and [`OcrError::Truncated`],
    /// [`OcrError::Invalid`] or [`OcrError::LimitExceeded`] for damaged or
    /// oversized files.
    pub fn from_bytes_with(data: &[u8], limits: &Limits) -> Result<Self, OcrError> {
        OcrError::check_limit("model size", data.len() as u64, limits.model_bytes_max)?;
        let container = Container::parse(data)?;
        let lstm = container
            .component(COMPONENT_LSTM)
            .ok_or(OcrError::MissingComponent("LSTM"))?;
        let mut reader = Reader::new(lstm);
        let network = Network::parse(&mut reader, limits)?;
        let trailer = Trailer::parse(&mut reader)?;
        let unicharset_bytes = container
            .component(COMPONENT_LSTM_UNICHARSET)
            .ok_or(OcrError::MissingComponent("LSTM unicharset"))?;
        let unicharset = Unicharset::parse(unicharset_bytes, limits.unicharset_size_max)?;
        let classes = network.classes as u32;
        let null_code = u32::try_from(trailer.null_char)
            .ok()
            .filter(|&n| n < classes)
            .ok_or(OcrError::Invalid(
                "null character outside the network output",
            ))?;
        let recoder = if trailer.flags & FLAG_RECODED != 0 {
            let bytes = container
                .component(COMPONENT_LSTM_RECODER)
                .ok_or(OcrError::MissingComponent("LSTM recoder"))?;
            Recoder::parse(bytes, unicharset.len(), classes, null_code)?
        } else {
            identity_recoder(unicharset.len(), classes, null_code)?
        };
        if recoder.code_range() != classes {
            return Err(OcrError::Invalid(
                "network output width differs from the code range",
            ));
        }
        let version = container
            .component(COMPONENT_VERSION)
            .and_then(|v| std::str::from_utf8(v).ok())
            .unwrap_or("")
            .chars()
            .take(256)
            .collect();
        Ok(Self {
            network,
            unicharset,
            recoder,
            null_code,
            spec: trailer.spec,
            version,
        })
    }

    /// Height in pixels that text lines are scaled to before recognition.
    #[must_use]
    pub fn input_height(&self) -> usize {
        self.network.input_height
    }

    /// Number of network outputs per timestep (characters or codes plus
    /// the null output).
    #[must_use]
    pub fn output_classes(&self) -> usize {
        self.network.classes
    }

    /// Number of characters in the model's character set.
    #[must_use]
    pub fn charset_len(&self) -> usize {
        self.unicharset.len()
    }

    /// The network description string stored with the model, such as
    /// `[1,36,0,1Ct3,3,16Mp3,3Lfys48Lfx96Lrx96Lfx192O1c1]`.
    #[must_use]
    pub fn spec(&self) -> &str {
        &self.spec
    }

    /// The version string of the file, if it has one.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }
}

/// The fields stored after the network.
struct Trailer {
    spec: String,
    flags: i32,
    null_char: i32,
}

impl Trailer {
    fn parse(reader: &mut Reader<'_>) -> Result<Self, OcrError> {
        let spec = reader.string("network spec", SPEC_BYTES_MAX)?.to_owned();
        let flags = reader.i32("training flags")?;
        let _training_iteration = reader.i32("training iteration")?;
        let _sample_iteration = reader.i32("sample iteration")?;
        let null_char = reader.i32("null character")?;
        let _adam_beta = reader.f32("adam beta")?;
        let _learning_rate = reader.f32("learning rate")?;
        let _momentum = reader.f32("momentum")?;
        Ok(Self {
            spec,
            flags,
            null_char,
        })
    }
}

/// Without a recoder, output `i` is unichar `i` and the null output comes
/// after the character set.
fn identity_recoder(unichars: usize, classes: u32, null_code: u32) -> Result<Recoder, OcrError> {
    if unichars as u64 + 1 != u64::from(classes) || null_code as usize != unichars {
        return Err(OcrError::Invalid(
            "network output width differs from the character set",
        ));
    }
    let mut bytes = (unichars as u32).to_le_bytes().to_vec();
    for unichar in 0..unichars as u32 {
        bytes.push(0);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&unichar.to_le_bytes());
    }
    let mut recoder = Recoder::parse(&bytes, unichars, classes, null_code)?;
    recoder.set_code_range(classes);
    Ok(recoder)
}

//! Drawing pages. One document is open at a time: a host that shows several
//! gives each an instance of the module.

use std::sync::{Arc, Mutex, PoisonError};

use pdfc_png::{ColorType, EncodeOptions, encode};
use pdfc_view::{Bitmap, Document, Error, RenderOptions};

use crate::failure::Failure;
use crate::wire::{Reader, Writer};

/// Most pixels in one picture, which take up to 470 MB while they are drawn.
const FRAME_PIXELS_MAX: f64 = 67_108_864.0;
/// A PNG is made while somebody waits.
const PNG_LEVEL: u8 = 1;

static OPEN: Mutex<Option<Arc<Document>>> = Mutex::new(None);

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Password => Self::encrypted(),
            Error::Limit(what) => Self::limit(what),
            other => Self::invalid(other.to_string()),
        }
    }
}

pub(crate) fn open(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    // Before the next one takes its room.
    *open = None;
    let document = Document::open(request.to_vec())?;
    let mut answer = Writer::default();
    answer.count(document.page_count())?;
    *open = Some(Arc::new(document));
    Ok(answer.finish())
}

pub(crate) fn draw(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let (number, scale) = (request.u32()? as usize, request.f64()?);
    let (without_annotations, png) = (request.flag()?, request.flag()?);
    let document = OPEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .ok_or_else(|| Failure::invalid("no PDF is open"))?;
    let page = document.page(number)?;
    let (width, height) = page.size();
    let [across, down] = [width, height].map(|side| (side * scale).round().max(1.0));
    // Also false for a scale that is no number.
    if !(scale > 0.0 && across * down <= FRAME_PIXELS_MAX) {
        return Err(if scale > 0.0 {
            Failure::limit("the picture would have too many pixels")
        } else {
            Failure::invalid("the scale must be more than 0")
        });
    }
    let options = RenderOptions {
        without_annotations,
        scale: Some(scale),
        ..RenderOptions::default()
    };
    let image = document.render(&page, across as u32, down as u32, &options)?;
    picture(&image, png)
}

fn picture(image: &Bitmap, png: bool) -> Result<Vec<u8>, Failure> {
    let pixels = image.width as usize * image.height as usize;
    assert_eq!(image.rgb.len(), pixels * 3);
    let mut answer = Writer::default();
    answer.count(image.width as usize)?;
    answer.count(image.height as usize)?;
    if png {
        let options = EncodeOptions {
            level: PNG_LEVEL,
            ..EncodeOptions::new(ColorType::Rgb)
        };
        let file = encode(&image.rgb, image.width, image.height, &options)
            .map_err(|error| Failure::invalid(error.to_string()))?;
        answer.raw(&file);
    } else {
        answer.pixels(&image.rgb);
    }
    Ok(answer.finish())
}

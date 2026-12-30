//! Image samples are unpacked one row at a time, including row padding.
#[path = "codecs.rs"]
mod codecs;
use crate::space::{Decode, MAX_COMPONENTS, Profiles, Space};
use crate::style::{Intent, PaintSource, Style};
use pdfc_content::{Context, invalid, numbers};
use pdfc_core::{DecodeOptions, Decoded, Error, Result, Stream};
use pdfc_raster::{Color, FilterQuality, Mask, Pixmap, Transform};

pub(super) enum ImageContent {
    Pixels(Pixmap),
    PatternMask(Mask),
}

pub(super) struct Image {
    pub content: ImageContent,
    pub quality: FilterQuality,
    pub matrix: Transform,
}
struct Samples {
    width: u32,
    height: u32,
    components: usize,
    bits: usize,
    space: Space,
    decode: Decode,
    intent: Intent,
    stencil: bool,
    bytes: Vec<u8>,
}
fn jpeg(
    data: &[u8],
    width: u32,
    height: u32,
    expected_components: usize,
    format: pdfc_jpeg::OutputFormat,
) -> Result<Vec<u8>> {
    let info = pdfc_jpeg::read_info(data).map_err(|_| invalid("JPEG"))?;
    if u32::from(info.width) != width || (info.height != 0 && u32::from(info.height) != height) {
        return Err(invalid("JPEG dimensions"));
    }
    if usize::from(info.components) != expected_components {
        return Err(invalid("JPEG components"));
    }
    let options = pdfc_jpeg::DecodeOptions {
        format,
        threads: 1,
        strict: true,
        limits: pdfc_jpeg::Limits {
            max_pixels: u64::from(width) * u64::from(height),
            max_memory_bytes: 128 << 20,
            ..Default::default()
        },
        ..Default::default()
    };
    let image = pdfc_jpeg::decode(data, &options).map_err(|_| invalid("JPEG"))?;
    if (width, height) != (image.width, image.height) {
        return Err(invalid("JPEG dimensions"));
    }
    Ok(image.pixels)
}
fn image_options(s: &Stream<'_>, size: usize, budget: &mut u64) -> Result<DecodeOptions> {
    // check_stream bounds the chain to eight stages. Each PNG row has
    // at least one byte of samples and exactly one extra filter byte.
    let stages = s.filters().len().max(1) as u64;
    let samples = size as u64;
    let mut limit = if s.dict.has(b"DecodeParms") || s.dict.has(b"DP") {
        samples * 2
    } else {
        samples
    };
    // Allow intermediate encodings such as ASCIIHex plus framing bytes.
    // Every iteration starts at or below 128 MiB.
    for _ in 1..stages {
        limit = (limit * 2 + 1024).min(128 << 20);
    }
    // The pixel and input charge already covers one stage at this size.
    let prepaid = samples.max(s.content.len() as u64).max(1024);
    let available = budget
        .checked_add(prepaid)
        .ok_or(Error::Limit("image work"))?;
    let cap = limit.max(prepaid).min(available / stages);
    if cap < prepaid {
        return Err(Error::Limit("image work"));
    }
    *budget = available - cap * stages;
    Ok(DecodeOptions {
        max_output: usize::try_from(cap).map_err(|_| Error::Limit("image bytes"))?,
    })
}

impl Samples {
    fn read(
        ctx: Context<'_>,
        s: &Stream<'_>,
        budget: &mut u64,
        profiles: &mut Profiles,
        intent: Intent,
        allow_matte: bool,
    ) -> Result<Self> {
        pdfc_content::check_stream(s)?;
        let get = |key: &[u8], short: &[u8]| {
            s.dict
                .get_deref(key, ctx.doc)
                .or_else(|_| s.dict.get_deref(short, ctx.doc))
        };
        let side = |n: i64| {
            if (1..=16384).contains(&n) {
                Ok(n as u32)
            } else {
                Err(Error::Limit("image side"))
            }
        };
        let width = side(get(b"Width", b"W")?.as_i64()?)?;
        let height = side(get(b"Height", b"H")?.as_i64()?)?;
        let count = u64::from(width) * u64::from(height);
        if count > 16_777_216 || s.content.len() > 32 << 20 {
            return Err(Error::Limit("image size"));
        }
        *budget = budget
            .checked_sub(count * 4 + s.content.len() as u64 + 1024)
            .ok_or(Error::Limit("image work"))?;
        if s.dict.has(b"Mask") || (!allow_matte && s.dict.has(b"Matte")) {
            return Err(invalid("unsupported mask or matte"));
        }
        let stencil = (s.dict.has(b"ImageMask") || s.dict.has(b"IM"))
            && get(b"ImageMask", b"IM")?.as_bool()?;
        if stencil && (s.dict.has(b"SMask") || s.dict.has(b"ColorSpace") || s.dict.has(b"CS")) {
            return Err(invalid("stencil with mask or color space"));
        }
        let terminal = codecs::terminal(s)?;
        let jpx = terminal == Some(b"JPXDecode");
        let bits = if s.dict.has(b"BitsPerComponent") || s.dict.has(b"BPC") {
            get(b"BitsPerComponent", b"BPC")?.as_i64()?
        } else if stencil {
            1
        } else if jpx {
            8
        } else {
            return Err(invalid("missing image bit depth"));
        };
        if !matches!(bits, 1 | 2 | 4 | 8) || (stencil && bits != 1) || (jpx && bits != 8) {
            return Err(invalid("image bit depth"));
        }
        let bits = bits as usize;
        let infer = jpx && !s.dict.has(b"ColorSpace") && !s.dict.has(b"CS");
        let mut space = if stencil || infer {
            Space::Gray
        } else {
            Space::resolve(ctx, get(b"ColorSpace", b"CS")?, budget, profiles)?
        };
        if matches!(space, Space::Pattern(_)) {
            return Err(invalid("pattern image color space"));
        }
        intent.check(&space)?;
        let mapping = if !jpx && (s.dict.has(b"Decode") || s.dict.has(b"D")) {
            Some(get(b"Decode", b"D")?)
        } else {
            None
        };
        if stencil
            && let Some(d) = mapping
            && !matches!(numbers(d.as_array()?)?, [0., 1.] | [1., 0.])
        {
            return Err(invalid("stencil decode"));
        }
        let mut decode = space.decode(bits, mapping)?;
        let size_u64 = (u64::from(width) * space.components() as u64 * bits as u64).div_ceil(8)
            * u64::from(height);
        let size = usize::try_from(size_u64).map_err(|_| Error::Limit("image bytes"))?;
        // Pre-charging above assumed at most 4 bytes per pixel; charge any excess
        // (e.g. >4-component DeviceN) before image_options credits `size` as prepaid.
        let extra = size_u64.saturating_sub(count * 4);
        if extra > 0 {
            *budget = budget
                .checked_sub(extra)
                .ok_or(Error::Limit("image work"))?;
        }
        let decoded = if terminal.is_some() {
            codecs::encoded(s, budget)?
        } else {
            s.decode(&image_options(s, size, budget)?)?
        };
        let bytes = match decoded {
            Decoded::Data(raw) => raw,
            Decoded::Image {
                filter,
                data,
                params,
            } => match filter.as_slice() {
                b"JPXDecode"
                    if infer
                        || (matches!(
                            space,
                            Space::Gray
                                | Space::Rgb
                                | Space::CalGray(_)
                                | Space::Lab(_)
                                | Space::Icc(_)
                                | Space::Separation(_)
                                | Space::DeviceN(_)
                        ) && matches!(space.components(), 1 | 3)) =>
                {
                    if s.dict.has(b"SMaskInData")
                        && s.dict.get_deref(b"SMaskInData", ctx.doc)?.as_i64()? != 0
                    {
                        return Err(Error::Unsupported("JPX alpha"));
                    }
                    let expected = (!infer).then(|| space.components() as u8);
                    let (samples, components) =
                        codecs::jpx(&data, width, height, expected, budget)?;
                    if infer {
                        space = match components {
                            1 => profiles.device(Space::Gray),
                            3 => profiles.device(Space::Rgb),
                            _ => return Err(Error::Unsupported("JPX color space")),
                        };
                        decode = space.decode(8, None)?;
                    }
                    samples
                }
                b"DCTDecode" if bits == 8 => {
                    if matches!(space, Space::Indexed(_) | Space::Pattern(_)) {
                        return Err(Error::Unsupported("JPEG color space"));
                    }
                    let format = match space.components() {
                        1 => pdfc_jpeg::OutputFormat::Gray8,
                        3 => pdfc_jpeg::OutputFormat::Rgb8,
                        4 => pdfc_jpeg::OutputFormat::Cmyk8,
                        _ => return Err(Error::Unsupported("JPEG color space")),
                    };
                    jpeg(&data, width, height, space.components(), format)?
                }
                b"CCITTFaxDecode" | b"JBIG2Decode" if bits == 1 && space.components() == 1 => {
                    codecs::bilevel(
                        ctx.doc,
                        &filter,
                        &data,
                        params.as_ref(),
                        width,
                        height,
                        budget,
                    )?
                }
                _ => return Err(invalid("image codec and sample format")),
            },
        };
        let components = space.components();
        if bytes.len() != (width as usize * components * bits).div_ceil(8) * height as usize {
            return Err(invalid("sample buffer"));
        }
        Ok(Self {
            width,
            height,
            components,
            bits,
            space,
            decode,
            intent,
            stencil,
            bytes,
        })
    }
    fn value(&self, index: usize, channel: usize) -> u8 {
        let w = self.width as usize;
        let stride = (w * self.components * self.bits).div_ceil(8);
        let bit = (index % w * self.components + channel) * self.bits;
        debug_assert!(channel < self.components);
        debug_assert!(index / w < self.height as usize);
        let byte = self.bytes[index / w * stride + bit / 8];
        let max = (1u16 << self.bits) - 1;
        let raw = (u16::from(byte) >> (8 - self.bits - bit % 8)) & max;
        raw as u8
    }
    fn pixel(&self, i: usize, ink: Color) -> Result<[u8; 4]> {
        let mut raw = [0; MAX_COMPONENTS];
        for (channel, sample) in raw[..self.components].iter_mut().enumerate() {
            *sample = self.value(i, channel);
        }
        let color = self
            .space
            .sample(&raw[..self.components], &self.decode, self.intent)?
            .to_rgba8();
        if self.stencil {
            let mut rgba = ink.to_rgba8();
            rgba[3] = 255 - color[0];
            Ok(rgba)
        } else {
            Ok(color)
        }
    }
}
pub(super) fn decode(
    ctx: Context<'_>,
    s: &Stream<'_>,
    style: &Style<'_>,
    budget: &mut u64,
    profiles: &mut Profiles,
) -> Result<Image> {
    let intent = if s.dict.has(b"Intent") {
        let named = s.dict.get_deref(b"Intent", ctx.doc)?;
        style.intent.named(named)?
    } else {
        style.intent
    };
    let samples = Samples::read(ctx, s, budget, profiles, intent, false)?;
    let (w, h) = (samples.width, samples.height);
    let interpolate = (s.dict.has(b"Interpolate") || s.dict.has(b"I"))
        && s.dict
            .get_deref(b"Interpolate", ctx.doc)
            .or_else(|_| s.dict.get_deref(b"I", ctx.doc))?
            .as_bool()?;
    let quality = if interpolate {
        FilterQuality::Bilinear
    } else {
        FilterQuality::Nearest
    };
    let matrix = Transform::new(1. / w as f32, 0., 0., -1. / h as f32, 0., 1.);
    if samples.stencil && matches!(style.source[0], PaintSource::Pattern(_)) {
        let count = w as usize * h as usize;
        let mut data = Vec::with_capacity(count);
        for i in 0..count {
            let rgba = samples.pixel(i, Color::BLACK)?;
            data.push(rgba[3]);
        }
        let mask = Mask::from_gray8(w, h, data).map_err(|_| Error::Limit("image allocation"))?;
        return Ok(Image {
            content: ImageContent::PatternMask(mask),
            quality,
            matrix,
        });
    }
    let ink = if samples.stencil {
        style.stencil_ink(intent)?
    } else {
        Color::BLACK
    };
    let (mask, matte) = if s.dict.has(b"SMask") {
        let o = s.dict.get_deref(b"SMask", ctx.doc)?;
        let stream = o.as_stream()?;
        if stream.dict.has(b"SMask") {
            return Err(invalid("recursive image mask"));
        }
        let m = Samples::read(ctx, stream, budget, profiles, intent, true)?;
        if !matches!(m.space, Space::Gray) || m.stencil || (m.width, m.height) != (w, h) {
            return Err(invalid("soft mask geometry"));
        }
        let matte = if stream.dict.has(b"Matte") {
            let arr = stream.dict.get_deref(b"Matte", ctx.doc)?.as_array()?;
            if arr.len() != samples.components {
                return Err(invalid("matte component count"));
            }
            let mut vals = [0.0f32; MAX_COMPONENTS];
            for (slot, obj) in vals[..samples.components].iter_mut().zip(arr.iter()) {
                let v = ctx.doc.dereference(obj).as_f64()? as f32;
                if !v.is_finite() {
                    return Err(invalid("matte value"));
                }
                *slot = v;
            }
            Some(
                samples
                    .space
                    .convert_slice(&vals[..samples.components], intent)?,
            )
        } else {
            None
        };
        (Some(m), matte)
    } else {
        (None, None)
    };
    let mut pixels = Pixmap::new(w, h).map_err(|_| Error::Limit("image allocation"))?;
    for (i, pixel) in pixels
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let [r, g, b, a] = samples.pixel(i, ink)?;
        let alpha = if let Some(m) = &mask {
            m.pixel(i, ink)?[0]
        } else {
            a
        };
        let premul = if let Some(matte) = matte {
            if alpha == 0 {
                [0, 0, 0, 0]
            } else {
                let af = f32::from(alpha) / 255.0;
                let unmatte = |c: u8, m: f32| (m + (f32::from(c) / 255.0 - m) / af).clamp(0.0, 1.0);
                Color::from_rgba(
                    unmatte(r, matte.r),
                    unmatte(g, matte.g),
                    unmatte(b, matte.b),
                    af,
                )
                .to_premultiplied_rgba8()
            }
        } else {
            Color::from_rgba8(r, g, b, alpha).to_premultiplied_rgba8()
        };
        pixel.copy_from_slice(&premul);
    }
    Ok(Image {
        content: ImageContent::Pixels(pixels),
        quality,
        matrix,
    })
}

use super::{Builder, Dictionary, Error, Graphic, Object, Result, Stream};

const MAX_PIXELS: u64 = 16_000_000;

fn image(w: u32, h: u32, gray: bool, data: Vec<u8>) -> Stream<'static> {
    Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Image")),
            ("Width", w.into()),
            ("Height", h.into()),
            ("BitsPerComponent", 8.into()),
            (
                "ColorSpace",
                Object::name(if gray { "DeviceGray" } else { "DeviceRGB" }),
            ),
        ]),
        data,
    )
}

impl Builder {
    /// Embeds an eight-bit grayscale or colour JPEG without transcoding.
    /// # Errors
    /// Rejects unsupported colour spaces and corrupt or oversized images.
    pub fn embed_jpeg(&mut self, data: &[u8]) -> Result<Graphic> {
        self.charge(data.len().saturating_add(8192))?;
        let info = pdfc_jpeg::read_info(data).map_err(|_| Error::Unsupported("JPEG header"))?;
        let (w, h) = (u32::from(info.width), u32::from(info.height));
        if !matches!(info.components, 1 | 3)
            || info.bits_per_component != 8
            || u64::from(w) * u64::from(h) > MAX_PIXELS
        {
            return Err(Error::Unsupported("JPEG layout"));
        }
        self.charge((w * h) as usize)?;
        let mut options = pdfc_jpeg::DecodeOptions {
            strict: true,
            ..Default::default()
        };
        options.limits.max_pixels = MAX_PIXELS;
        options.limits.max_scans = 64;
        options.limits.max_memory_bytes = 192 << 20;
        let decoded =
            pdfc_jpeg::decode(data, &options).map_err(|_| Error::Unsupported("JPEG data"))?;
        if (decoded.width, decoded.height) != (w, h) {
            return Err(Error::Unsupported("JPEG dimensions"));
        }
        let mut stream = image(w, h, info.components == 1, data.to_vec());
        stream.dict.set("Filter", Object::name("DCTDecode"));
        Ok(Graphic {
            owner: self.owner.clone(),
            id: self.pdf.add_object(stream),
            size: [1., 1.],
        })
    }
    /// Converts a static PNG to RGB with a separate soft mask when transparent.
    /// # Errors
    /// Rejects invalid, animated or oversized images.
    pub fn embed_png(&mut self, data: &[u8]) -> Result<Graphic> {
        self.charge(data.len().saturating_add(8192))?;
        let mut options = pdfc_png::DecodeOptions {
            output: pdfc_png::OutputFormat::Rgba8,
            ..Default::default()
        };
        options.limits.max_pixels = MAX_PIXELS;
        options.limits.max_output_bytes = 64 << 20;
        let info =
            pdfc_png::read_info(data, &options).map_err(|_| Error::Unsupported("PNG header"))?;
        if info.animation.is_some() {
            return Err(Error::Unsupported("animated PNG"));
        }
        let (w, h) = (info.header.width_px, info.header.height_px);
        let pixels = u64::from(w) * u64::from(h);
        if pixels > MAX_PIXELS {
            return Err(Error::Limit("PNG pixels"));
        }
        self.charge(pixels as usize * 4)?;
        let decoded =
            pdfc_png::decode_with(data, &options).map_err(|_| Error::Unsupported("PNG data"))?;
        debug_assert_eq!(decoded.pixels.len(), pixels as usize * 4);
        let mut rgb = Vec::with_capacity(pixels as usize * 3);
        let mut alpha = Vec::with_capacity(pixels as usize);
        for p in decoded.pixels.as_chunks::<4>().0 {
            rgb.extend_from_slice(&p[..3]);
            alpha.push(p[3]);
        }
        let mut stream = image(w, h, false, rgb);
        stream.compress(6);
        if alpha.iter().any(|&a| a != 255) {
            let mut mask = image(w, h, true, alpha);
            mask.compress(6);
            stream.dict.set("SMask", self.pdf.add_object(mask));
        }
        Ok(Graphic {
            owner: self.owner.clone(),
            id: self.pdf.add_object(stream),
            size: [1., 1.],
        })
    }
}

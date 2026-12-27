//! Lossless fixtures encoded with Pillow 11.3.0 and `OpenJPEG` 2.5.3 from the
//! sample formula below, with one and two resolutions respectively.
use pdfc_jpx::{Error, decode, inspect};
const GRAY: &[u8] = include_bytes!("gray.jp2");
const ODD: &[u8] = include_bytes!("odd.j2k");
#[test]
fn parity() -> Result<(), Error> {
    for (data, w, h) in [(GRAY, 8, 8), (ODD, 17, 9)] {
        let info = inspect(data)?;
        let out = decode(data, info.work_bytes)?;
        assert_eq!(out.len(), w * h);
        assert_eq!(decode(data, info.work_bytes - 1), Err(Error::Limit));
        for (i, &sample) in out.iter().enumerate() {
            assert_eq!(sample, (i * 23 + i / w * 29) as u8, "{w} at {i}");
        }
    }
    Ok(())
}

#[test]
fn rejects_every_truncated_prefix() {
    for data in [GRAY, ODD] {
        for n in 0..data.len() {
            assert!(decode(&data[..n], usize::MAX).is_err());
        }
    }
}

#[test]
fn validates_headers() {
    let mut jp2 = GRAY.to_vec();
    jp2[51] ^= 1;
    assert_eq!(inspect(&jp2), Err(Error::Malformed));
    jp2[..4].fill(255);
    assert_eq!(inspect(&jp2), Err(Error::Malformed));
    for (offset, value) in [(42, 135), (51, 1), (54, 2), (57, 1), (58, 0), (63, 65)] {
        let mut raw = ODD.to_vec();
        raw[offset] = value;
        assert_eq!(inspect(&raw), Err(Error::Unsupported), "offset {offset}");
    }
    let mut raw = ODD.to_vec();
    raw[8..12].copy_from_slice(&16385u32.to_be_bytes());
    assert_eq!(inspect(&raw), Err(Error::Limit));
    raw[8..16].fill(255);
    assert_eq!(inspect(&raw), Err(Error::Limit));
}

#[test]
fn packet_lengths_and_empty_bands() -> Result<(), Error> {
    // Use the raw stream up to SOD, with Psot zero for the last tile.
    let mut stream = ODD[..121].to_vec();
    stream[113..117].fill(0);
    stream.extend([0, 0, 255, 217]);
    assert_eq!(decode(&stream, 4096)?, vec![128; 17 * 9]);
    stream[121] = 0xc0;
    assert_eq!(decode(&stream, 4096), Err(Error::Malformed));
    stream[121] = 0xff;
    stream[122] = 0xff;
    assert_eq!(decode(&stream, 4096), Err(Error::Malformed));
    let mut raw = ODD.to_vec();
    raw[116] -= 1;
    assert_eq!(inspect(&raw), Err(Error::Malformed));
    Ok(())
}

#[test]
fn block_capacity() -> Result<(), Error> {
    let mut raw = ODD.to_vec();
    for offset in [8, 24] {
        raw[offset..offset + 4].copy_from_slice(&128u32.to_be_bytes());
    }
    assert_eq!(inspect(&raw)?.width, 128);
    for offset in [8, 24] {
        raw[offset + 3] = 129;
    }
    assert_eq!(inspect(&raw)?.width, 129);
    Ok(())
}

// OpenJPEG 2.5.3 encoded these source pixels with one and two resolutions.
// Flat patches interrupt the texture across stripe and group boundaries.
#[test]
fn lossless_partial_groups_and_stuffed_bytes() -> Result<(), Error> {
    for (data, w, h, block) in [
        (include_bytes!("stripes.jp2").as_slice(), 33, 7, 33 * 7),
        (include_bytes!("bands.j2k").as_slice(), 67, 35, 34 * 18),
    ] {
        let budget = 5 * w * h + 4 * block;
        assert_eq!(inspect(data)?.work_bytes, budget);
        assert_eq!(decode(data, budget - 1), Err(Error::Limit));
        let pixels = decode(data, budget)?;
        assert_eq!(pixels.len(), w * h);
        for (i, sample) in pixels.into_iter().enumerate() {
            let (x, y) = (i % w, i / w);
            let expected = if (x / 8 + y / 4).is_multiple_of(3) {
                128
            } else {
                ((x * 37) ^ (y * 61) ^ (x * y * 13)) as u8
            };
            assert_eq!(sample, expected, "{w}x{h} at ({x},{y})");
        }
    }
    Ok(())
}

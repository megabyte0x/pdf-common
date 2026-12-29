//! `decode_image` on streams that cover the options of Part 1, on hand-made
//! wrappers and on hostile headers. `viewer.py` writes the streams with
//! `OpenJPEG` from the sample formula below; all of them are lossless.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "Tests stop at the first surprise"
)]
use pdfc_jpx::{
    Channel, ColorSpec, Error, Image, Opacity, Options, Samples, decode_image, read_header,
};
use std::time::{Duration, Instant};

fn sample(x: usize, y: usize, c: usize, bits: u8) -> u16 {
    if (x / 5 + y / 4).is_multiple_of(3) {
        return 1 << (bits - 1);
    }
    let v = ((x * 37) ^ (y * 61) ^ (x * y * 13 + c * 29)) * 257;
    (v & ((1 << bits) - 1)) as u16
}

fn get(image: &Image, x: usize, y: usize, c: usize) -> u16 {
    let i = (y * image.width as usize + x) * image.channels.len() + c;
    match &image.samples {
        Samples::U8(v) => v[i].into(),
        Samples::U16(v) => v[i],
    }
}

fn check(data: &[u8], (w, h, n): (usize, usize, usize), bits: u8, steps: &[(usize, usize)]) {
    let header = read_header(data).expect("header");
    assert_eq!((header.width, header.height), (w as u32, h as u32));
    assert_eq!(header.components.len(), n);
    let image = decode_image(data, &Options::default()).expect("image");
    assert!(image.complete);
    assert_eq!((image.width, image.height), (w as u32, h as u32));
    assert_eq!(
        image.channels,
        vec![
            Channel {
                bits,
                signed: false
            };
            n
        ]
    );
    assert_eq!(matches!(image.samples, Samples::U8(_)), bits <= 8);
    for (y, x) in (0..h).flat_map(|y| (0..w).map(move |x| (y, x))) {
        for c in 0..n {
            let (dx, dy) = steps.get(c).copied().unwrap_or((1, 1));
            assert_eq!(
                get(&image, x, y, c),
                sample(x / dx, y / dy, c, bits),
                "({x},{y}) {c}"
            );
        }
    }
    let threads = Options {
        threads: 4,
        ..Options::default()
    };
    assert_eq!(decode_image(data, &threads).as_ref(), Ok(&image));
}

macro_rules! stream {
    ($name:literal) => {
        include_bytes!(concat!("viewer/", $name, ".j2k")).as_slice()
    };
}

const TILES: &[u8] = stream!("tiles");
const DEEP: &[u8] = stream!("deep");
const PARTS: &[u8] = stream!("parts");

#[test]
fn tiles_parts_offsets_and_precincts() {
    check(TILES, (26, 19, 3), 8, &[]);
    check(PARTS, (33, 21, 1), 8, &[]);
}

#[test]
fn block_styles() {
    check(stream!("styles"), (31, 23, 1), 8, &[]);
    check(stream!("bypass"), (27, 19, 2), 12, &[]);
    check(stream!("termall"), (27, 19, 1), 10, &[]);
    check(stream!("causal"), (25, 26, 1), 8, &[]);
}

#[test]
fn progression_changes_regions_and_depths() {
    check(stream!("changes"), (24, 18, 3), 8, &[]);
    check(stream!("region"), (23, 17, 2), 8, &[]);
    check(DEEP, (19, 21, 1), 16, &[]);
}

#[test]
fn packed_packet_headers() {
    check(stream!("ppm"), (33, 21, 2), 8, &[]);
    check(stream!("ppt"), (33, 21, 2), 8, &[]);
}

#[test]
fn subsampled_components_are_repeated() {
    let data = stream!("subsampled");
    check(data, (32, 24, 2), 8, &[(1, 1), (2, 3)]);
}

#[test]
fn irreversible_images_match_the_reference() {
    for (data, reference) in [
        (
            &include_bytes!("ict.jp2")[..],
            &include_bytes!("ict.pixels")[..],
        ),
        (
            &include_bytes!("rate.j2k")[..],
            &include_bytes!("rate.pixels")[..],
        ),
    ] {
        let image = decode_image(data, &Options::default()).expect("image");
        let Samples::U8(samples) = image.samples else {
            panic!("eight bits");
        };
        assert_eq!(samples.len(), reference.len());
        let off = samples.iter().zip(reference).filter(|(a, b)| a != b);
        assert!(off.clone().all(|(a, b)| a.abs_diff(*b) == 1));
        assert!(off.count() * 100 < samples.len());
    }
}

/// Insert marker segments in front of the first tile part.
fn with_segments(data: &[u8], segments: &[u8]) -> Vec<u8> {
    let at = data
        .windows(4)
        .position(|w| w == [0xff, 0x90, 0, 10])
        .expect("tile part");
    [&data[..at], segments, &data[at..]].concat()
}

#[test]
fn component_parameters_override_defaults() {
    // Give component one its own copy of the parameters, then damage the
    // defaults that it no longer uses.
    let data = stream!("region");
    let cod = data
        .windows(2)
        .position(|w| w == [0xff, 0x52])
        .expect("COD");
    let qcd = data
        .windows(2)
        .position(|w| w == [0xff, 0x5c])
        .expect("QCD");
    let quant = &data[qcd + 4..][..data[qcd + 3] as usize - 2];
    let mut own = Vec::new();
    for c in [0, 1] {
        own.extend([0xff, 0x53, 0, 9, c, data[cod + 4]]);
        own.extend(&data[cod + 9..][..5]);
        own.extend([0xff, 0x5d, 0, quant.len() as u8 + 3, c]);
        own.extend(quant);
    }
    let mut changed = with_segments(data, &own);
    changed[cod + 9] = 0; // No decompositions.
    changed[cod + 12] = 4; // Terminate every pass.
    changed[qcd + 4] = 0; // No guard bits.
    check(&changed, (23, 17, 2), 8, &[]);
}

fn wrap(boxes: &[(&[u8; 4], &[u8])], stream: &[u8]) -> Vec<u8> {
    let boxed = |name: &[u8; 4], body: &[u8]| {
        let length = (body.len() as u32 + 8).to_be_bytes();
        [&length, &name[..], body].concat()
    };
    let inner: Vec<u8> = boxes.iter().flat_map(|(n, b)| boxed(n, b)).collect();
    let mut file = boxed(b"jP  ", b"\r\n\x87\n");
    file.extend(boxed(b"ftyp", b"jp2 \0\0\0\0jp2 "));
    file.extend(boxed(b"jp2h", &inner));
    // A length of zero runs to the end of the file.
    file.extend([0; 4]);
    file.extend(b"jp2c");
    file.extend(stream);
    file
}

#[test]
fn palette_and_channel_definitions() {
    let stream = PARTS;
    let mut palette = vec![1, 0, 2, 7, 7]; // 256 entries, two columns.
    palette.extend((0..=255_u8).flat_map(|i| [255 - i, i / 2]));
    let file = wrap(
        &[
            (b"colr", &[2, 0, 0, b'I', b'C', b'C']),
            (b"pclr", &palette),
            (b"cmap", &[0, 0, 1, 0, 0, 0, 1, 1]),
            // The first channel is opacity, the second is the color.
            (b"cdef", &[0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1]),
        ],
        stream,
    );
    let header = read_header(&file).expect("header");
    assert!(header.has_palette);
    assert_eq!(header.color, ColorSpec::Icc(b"ICC".to_vec()));
    let image = decode_image(&file, &Options::default()).expect("image");
    assert!(image.palette_applied);
    let opacity = Opacity {
        channel: 1,
        premultiplied: true,
    };
    assert_eq!(image.opacity, Some(opacity));
    let indices = decode_image(
        &file,
        &Options {
            apply_palette: false,
            ..Options::default()
        },
    )
    .expect("image");
    assert!(!indices.palette_applied && indices.channels.len() == 1);
    for (y, x) in (0..21).flat_map(|y| (0..33).map(move |x| (y, x))) {
        let v = sample(x, y, 0, 8);
        assert_eq!(get(&indices, x, y, 0), v);
        assert_eq!(
            (get(&image, x, y, 0), get(&image, x, y, 1)),
            (v / 2, 255 - v)
        );
    }
}

#[test]
fn damaged_wrappers_fall_back_to_the_codestream() {
    let expected = decode_image(PARTS, &Options::default());
    let signature = b"\0\0\0\x0cjP  \r\n\x87\n";
    // An extended length shorter than its own header, a box cut short, and
    // boxes nested without end.
    let short = b"\0\0\0\x01jp2h\0\0\0\0\0\0\0\x08".to_vec();
    let nested = b"\0\0\0\0jp2h".repeat(400_000);
    for middle in [short, vec![0, 0, 0, 3], nested, vec![0xff; 5000]] {
        let file = [&signature[..], &middle, PARTS].concat();
        assert_eq!(decode_image(&file, &Options::default()), expected);
    }
    assert_eq!(
        decode_image(signature, &Options::default()),
        Err(Error::Malformed)
    );
    assert_eq!(
        decode_image(&[], &Options::default()),
        Err(Error::Malformed)
    );
}

#[test]
fn reduction_follows_the_grid() {
    // The image spans 5..31 by 3..22 and has two levels.
    let header = read_header(TILES).expect("header");
    assert_eq!(header.levels, 2);
    assert_eq!(header.tiles, (2, 2));
    for (reduce, size) in [(0, (26, 19)), (1, (13, 9)), (2, (6, 5)), (9, (6, 5))] {
        assert_eq!(header.reduced_size(reduce), size);
        let options = Options {
            reduce,
            ..Options::default()
        };
        let image = decode_image(TILES, &options).expect("image");
        assert_eq!((image.width, image.height), size);
        assert_eq!(image.reduce, reduce.min(2));
        assert!(image.complete);
    }
    assert_eq!(header.reduce_for(13, 9), 1);
    assert_eq!(header.reduce_for(14, 9), 0);
    assert_eq!(header.reduce_for(1, 1), 2);
    assert_eq!(header.reduce_for(500, 500), 0);
}

#[test]
fn truncation_and_damage_keep_what_was_read() {
    let whole = decode_image(TILES, &Options::default()).expect("image");
    let start = TILES
        .windows(2)
        .position(|w| w == [0xff, 0x93])
        .expect("data");
    for n in (0..start).chain((start..TILES.len() - 2).step_by(9)) {
        match decode_image(&TILES[..n], &Options::default()) {
            Ok(image) => assert!(!image.complete && image.width == whole.width),
            Err(e) => assert!(e == Error::Malformed && n < start + 2),
        }
    }
    // With the last tile missing the first one is intact.
    let cut = decode_image(&TILES[..TILES.len() - 100], &Options::default()).expect("image");
    for (y, x) in (0..11).flat_map(|y| (0..14).map(move |x| (y, x))) {
        assert_eq!(get(&cut, x, y, 1), sample(x, y, 1, 8));
    }
    for i in (0..start).chain((start..TILES.len()).step_by(9)) {
        let mut data = TILES.to_vec();
        data[i] ^= 0x55;
        // Anything but a crash will do.
        let _ = decode_image(&data, &Options::default());
    }
}

/// A codestream without wrapper: `cod` is levels and block size exponent.
fn codestream(
    size: [u32; 8],
    components: &[[u8; 3]],
    (levels, block): (u8, u8),
    packets: &[u8],
    tiles: u16,
) -> Vec<u8> {
    let mut out = vec![0xff, 0x4f, 0xff, 0x51];
    out.extend((38 + 3 * components.len() as u16).to_be_bytes());
    out.extend([0, 0]);
    out.extend(size.iter().flat_map(|v| v.to_be_bytes()));
    out.extend((components.len() as u16).to_be_bytes());
    out.extend(components.iter().flatten());
    out.extend([0xff, 0x52, 0, 12, 0, 0, 0, 1, 0, levels, block, block, 0, 1]);
    out.extend([0xff, 0x5c, 0, 4 + 3 * levels, 0x40]);
    out.extend(std::iter::repeat_n(8 << 3, 1 + 3 * usize::from(levels)));
    for tile in 0..tiles {
        out.extend([0xff, 0x90, 0, 10]);
        out.extend(tile.to_be_bytes());
        out.extend((14 + packets.len() as u32).to_be_bytes());
        out.extend([0, 1, 0xff, 0x93]);
        out.extend(packets);
    }
    out.extend([0xff, 0xd9]);
    out
}

#[test]
fn hostile_headers_end_quickly() {
    const GRAY: [u8; 3] = [7, 1, 1];
    let square = |n| [n, n, 0, 0, n, n, 0, 0];
    let mut two_sizes = codestream(square(64), &[GRAY], (0, 4), &[], 0);
    two_sizes.truncate(2 + 2 + 41);
    two_sizes.extend(
        &codestream(
            [4000, 4000, 0, 0, 500, 500, 0, 0],
            &[GRAY; 80],
            (0, 4),
            &[0; 64],
            1,
        )[2..],
    );
    let start = Instant::now();
    for (data, expected) in [
        // A component without a single sample.
        (
            codestream(
                [200, 200, 1, 0, 200, 200, 0, 0],
                &[GRAY, [7, 255, 1]],
                (0, 4),
                &[0; 2],
                1,
            ),
            Some((199, 200)),
        ),
        (
            codestream(square(64), &[GRAY; 60], (0, 4), &[0; 60], 1),
            Some((64, 64)),
        ),
        // The image starts past the first tile.
        (
            codestream(
                [2000, 1000, 1000, 0, 500, 1000, 0, 0],
                &[GRAY],
                (0, 4),
                &[0; 64],
                4,
            ),
            Some((1000, 1000)),
        ),
        (two_sizes, Some((64, 64))),
        (
            codestream([255, 255, 0, 0, 1, 1, 0, 0], &[GRAY; 96], (0, 4), &[], 60),
            Some((255, 255)),
        ),
        // Far more output than the data could describe.
        (
            codestream(
                [20_000, 16_384, 0, 0, 20_000, 16_384, 0, 0],
                &[GRAY],
                (10, 0),
                &[0; 64],
                1,
            ),
            None,
        ),
        (
            codestream(square(32_768), &[GRAY; 8], (0, 4), &[0; 64], 1),
            None,
        ),
        (
            codestream(square(10_000), &[[7, 255, 255]; 64], (0, 4), &[0; 64], 1),
            Some((40, 40)),
        ),
        (
            codestream(square(u32::MAX), &[GRAY], (0, 4), &[0; 64], 1),
            None,
        ),
    ] {
        match (decode_image(&data, &Options::default()), expected) {
            (Ok(image), Some(size)) => assert_eq!((image.width, image.height), size),
            (Err(Error::Limit), None) => {}
            (other, _) => panic!("{other:?} instead of {expected:?}"),
        }
    }
    // Tiny once reduced, but not to begin with.
    let options = Options {
        reduce: 32,
        ..Options::default()
    };
    for (side, expected) in [(1 << 17, Ok(1)), ((1 << 17) + 1, Err(Error::Limit))] {
        let data = codestream(square(side), &[GRAY], (32, 0), &[0xaa; 64], 1);
        let width = decode_image(&data, &options).map(|image| image.width);
        assert_eq!(width, expected);
    }
    let mut subsampled = vec![[7, 255, 255]; 64];
    subsampled[0] = GRAY;
    let data = codestream(square(10_000), &subsampled, (0, 4), &[0; 64], 1);
    assert_eq!(decode_image(&data, &Options::default()), Err(Error::Limit));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn many_packets_over_many_blocks_end_quickly() {
    // Each byte is a packet that looks at up to four million blocks.
    let size = [8000, 8000, 0, 0, 8000, 8000, 0, 0];
    let start = Instant::now();
    for fill in [0, 0x80, 0xaa, 0xc0, 0xff] {
        let mut data = codestream(size, &[[7, 1, 1]], (1, 0), &vec![fill; 20_000], 1);
        let cod = data
            .windows(2)
            .position(|w| w == [0xff, 0x52])
            .expect("COD");
        data[cod + 6..cod + 8].fill(0xff); // Layers.
        let options = Options {
            reduce: 1,
            ..Options::default()
        };
        assert!(decode_image(&data, &options).is_ok());
    }
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "even without optimization"
    );
}

#[test]
fn memory_limit_is_exact_for_blank_images() {
    let data = codestream(
        [100, 50, 0, 0, 100, 50, 0, 0],
        &[[7, 1, 1]; 3],
        (2, 4),
        &[0; 9],
        1,
    );
    let decode = |max_memory_bytes| {
        let options = Options {
            max_memory_bytes,
            ..Options::default()
        };
        decode_image(&data, &options)
    };
    assert_eq!(decode(100 * 50 * 3 - 1), Err(Error::Limit));
    let image = decode(100 * 50 * 3).expect("image");
    assert!(image.complete);
    assert_eq!(image.samples, Samples::U8(vec![128; 100 * 50 * 3]));
}

#[test]
fn chrominance_becomes_color() {
    // Components two and three at half the resolution, all blank.
    let components = [[7, 1, 1], [7, 2, 2], [7, 2, 2]];
    let data = codestream([8, 8, 0, 0, 8, 8, 0, 0], &components, (0, 4), &[0; 3], 1);
    let mut image = decode_image(&data, &Options::default()).expect("image");
    assert!(image.chroma_subsampled);
    if let Samples::U8(v) = &mut image.samples {
        v[..3].copy_from_slice(&[76, 85, 255]);
    }
    image.ycc_to_rgb();
    assert_eq!([0, 1, 2].map(|c| get(&image, 0, 0, c)), [254, 0, 0]);
    assert_eq!([0, 1, 2].map(|c| get(&image, 1, 1, c)), [128; 3]);
}

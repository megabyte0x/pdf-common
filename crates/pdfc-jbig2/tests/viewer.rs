//! Streams coded by the plain encoder in `support`, decoded for display.

mod support;

use pdfc_jbig2::{Error, Limits, decode_image};
use support::{
    BitString, DictionaryContexts, EXTENDED, Encoder, Instance, Picture, Refined, Symbol,
    TextFlags, adaptive, contexts, dictionary_body, export_runs, generic_body, nominal, page,
    placement, segment, segment_header, text_body, text_values, write_generic, write_refinement,
};

/// Strokes, specks, blank areas and a dense corner.
fn drawing(width: i64, height: i64) -> Picture {
    Picture::new(width, height, |x, y| {
        let stroke = (x + 2 * y) % 23 < 4 && y % 17 > 3 && x * 3 < width * 2;
        let noise = (x * 7919 + y * 104_729 + x * y * 31) % 97;
        stroke != (noise == 0) || (x * 4 > width * 3 && y * 2 < height && noise % 3 == 0)
    })
}

fn decode(data: &[u8], globals: &[u8], picture: &Picture) -> Result<(), Error> {
    let (width, height) = (picture.width as u32, picture.height as u32);
    let decoded = decode_image(data, globals, width, height, Limits::default())?;
    assert!(decoded.complete);
    assert!(decoded.samples == picture.samples(), "wrong picture");
    Ok(())
}

/// A page with one region of the same size.
fn single(kind: u8, picture: &Picture, body: &[u8]) -> Vec<u8> {
    let (width, height) = (picture.width as u32, picture.height as u32);
    let mut stream = Vec::new();
    page(&mut stream, width, height, 0);
    let mut region = placement(width, height, 0, 0, 0);
    region.extend(body);
    segment(&mut stream, 1, kind, &[], &region);
    stream
}

#[test]
fn generic_templates_with_adaptive_pixels_anywhere() -> Result<(), Error> {
    let extended = EXTENDED.map(|(x, y)| (x as i8, y as i8));
    let mut extended_moved = extended;
    extended_moved[3] = (-60, -3);
    extended_moved[7] = (-128, 0);
    extended_moved[9] = (127, -128);
    for picture in [drawing(151, 40), drawing(8, 9), drawing(1, 3)] {
        for typical in [false, true] {
            for template in 0..4 {
                let body = generic_body(&picture, template, nominal(template), typical);
                decode(&single(38, &picture, &body), &[], &picture)?;
                let moved = [(-9, 0), (5, -7), (-128, -1), (127, -2)];
                let moved = &moved[..nominal(template).len()];
                let body = generic_body(&picture, template, moved, typical);
                decode(&single(39, &picture, &body), &[], &picture)?;
            }
            for at in [extended, extended_moved] {
                let body = generic_body(&picture, 0, &at, typical);
                decode(&single(38, &picture, &body), &[], &picture)?;
            }
        }
    }
    Ok(())
}

#[test]
fn dense_and_blank_pictures() -> Result<(), Error> {
    let dense = Picture::new(203, 90, |x, y| (x * x * 31 + y * 57 + x * y * 7) % 101 < 50);
    let blank = Picture::new(1700, 500, |x, y| x == 900 && y == 400);
    for picture in [dense, blank] {
        for template in 0..4 {
            let body = generic_body(&picture, template, nominal(template), false);
            decode(&single(38, &picture, &body), &[], &picture)?;
        }
    }
    Ok(())
}

#[test]
fn generic_region_of_unknown_length() -> Result<(), Error> {
    let picture = drawing(40, 30);
    let mut body = placement(40, 100, 0, 0, 0);
    body.extend(generic_body(&picture, 2, nominal(2), false));
    body.extend(30_u32.to_be_bytes());
    let mut stream = Vec::new();
    page(&mut stream, 40, u32::MAX, 0);
    segment_header(&mut stream, 1, 38, &[], u32::MAX);
    stream.extend(&body);
    // The segments after it are found.
    segment(&mut stream, 2, 50, &[], &29_u32.to_be_bytes());
    let mut dot = placement(1, 1, 39, 29, 0);
    dot.extend([1, 0x26, 0xa8]);
    segment(&mut stream, 3, 38, &[], &dot);
    segment(&mut stream, 4, 49, &[], &[]);
    let mut expected = picture;
    expected.pixels[29 * 40 + 39] = 1;
    decode(&stream, &[], &expected)
}

#[test]
fn file_headers_in_both_organizations() -> Result<(), Error> {
    let picture = drawing(33, 21);
    let body = generic_body(&picture, 1, nominal(1), true);
    let stream = single(38, &picture, &body);
    let mut sequential = b"\x97JB2\r\n\x1a\n\x01\0\0\0\x01".to_vec();
    sequential.extend(&stream);
    segment(&mut sequential, 2, 49, &[], &[]);
    segment(&mut sequential, 3, 51, &[], &[]);
    decode(&sequential, &[], &picture)?;

    // Random access: all headers, then all data.
    let mut random = b"\x97JB2\r\n\x1a\n\x02".to_vec();
    segment_header(&mut random, 0, 48, &[], 19);
    segment_header(&mut random, 1, 38, &[], body.len() as u32 + 17);
    segment_header(&mut random, 2, 51, &[], 0);
    random.extend(&stream[11..30]);
    random.extend(&stream[41..]);
    decode(&random, &[], &picture)
}

#[test]
fn regions_combine_with_every_operator_and_clip() -> Result<(), Error> {
    let base = drawing(70, 50);
    let over = Picture::new(45, 30, |x, y| (x / 5 + y / 3) % 2 == 0);
    for black in [false, true] {
        for operator in 0..5 {
            for (x, y) in [(3, 4), (40, 35), (-20, -11), (200, 0), ((1 << 31) - 8, 0)] {
                let mut stream = Vec::new();
                page(&mut stream, 70, 50, u8::from(black) << 2);
                let mut expected = Picture::new(70, 50, |_, _| black);
                for (number, picture, x, y, operator) in
                    [(1, &base, 0, 0, 2), (2, &over, x, y, operator)]
                {
                    let (width, height) = (picture.width as u32, picture.height as u32);
                    let mut body = placement(width, height, x as u32, y as u32, operator);
                    body.extend(generic_body(picture, 0, nominal(0), false));
                    segment(&mut stream, number, 38, &[], &body);
                    expected.draw(picture, x, y, operator);
                }
                decode(&stream, &[], &expected)?;
            }
        }
    }
    Ok(())
}

#[test]
fn page_of_another_size_is_clipped_or_filled() -> Result<(), Error> {
    let picture = drawing(30, 20);
    let mut stream = Vec::new();
    page(&mut stream, 30, 20, 4);
    let mut body = placement(30, 20, 0, 0, 4);
    body.extend(generic_body(&picture, 0, nominal(0), false));
    segment(&mut stream, 1, 38, &[], &body);
    for (width, height) in [(12, 9), (50, 31)] {
        let mut expected = Picture::new(width, height, |_, _| true);
        expected.draw(&picture, 0, 0, 4);
        decode(&stream, &[], &expected)?;
    }
    Ok(())
}

#[test]
fn refinement_of_regions_and_of_the_page() -> Result<(), Error> {
    let first = drawing(61, 33);
    let second = Picture::new(61, 33, |x, y| {
        (first.at(x, y) != 0) != ((x * 5 + y * 3) % 41 == 0)
    });
    let nominal_at = [(-1, -1), (-1, -1)];
    for (small, at) in [
        (false, nominal_at),
        (true, nominal_at),
        (false, [(-17, 0), (30, 6)]),
        (false, [(9, -5), (-128, -128)]),
    ] {
        for typical in [false, true] {
            for from_page in [false, true] {
                let mut stream = Vec::new();
                page(&mut stream, 61, 33, 0x40);
                let mut body = placement(61, 33, 0, 0, 0);
                body.extend(generic_body(&first, 0, nominal(0), false));
                let kind = if from_page { 38 } else { 36 };
                segment(&mut stream, 1, kind, &[], &body);

                // Refine a part of the page, or the whole region.
                let (x, y) = if from_page { (13, 5) } else { (0, 0) };
                let part = Picture::new(61 - x, 33 - y, |i, j| second.at(x + i, y + j) != 0);
                let (width, height) = (part.width as u32, part.height as u32);
                let mut body = placement(width, height, x as u32, y as u32, 4);
                body.push(u8::from(small) | u8::from(typical) << 1);
                if !small {
                    body.extend(adaptive(&at));
                }
                let mut e = Encoder::new();
                let model = (small, at);
                let offset = (-x, -y);
                write_refinement(
                    &mut e,
                    &mut contexts(),
                    &part,
                    &first,
                    offset,
                    model,
                    typical,
                );
                body.extend(e.finish());
                let references: &[u32] = if from_page { &[] } else { &[1] };
                segment(&mut stream, 2, 42, references, &body);

                let mut expected = if from_page {
                    first.clone()
                } else {
                    Picture::new(61, 33, |_, _| false)
                };
                expected.draw(&part, x, y, 4);
                decode(&stream, &[], &expected)?;
            }
        }
    }
    Ok(())
}

fn letters() -> Vec<Picture> {
    [(5, 7), (9, 7), (12, 7), (4, 11), (70, 11), (3, 15)]
        .into_iter()
        .map(|(width, height)| {
            Picture::new(width, height, |x, y| {
                x == 0 || y == height - 1 || (x * width + y * 3) % 5 == 0
            })
        })
        .collect()
}

fn draw_instances(out: &mut Picture, symbols: &[Picture], instances: &[Instance], operator: u8) {
    for instance in instances {
        let refined = instance.refined.as_ref().map(|refined| &refined.picture);
        let symbol = refined.unwrap_or(&symbols[instance.id]);
        out.draw(symbol, instance.x, instance.y, operator);
    }
}

/// Lines of text in coding order for the given strips.
fn lines(symbols: &[Picture], flags: TextFlags) -> Vec<Instance> {
    let mut instances = Vec::new();
    for line in 0..4 {
        for column in 0..6 {
            let id = ((line * 5 + column * 7) % symbols.len() as i64) as usize;
            let symbol = &symbols[id];
            // Align the edge that the strip measures.
            let jitter = (line + column) % (1 << flags.strip_bits);
            let (mut x, mut y) = if flags.transposed {
                (24 * line + 8 + jitter, 15 * column - 9)
            } else {
                (18 * column - 7, 24 * line + 8 + jitter)
            };
            if flags.transposed && flags.corner & 2 != 0 {
                x -= symbol.width - 1;
            }
            if !flags.transposed && flags.corner & 1 == 0 {
                y -= symbol.height - 1;
            }
            instances.push(Instance::plain(id, x, y));
        }
    }
    instances
}

#[test]
fn text_in_every_direction_with_every_operator() -> Result<(), Error> {
    let symbols = letters();
    let new: Vec<_> = symbols.iter().cloned().map(Symbol::Direct).collect();
    let mut globals = Vec::new();
    let exported = vec![true; new.len()];
    let mut dictionary = DictionaryContexts::new();
    let body = dictionary_body(&[], &new, &exported, 0, None, 0, &mut dictionary);
    segment(&mut globals, 1, 0, &[], &body);
    for case in 0..64 {
        let flags = TextFlags {
            strip_bits: case % 4,
            corner: case / 4 % 4,
            transposed: case / 16 % 2 != 0,
            operator: (case * 7 + case / 16) % 4,
            black: case / 32 != 0,
            spacing: [0, 3, -16, 15][case as usize % 5 % 4],
            ..TextFlags::default()
        };
        let instances = lines(&symbols, flags);
        let mut expected = Picture::new(101, 90, |_, _| flags.black);
        draw_instances(&mut expected, &symbols, &instances, flags.operator as u8);
        let mut stream = Vec::new();
        page(&mut stream, 101, 90, 0);
        let mut body = placement(101, 90, 0, 0, 0);
        body.extend(text_body(&symbols, &instances, flags, Default::default()));
        segment(&mut stream, 2, 6, &[1], &body);
        decode(&stream, &globals, &expected)?;
    }
    Ok(())
}

fn touched_up(base: &Picture, width: i64, height: i64) -> Picture {
    Picture::new(width, height, |x, y| {
        (base.at(x, y) != 0) != ((x + 3 * y) % 13 == 5)
    })
}

/// A dictionary with refined and aggregate symbols, and text that refines.
#[test]
fn refined_and_aggregate_symbols_with_retained_contexts() -> Result<(), Error> {
    let base = letters();
    for small in [false, true] {
        let model = (small, [(-3, -1), (2, 2)]);
        let mut dictionary = DictionaryContexts::new();
        let new: Vec<_> = base.iter().cloned().map(Symbol::Direct).collect();
        let mut globals = Vec::new();
        // The first dictionary keeps some symbols and all contexts.
        let keep: Vec<_> = (0..6).map(|i| i != 1 && i != 4).collect();
        let body = dictionary_body(&[], &new, &keep, 1, None, 0x200, &mut dictionary);
        segment(&mut globals, 1, 0, &[], &body);
        let inputs: Vec<_> = [0, 2, 3, 5].map(|i: usize| base[i].clone()).into();

        let single = Refined {
            picture: touched_up(&inputs[1], 13, 9),
            dx: 1,
            dy: -1,
        };
        let mut both = Picture::new(20, 9, |_, _| false);
        let parts = vec![
            Instance::plain(0, 0, 1),
            Instance {
                id: 4,
                x: 6,
                y: 1,
                refined: Some(Refined {
                    picture: touched_up(&single.picture, 12, 8),
                    dx: 0,
                    dy: 2,
                }),
            },
        ];
        let mut symbols = inputs.clone();
        symbols.push(single.picture.clone());
        draw_instances(&mut both, &symbols, &parts, 0);
        symbols.push(both.clone());
        let new = [Symbol::Refined(1, single), Symbol::Aggregate(both, parts)];
        let all = [true; 6];
        dictionary.refinement = contexts();
        let body = dictionary_body(&inputs, &new, &all, 1, Some(model), 0x200, &mut dictionary);
        segment(&mut globals, 2, 0, &[1], &body);

        // The third one continues with the refinement contexts.
        let again = Refined {
            picture: touched_up(&symbols[5], 20, 9),
            dx: 0,
            dy: 0,
        };
        let exported = [false, true, true, true, true, true, true];
        let new = [Symbol::Refined(5, again.clone())];
        let body = dictionary_body(
            &symbols,
            &new,
            &exported,
            1,
            Some(model),
            0x100,
            &mut dictionary,
        );
        segment(&mut globals, 3, 0, &[2], &body);
        symbols.push(again.picture);
        symbols.remove(0);

        let flags = TextFlags {
            refine: true,
            small,
            corner: 1,
            ..TextFlags::default()
        };
        let mut instances = lines(&symbols, flags);
        for (i, instance) in instances.iter_mut().enumerate().skip(1).step_by(2) {
            let old = &symbols[instance.id];
            let picture = touched_up(old, old.width + i as i64 % 3 - 1, old.height + 2);
            instance.refined = Some(Refined {
                picture,
                dx: i as i64 % 5 - 2,
                dy: -(i as i64 % 2),
            });
        }
        let mut expected = Picture::new(110, 95, |_, _| false);
        draw_instances(&mut expected, &symbols, &instances, 0);
        let mut stream = Vec::new();
        page(&mut stream, 110, 95, 0);
        let mut body = placement(110, 95, 0, 0, 0);
        body.extend(text_body(&symbols, &instances, flags, model));
        segment(&mut stream, 4, 7, &[3], &body);
        decode(&stream, &globals, &expected)?;
    }
    Ok(())
}

/// Codes of the custom table below.
fn number(bits: &mut BitString, value: i64) {
    match value {
        -64..=63 => bits.code("0").number((value + 64) as u32, 7),
        64..=1087 => bits.code("10").number(value as u32 - 64, 10),
        ..=-65 => bits.code("1110").number((-65 - value) as u32, 32),
        _ => bits.code("1111").number(value as u32 - 1088, 32),
    };
}

fn out_of_band(bits: &mut BitString) {
    bits.code("110");
}

/// A table segment from -64 to 1087 with both ends open.
fn custom_table() -> Vec<u8> {
    // Three bits for prefix lengths, four for range lengths.
    let mut body = vec![1 | 2 << 1 | 3 << 4];
    body.extend((-64_i32).to_be_bytes());
    body.extend(1088_i32.to_be_bytes());
    let mut bits = BitString::default();
    for (prefix, range) in [(1, 7), (2, 10)] {
        bits.number(prefix, 3).number(range, 4);
    }
    bits.number(4, 3).number(4, 3).number(3, 3);
    body.extend(bits.finish());
    body
}

/// Codes values from 0 with table B.1.
fn table_1(bits: &mut BitString, value: u32) {
    match value {
        0..=15 => bits.code("0").number(value, 4),
        16..=271 => bits.code("10").number(value - 16, 8),
        _ => bits.code("110").number(value - 272, 16),
    };
}

/// Huffman coding with custom tables for everything.
#[test]
fn huffman_symbols_and_text_with_custom_tables() -> Result<(), Error> {
    let base = letters();
    let model = (false, [(-1, -1), (-1, -1)]);
    let mut stream = Vec::new();
    let mut globals = Vec::new();
    segment(&mut globals, 1, 53, &[], &custom_table());

    // Height, width and size tables are custom, the bitmaps uncompressed.
    let mut bits = BitString::default();
    let mut last_height = 0;
    for class in base.chunk_by(|a, b| a.height == b.height) {
        number(&mut bits, class[0].height - last_height);
        last_height = class[0].height;
        let mut last_width = 0;
        for symbol in class {
            number(&mut bits, symbol.width - last_width);
            last_width = symbol.width;
        }
        out_of_band(&mut bits);
        number(&mut bits, 0);
        let mut left = 0;
        let mut sheet = Picture::new(
            class.iter().map(|symbol| symbol.width).sum(),
            last_height,
            |_, _| false,
        );
        for symbol in class {
            sheet.draw(symbol, left, 0, 4);
            left += symbol.width;
        }
        bits.bytes(&sheet.packed());
    }
    for run in export_runs(&[true; 6]) {
        table_1(&mut bits, run as u32);
    }
    let mut body = (1_u16 | 3 << 2 | 3 << 4 | 1 << 6).to_be_bytes().to_vec();
    body.extend([0, 0, 0, 6, 0, 0, 0, 6]);
    body.extend(bits.finish());
    segment(&mut globals, 2, 0, &[1, 1, 1], &body);

    // One refined symbol after them: tables B.15 and B.1, arithmetic data.
    let refined = Refined {
        picture: touched_up(&base[2], 12, 7),
        dx: 0,
        dy: 0,
    };
    let coded = |base: &Picture, refined: &Refined, statistics: &mut _| {
        let mut e = Encoder::new();
        let offset = (
            ((refined.picture.width - base.width) >> 1) + refined.dx,
            ((refined.picture.height - base.height) >> 1) + refined.dy,
        );
        write_refinement(
            &mut e,
            statistics,
            &refined.picture,
            base,
            offset,
            model,
            false,
        );
        e.finish()
    };
    let mut bits = BitString::default();
    number(&mut bits, 7);
    number(&mut bits, 12);
    table_1(&mut bits, 1);
    bits.number(2, 3).code("0").code("0");
    let data = coded(&base[2], &refined, &mut contexts());
    table_1(&mut bits, data.len() as u32);
    bits.bytes(&data);
    out_of_band(&mut bits);
    for run in export_runs(&[true; 7]) {
        table_1(&mut bits, run as u32);
    }
    let mut body = (3_u16 | 3 << 2 | 3 << 4).to_be_bytes().to_vec();
    body.extend(adaptive(&model.1));
    body.extend([0, 0, 0, 7, 0, 0, 0, 1]);
    body.extend(bits.finish());
    segment(&mut globals, 3, 0, &[1, 2, 1], &body);
    let mut symbols = base;
    symbols.push(refined.picture);

    // Text with custom tables for all eight kinds of values.
    let flags = TextFlags {
        refine: true,
        strip_bits: 2,
        ..TextFlags::default()
    };
    let mut instances = lines(&symbols, flags);
    let old = symbols[instances[3].id].clone();
    instances[3].refined = Some(Refined {
        picture: touched_up(&old, old.width + 1, old.height),
        dx: 1,
        dy: 0,
    });
    let mut bits = BitString::default();
    // Every symbol gets a code of three bits by run code 3.
    for code in 0..35 {
        bits.number(u32::from(code == 3), 4);
    }
    for _ in &symbols {
        bits.code("0");
    }
    bits.align();
    let mut statistics = contexts();
    text_values(&symbols, &instances, flags, |value| {
        use support::Value;
        match value {
            Value::Strip(value) | Value::First(value) | Value::Distance(Some(value)) => {
                number(&mut bits, value);
            }
            Value::Distance(None) => out_of_band(&mut bits),
            Value::Within(value) => {
                bits.number(value as u32, 2);
            }
            Value::Symbol(id) => {
                bits.number(id as u32, 3);
            }
            Value::IsRefined(refined) => {
                bits.number(refined.into(), 1);
            }
            Value::Refined(base, refined) => {
                number(&mut bits, refined.picture.width - base.width);
                number(&mut bits, refined.picture.height - base.height);
                number(&mut bits, refined.dx);
                number(&mut bits, refined.dy);
                let data = coded(base, refined, &mut statistics);
                number(&mut bits, data.len() as i64);
                bits.bytes(&data);
            }
        }
    });
    let mut expected = Picture::new(120, 95, |_, _| false);
    draw_instances(&mut expected, &symbols, &instances, 0);
    page(&mut stream, 120, 95, 0);
    let mut body = placement(120, 95, 0, 0, 0);
    body.extend((flags.bits() | 1).to_be_bytes());
    body.extend(0x7fff_u16.to_be_bytes());
    body.extend(adaptive(&model.1));
    body.extend((instances.len() as u32).to_be_bytes());
    body.extend(bits.finish());
    segment(&mut stream, 4, 6, &[3, 1, 1, 1, 1, 1, 1, 1, 1], &body);
    decode(&stream, &globals, &expected)
}

struct Halftone {
    template: u8,
    skip: bool,
    operator: u8,
    black: bool,
    /// Grid origin and vector in 1/256 pixels.
    x: i32,
    y: i32,
    dx: u16,
    dy: u16,
}

#[test]
fn halftones_on_turned_grids() -> Result<(), Error> {
    const LEVELS: i64 = 11;
    let (width, height) = (6, 5);
    let patterns: Vec<_> = (0..LEVELS)
        .map(|level| Picture::new(width, height, |x, y| (x * 7 + y * 11) % 30 < level * 3))
        .collect();
    let (columns, rows) = (19, 14);
    let gray = |column: i64, row: i64| (column * 3 + row * row) % LEVELS;
    for case in 0..20_u8 {
        let halftone = Halftone {
            template: case % 4,
            skip: case % 3 == 0,
            operator: case % 5,
            black: case % 7 == 3,
            x: [0, -900, 4000][usize::from(case) % 3],
            y: [0, 5000, -1200][usize::from(case) % 3],
            dx: [6 * 256, 1500, 1100][usize::from(case) % 3],
            dy: [0, 380, 900][usize::from(case) % 3],
        };
        let flags = halftone.template << 1;
        let mut e = Encoder::new();
        let mut sheet = Picture::new(width * LEVELS, height, |_, _| false);
        for (left, pattern) in (0..).step_by(6).zip(&patterns) {
            sheet.draw(pattern, left, 0, 4);
        }
        let mut at = nominal(halftone.template).to_vec();
        at[0] = (-(width as i8), 0);
        let model = (halftone.template, &at[..]);
        write_generic(&mut e, &mut contexts(), &sheet, model, false, None);
        let mut stream = Vec::new();
        page(&mut stream, 90, 70, 0);
        let mut body = vec![flags, width as u8, height as u8];
        body.extend((LEVELS as u32 - 1).to_be_bytes());
        body.extend(e.finish());
        segment(&mut stream, 1, 16, &[], &body);

        let position = |column: i64, row: i64| {
            let (dx, dy) = (i64::from(halftone.dx), i64::from(halftone.dy));
            (
                (i64::from(halftone.x) + row * dy + column * dx) >> 8,
                (i64::from(halftone.y) + row * dx - column * dy) >> 8,
            )
        };
        let (region_width, region_height) = (80, 60);
        let skip = Picture::new(columns, rows, |column, row| {
            let (x, y) = position(column, row);
            let inside = x + width > 0 && x < region_width && y + height > 0 && y < region_height;
            halftone.skip && !inside
        });
        let mut region = Picture::new(region_width, region_height, |_, _| halftone.black);
        for row in 0..rows {
            for column in 0..columns {
                let (x, y) = position(column, row);
                let pattern = &patterns[gray(column, row) as usize];
                region.draw(pattern, x, y, halftone.operator);
            }
        }
        let mut body = placement(region_width as u32, region_height as u32, 4, 7, 0);
        body.push(
            flags
                | u8::from(halftone.skip) << 3
                | halftone.operator << 4
                | u8::from(halftone.black) << 7,
        );
        for value in [columns as i32, rows as i32, halftone.x, halftone.y] {
            body.extend(value.to_be_bytes());
        }
        body.extend(halftone.dx.to_be_bytes());
        body.extend(halftone.dy.to_be_bytes());
        // Four Gray coded bit planes, highest first.
        let mut e = Encoder::new();
        let mut statistics = contexts();
        for plane in (0..4).rev() {
            let picture = Picture::new(columns, rows, |column, row| {
                let value = gray(column, row);
                skip.at(column, row) == 0 && (value ^ value >> 1) >> plane & 1 != 0
            });
            let model = (halftone.template, nominal(halftone.template));
            let skip = halftone.skip.then_some(&skip);
            write_generic(&mut e, &mut statistics, &picture, model, false, skip);
        }
        body.extend(e.finish());
        segment(&mut stream, 2, 22, &[1], &body);
        let mut expected = Picture::new(90, 70, |_, _| false);
        expected.draw(&region, 4, 7, 0);
        decode(&stream, &[], &expected)?;
    }
    Ok(())
}

#[test]
fn mmr_patterns_and_planes_with_end_codes() -> Result<(), Error> {
    // Two patterns of 8×1: white, then black. In MMR a row of eight white
    // and eight black pixels is horizontal mode with runs 8 and 8.
    let mut bits = BitString::default();
    bits.code("001").code("10011").code("000101");
    bits.code("000000000001000000000001");
    let mut stream = Vec::new();
    page(&mut stream, 32, 1, 0);
    let mut body = vec![1, 8, 1, 0, 0, 0, 1];
    body.extend(bits.finish());
    segment(&mut stream, 1, 16, &[], &body);
    // One plane of four cells: white, black, black, white.
    let mut body = placement(32, 1, 0, 0, 0);
    body.push(1);
    for value in [4_u32, 1, 0, 0] {
        body.extend(value.to_be_bytes());
    }
    body.extend([8, 0, 0, 0]);
    let mut bits = BitString::default();
    // Horizontal mode with runs 1 and 2, then the change at the end.
    bits.code("001").code("000111").code("11").code("1");
    body.extend(bits.finish());
    segment(&mut stream, 2, 23, &[1], &body);
    let expected = Picture::new(32, 1, |x, _| (8..24).contains(&x));
    decode(&stream, &[], &expected)
}

#[test]
fn damage_keeps_what_was_decoded() -> Result<(), Error> {
    let picture = drawing(200, 120);
    let body = generic_body(&picture, 0, nominal(0), false);
    let whole = single(38, &picture, &body);
    let samples = picture.samples();
    let decode = |data: &[u8]| decode_image(data, &[], 200, 120, Limits::default());

    // A stream that ends early shows the rows before the end.
    let cut = decode(&whole[..whole.len() / 2])?;
    assert!(!cut.complete);
    let same = cut.samples.iter().zip(&samples);
    let same = same.take_while(|(a, b)| a == b).count();
    assert!((25 * 20..25 * 100).contains(&same), "{same}");

    // A broken segment does not hide the next one, and trailing bytes after
    // the last segment are ignored.
    let mut stream = Vec::new();
    page(&mut stream, 200, 120, 0);
    let mut text = placement(10, 10, 0, 0, 0);
    text.extend([0, 0, 0, 0, 0, 1, 0x55]);
    segment(&mut stream, 1, 6, &[9], &text);
    segment(&mut stream, 2, 63, &[], &[1, 2, 3]);
    let mut region = placement(200, 120, 0, 0, 0);
    region.extend(&body);
    segment(&mut stream, 3, 38, &[], &region);
    stream.extend([0; 5]);
    let kept = decode(&stream)?;
    assert!(!kept.complete);
    assert_eq!(kept.samples, samples);

    // Without a page segment, the image has the dimensions.
    let bare = decode(&whole[30..])?;
    assert!(!bare.complete);
    assert_eq!(bare.samples, samples);

    // MMR data that turns invalid keeps its complete rows, here eight white
    // ones on a black page.
    let mut region = placement(200, 120, 0, 0, 4);
    region.extend([1, 0xff, 0, 0, 0]);
    let mut stream = Vec::new();
    page(&mut stream, 200, 120, 4);
    segment(&mut stream, 1, 38, &[], &region);
    let rows = decode(&stream)?;
    assert!(!rows.complete);
    let (white, black) = rows.samples.split_at(25 * 8);
    assert!(white.iter().all(|&byte| byte == 0xff));
    assert!(black.iter().all(|&byte| byte == 0));
    Ok(())
}

#[test]
fn damaged_dictionary_keeps_its_first_symbols() -> Result<(), Error> {
    let symbols = letters();
    let new: Vec<_> = symbols.iter().cloned().map(Symbol::Direct).collect();
    let mut dictionary = DictionaryContexts::new();
    let body = dictionary_body(&[], &new, &[true; 6], 0, None, 0, &mut dictionary);
    let mut stream = Vec::new();
    page(&mut stream, 60, 20, 0);
    // Invalid from about the third symbol on: a stuffed marker ends the data.
    let mut broken = body.clone();
    broken.truncate(body.len() / 2);
    segment(&mut stream, 1, 0, &[], &broken);
    let instances = [Instance::plain(0, 3, 4), Instance::plain(1, 12, 4)];
    let mut region = placement(60, 20, 0, 0, 0);
    let flags = TextFlags {
        corner: 1,
        ..TextFlags::default()
    };
    region.extend(text_body(&symbols, &instances, flags, Default::default()));
    segment(&mut stream, 2, 6, &[1], &region);
    let decoded = decode_image(&stream, &[], 60, 20, Limits::default())?;
    let mut expected = Picture::new(60, 20, |_, _| false);
    draw_instances(&mut expected, &symbols, &instances, 0);
    assert!(decoded.samples == expected.samples());
    Ok(())
}

/// Every truncation and many corruptions end without a panic.
#[test]
fn corrupt_streams_never_panic() {
    let symbols = letters();
    let new: Vec<_> = symbols.iter().cloned().map(Symbol::Direct).collect();
    let mut dictionary = DictionaryContexts::new();
    let mut stream = Vec::new();
    page(&mut stream, 100, 90, 0);
    segment(&mut stream, 1, 53, &[], &custom_table());
    let body = dictionary_body(&[], &new, &[true; 6], 0, None, 0, &mut dictionary);
    segment(&mut stream, 2, 0, &[1], &body);
    let flags = TextFlags {
        strip_bits: 1,
        ..TextFlags::default()
    };
    let instances = lines(&symbols, flags);
    let mut region = placement(100, 90, 0, 0, 0);
    region.extend(text_body(&symbols, &instances, flags, Default::default()));
    segment(&mut stream, 3, 6, &[2], &region);
    let picture = drawing(50, 20);
    for kind in [36, 38] {
        let mut region = placement(50, 20, 10, 10, 2);
        region.extend(generic_body(&picture, 3, nominal(3), true));
        segment(&mut stream, 4, kind, &[], &region);
    }
    let mut region = placement(50, 20, 10, 10, 2);
    region.extend([1, 0x55, 0x12, 0x99, 0x31]);
    segment(&mut stream, 5, 42, &[4], &region);
    let mut patterns = vec![0, 4, 4, 0, 0, 0, 9];
    patterns.extend(adaptive(nominal(0)));
    patterns.extend([0x31, 0x99, 0x77, 0x12]);
    segment(&mut stream, 6, 16, &[], &patterns);
    let mut region = placement(50, 20, 10, 10, 2);
    region.extend([
        8, 0, 0, 0, 9, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 1, 0,
    ]);
    region.extend([0x31, 0x99, 0x77, 0x12]);
    segment(&mut stream, 7, 22, &[6], &region);
    let limits = Limits {
        max_memory_bytes: 1 << 22,
        max_work: 1 << 18,
        ..Limits::default()
    };
    for length in 0..stream.len() {
        let _ = decode_image(&stream[..length], &[], 100, 90, limits);
    }
    let mut seed = 0x2ac5_8361_u32;
    for case in 0..6000 {
        let mut data = stream.clone();
        for _ in 0..=case % 4 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = (seed >> 8) as usize % data.len();
            data[at] = match seed & 3 {
                0 => 0xff,
                1 => 0,
                2 => data[at] ^ 1 << (seed >> 2 & 7),
                _ => (seed >> 24) as u8,
            };
        }
        let globals = if case % 5 == 0 { &data[30..] } else { &[] };
        let _ = decode_image(&data, globals, 100, 90, limits);
    }
}

/// Small streams that ask for much. Larger limits only take longer.
#[test]
fn hostile_streams_stay_within_the_limits() {
    let limits = Limits {
        max_work: 1 << 22,
        ..Limits::default()
    };
    let run = |width, height, segments: &[(u8, &[u32], Vec<u8>)]| {
        let mut stream = Vec::new();
        page(&mut stream, width, height, 0);
        for (number, (kind, references, body)) in (1..).zip(segments) {
            segment(&mut stream, number, *kind, references, body);
        }
        let result = decode_image(&stream, &[], width, height, limits);
        result.map(|decoded| decoded.complete)
    };
    let at = adaptive(nominal(0));
    let generic = |width, height, x, data: &[u8]| {
        let mut body = placement(width, height, x, 0, 0);
        body.push(0);
        body.extend(&at);
        body.extend(data);
        body
    };
    // 900 megapixels in four bytes.
    let huge = generic(30_000, 30_000, 0, &[0x12, 0x34, 0x56, 0x78]);
    assert_eq!(run(30_000, 30_000, &[(38, &[], huge)]), Ok(false));
    // One pixel wide and 2^29 high.
    let thin = generic(1, 1 << 29, 0, &[0; 32]);
    assert_eq!(run(1, 1 << 29, &[(38, &[], thin)]), Err(Error::Limit));
    // A region of any size outside of the page.
    let outside = generic(16, 1, 0x7fff_fff8, &[0x12]);
    assert_eq!(run(64, 64, &[(38, &[], outside)]), Ok(true));
    let wide = generic(u32::MAX, u32::MAX, 0, &[0x12]);
    assert_eq!(run(64, 64, &[(38, &[], wide)]), Err(Error::Limit));
    // Two billion symbols in four bytes.
    let dictionary = |exported: u32, new: u32, data: &[u8]| {
        let mut body = vec![0, 0];
        body.extend(&at);
        body.extend(exported.to_be_bytes());
        body.extend(new.to_be_bytes());
        body.extend(data);
        body
    };
    let many = dictionary(1, 2_000_000_000, &[0x12, 0x34, 0x56, 0x78]);
    assert_eq!(run(64, 64, &[(0, &[], many)]), Err(Error::Limit));
    // Export runs that are all empty.
    let empty = dictionary(1, 1, &[0x94, 0xa8, 0xba, 0x7f, 0xff, 0x7f, 0xff, 0xac]);
    assert_eq!(run(64, 64, &[(0, &[], empty)]), Err(Error::Malformed));
    // MMR data without any code.
    let mut still = placement(4096, 4096, 0, 0, 0);
    still.push(1);
    still.extend([0; 64]);
    assert_eq!(run(4096, 4096, &[(38, &[], still)]), Err(Error::Malformed));
    // Refined text without symbols.
    let mut text = placement(64, 64, 0, 0, 0);
    text.extend([0, 5, 0, 0x30, 0, 0, 0, 1]);
    text.extend([0; 26]);
    assert!(run(64, 64, &[(6, &[], text)]).is_err());
    // A grid of 2^60 patterns.
    let patterns = vec![1, 8, 8, 0, 0, 0, 0, 0xff];
    let mut halftone = placement(64, 64, 0, 0, 0);
    halftone.push(1);
    halftone.extend([0x3f, 0xff, 0xff, 0xff, 0x3f, 0xff, 0xff, 0xff]);
    halftone.extend([0; 12]);
    let segments: [(u8, &[u32], _); 2] = [(16, &[], patterns), (22, &[1], halftone)];
    assert_eq!(run(64, 64, &segments), Err(Error::Limit));
    // Segments that refer to themselves or to nothing.
    let itself = dictionary(1, 0, &[0x12]);
    assert!(run(64, 64, &[(0, &[1], itself)]).is_err());
    // An end of file alone, as data and as globals.
    let end = [0, 0, 0, 0, 0x33, 0, 1, 0, 0, 0, 0];
    let alone = decode_image(&end, &end, 64, 64, limits);
    assert_eq!(alone.map(|decoded| decoded.complete), Err(Error::Malformed));
}

#[test]
fn page_limits_are_exact() -> Result<(), Error> {
    let mut stream = Vec::new();
    page(&mut stream, 64, 10, 0);
    let mut limits = Limits {
        max_page_bytes: 80,
        max_memory_bytes: 80,
        ..Limits::default()
    };
    assert!(decode_image(&stream, &[], 64, 10, limits)?.complete);
    assert_eq!(
        decode_image(&stream, &[], 65, 10, limits),
        Err(Error::Limit)
    );
    assert_eq!(
        decode_image(&stream, &[], 0, 10, limits),
        Err(Error::Malformed)
    );
    limits.max_memory_bytes = 79;
    assert_eq!(
        decode_image(&stream, &[], 64, 10, limits),
        Err(Error::Limit)
    );
    Ok(())
}

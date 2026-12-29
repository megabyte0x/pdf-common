//! Decodes embedded JBIG2 streams for a look or a timing.
//!
//! `decode DATA WIDTH HEIGHT [--globals FILE] [--output FILE.pbm] [--repeat N]`
//! prints the best time of N runs and can write the picture as a PBM file.

#![allow(clippy::print_stdout)]

use pdfc_jbig2::{Limits, decode_image};
use std::{error::Error, fs, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut positional = Vec::new();
    let mut globals = Vec::new();
    let mut output = None;
    let mut repeat = 1_u32;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or("an option needs a value");
        match argument.as_str() {
            "--globals" => globals = fs::read(value()?)?,
            "--output" => output = Some(value()?),
            "--repeat" => repeat = value()?.parse()?,
            _ => positional.push(argument),
        }
    }
    let [data, width, height] = positional.as_slice() else {
        return Err("usage: decode DATA WIDTH HEIGHT [options]".into());
    };
    let data = fs::read(data)?;
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    let mut best = f64::INFINITY;
    let mut result = None;
    for _ in 0..repeat.max(1) {
        let start = Instant::now();
        result = Some(decode_image(
            &data,
            &globals,
            width,
            height,
            Limits::default(),
        ));
        best = best.min(start.elapsed().as_secs_f64());
    }
    let megapixels = f64::from(width) * f64::from(height) / 1e6;
    let picture = result.ok_or("nothing decoded")?;
    println!(
        "{:.3} ms, {:.3} ms per megapixel, {}",
        best * 1e3,
        best * 1e3 / megapixels,
        match &picture {
            Ok(picture) if picture.complete => "complete".to_owned(),
            Ok(_) => "partial".to_owned(),
            Err(error) => error.to_string(),
        }
    );
    if let (Some(path), Ok(picture)) = (output, picture) {
        // PBM has black as one, PDF as zero.
        let mut file = format!("P4\n{width} {height}\n").into_bytes();
        let stride = width.div_ceil(8) as usize;
        for row in picture.samples.chunks(stride) {
            file.extend(row.iter().map(|sample| !sample));
            if let Some(last) = file.last_mut() {
                *last &= 0xff << (width.next_multiple_of(8) - width);
            }
        }
        fs::write(path, file)?;
    }
    Ok(())
}

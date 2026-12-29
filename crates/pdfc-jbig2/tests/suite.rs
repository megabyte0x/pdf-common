//! Streams of the `SerenityOS` JBIG2 test suite, which are not in this
//! repository. Set `PDFC_JBIG2_SUITE` to a directory of embedded streams
//! `NAME.jb2`, optional `NAME.globales.jb2` or `NAME.globals.jb2`, and the
//! picture that all of them hold as the only `.pbm` file.

use pdfc_jbig2::{Limits, decode_image};
use std::{error::Error, fs, path::Path};

/// Width, height and rows of a binary PBM file without comments.
fn read_pbm(data: &[u8]) -> Option<(u32, u32, &[u8])> {
    let mut lines = data.splitn(3, |&b| b == b'\n');
    let magic = lines.next()?;
    let size = str::from_utf8(lines.next()?).ok()?;
    let (width, height) = size.split_once(' ')?;
    let rows = lines.next()?;
    (magic == b"P4").then_some((width.parse().ok()?, height.parse().ok()?, rows))
}

#[test]
fn every_variant_decodes_to_the_same_picture() -> Result<(), Box<dyn Error>> {
    let Some(directory) = std::env::var_os("PDFC_JBIG2_SUITE") else {
        return Ok(());
    };
    let directory = Path::new(&directory);
    let mut names = Vec::new();
    let mut picture = None;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let name = path.to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".jb2") {
            if !stem.ends_with(".globales") && !stem.ends_with(".globals") {
                names.push(stem.to_owned());
            }
        } else if path.extension().is_some_and(|e| e == "pbm") {
            picture = Some(fs::read(path)?);
        }
    }
    let picture = picture.ok_or("no picture")?;
    let (width, height, rows) = read_pbm(&picture).ok_or("not a binary PBM file")?;
    let mut failed = Vec::new();
    names.sort();
    for name in &names {
        let data = fs::read(format!("{name}.jb2"))?;
        let globals = ["globales", "globals"]
            .iter()
            .find_map(|kind| fs::read(format!("{name}.{kind}.jb2")).ok())
            .unwrap_or_default();
        let result = decode_image(&data, &globals, width, height, Limits::default());
        let equal = result.as_ref().is_ok_and(|decoded| {
            let mask = 0xff_u8 << (width.next_multiple_of(8) - width);
            let stride = width.div_ceil(8) as usize;
            decoded.samples.len() == rows.len()
                && (decoded.samples.iter().zip(rows).enumerate()).all(|(i, (&a, &b))| {
                    let mask = if i % stride == stride - 1 { mask } else { 0xff };
                    a & mask == !b & mask
                })
        });
        if !equal || !result.as_ref().is_ok_and(|decoded| decoded.complete) {
            failed.push(format!(
                "{name}: equal {equal}, {:?}",
                result.map(|decoded| decoded.complete)
            ));
        }
    }
    assert_ne!(names.len(), 0);
    assert!(
        failed.is_empty(),
        "{} of {} failed:\n{}",
        failed.len(),
        names.len(),
        failed.join("\n")
    );
    Ok(())
}

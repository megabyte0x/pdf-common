# Edit, merge and sign

Everything here works on whole files in memory, except `merge_files`. Pages are counted from 0. The samples use two groups:

```sh
cargo add pdfc --features pdf,signatures
```

## Merge many files

`merge_files` reads one file at a time and writes the result as it goes. Merging 589 files (290 MB) peaked at 72 MB of memory. The same merge took 1.2 GB in 0.1.1.

```rust
use pdfc::ops::merge::{MergeOptions, merge_files};
use std::{fs::File, io::{BufWriter, Write}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = BufWriter::new(File::create("merged.pdf")?);
    merge_files(&["a.pdf", "b.pdf", "c.pdf"], &MergeOptions::default(), &mut out)?;
    out.flush()?;
    Ok(())
}
```

If a merge fails, delete the file it was writing. For a few small files, `merge_pdfs` takes and returns bytes.

Merging keeps bookmarks, links, form fields, attachments, layers and tags. Signed files are refused, because merging breaks their signatures. `MergeOptions::signatures` can drop the signatures instead.

## Turn the pages you pick

```rust
use pdfc::ops::{Turn, pages::edit_bytes, rotate_pages};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scan = std::fs::read("scan.pdf")?;
    // Turn the second and fourth page a quarter turn clockwise.
    let fixed = edit_bytes(&scan, |doc| rotate_pages(doc, Some(&[1, 3]), Turn::By(90)))?;
    std::fs::write("fixed.pdf", fixed)?;
    Ok(())
}
```

`Turn::To(0)` sets a page upright, however it was turned before. `None` in place of the list turns every page.

## Lay one PDF over another

Page 1 goes on page 1, page 2 on page 2, and so on.

```rust
use pdfc::ops::{OverlayOptions, WhenShort, doc, overlay_pages, pages::edit_bytes};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (letter, paper) = (std::fs::read("letter.pdf")?, std::fs::read("letterhead.pdf")?);
    let paper = doc::open(&paper)?;
    let mut options = OverlayOptions::default();
    options.stamp.placement.underneath = true;
    options.when_short = WhenShort::RepeatLast;
    let out = edit_bytes(&letter, |doc| overlay_pages(doc, &paper, &options))?;
    std::fs::write("out.pdf", out)?;
    Ok(())
}
```

`overlay_pairs` takes any pairs of pages you list. Links, notes and form fields of the overlaid pages are not carried over.

## Sign where people can see it

pdf-common never holds your private key. It prepares the file and hands you the bytes to sign, so the key can stay in software, on a token or with a service.

```rust
use pdfc::sign::SignError;
use pdfc::sign::encode::SignerIdentity;
use pdfc::sign::signing::{SigningOptions, sign_visible};
use pdfc::sign::visible::{Look, Place, Visible, description};

fn sign(
    file: &[u8],
    now: i64, // seconds since 1970
    me: &SignerIdentity<'_>,
    my_key: &mut dyn FnMut(&[u8]) -> Result<Vec<u8>, SignError>,
) -> Result<Vec<u8>, SignError> {
    let options = SigningOptions {
        signer_name: Some("Maya Stone"),
        reason: Some("Approved"),
        time: Some(now),
        ..SigningOptions::default()
    };
    let lines = description(&options);
    let visible = Visible {
        // The first page: left, bottom, right and top, in points.
        place: Some(Place { page: 0, rect: [60., 60., 260., 120.] }),
        look: Look::Text(&lines),
        tooltip: None,
    };
    sign_visible(file, &options, &visible, me, my_key, None)
}
```

`Look::Page` shows a page of another PDF instead, such as a drawn signature. `signing::sign` signs without showing anything. [PDF 2.0 in pdf-common](PDF20.md#verifying-signatures) has the details, and how to verify a signature.

## Lock a file for one person

`doc::save_encrypted` locks a file with a password. `doc::save_encrypted_for` locks it for the holder of a certificate, so there is no password to share. See [encryption for certificates](PDF20.md#encryption-for-certificates).

## Remove the author and title

Since 0.2.0, merged and split files keep the title, author and other information of their source. That can be personal data. To take it out:

```rust
use pdfc::ops::{metadata, pages::edit_bytes};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let merged = std::fs::read("merged.pdf")?;
    let clean = edit_bytes(&merged, |doc| {
        metadata::clear_info(doc);
        metadata::remove_xmp(doc)
    })?;
    std::fs::write("clean.pdf", clean)?;
    Ok(())
}
```

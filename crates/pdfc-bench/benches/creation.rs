//! Matched PDF workloads and optional external engines.
#![allow(clippy::expect_used)]
use pdfc_bench::{harness::Harness, image_pdf, pptx_decks, text_pdf};
use pdfc_build::{Builder, Font, StandardFont};
use pdfc_compress::{Policy, compress, compress_at_dpi};
use std::fmt::Write;
use std::{fs, path::Path, process::Command, time::Instant};

fn build() -> Vec<u8> {
    let mut pdf = Builder::new();
    let font = Font::from(StandardFont::Helvetica);
    for number in 1..=20 {
        let page = pdf.add_page(595., 842.).expect("page");
        for line in 0..45 {
            pdf.text(
                page,
                &font,
                11.,
                [72., 760. - 15. * f64::from(line)],
                [0.; 3],
                &format!(
                    "Page {number} line {line}: offline PDF tools keep every byte on the device."
                ),
            )
            .expect("line");
        }
    }
    pdf.save().expect("save")
}

fn lopdf_compress(input: &[u8]) -> Vec<u8> {
    let mut pdf = lopdf::Document::load_mem(input).expect("read");
    pdf.compress();
    let mut bytes = Vec::new();
    pdf.save_modern(&mut bytes).expect("write");
    bytes
}

fn external(command: &mut Command, output: &Path, pages: usize) -> Option<f64> {
    let start = Instant::now();
    let status = command.output().ok()?;
    let elapsed = start.elapsed().as_secs_f64();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let result = fs::read(output).expect("external PDF");
    assert_eq!(
        lopdf::Document::load_mem(&result)
            .expect("valid PDF")
            .get_pages()
            .len(),
        pages
    );
    if command.get_program() == "node" {
        return Some(
            String::from_utf8_lossy(&status.stdout)
                .trim()
                .parse()
                .expect("JS median"),
        );
    }
    Some(elapsed)
}

fn office_input(ext: &str) -> Vec<u8> {
    if ext == "pptx" {
        return pptx_decks::text_deck().write().expect("slides");
    }
    let mut zip = pdfc_zip::ZipWriter::new();
    let mut add = |path: &str, data: &str| {
        zip.add_file(path, data.as_bytes(), &pdfc_zip::FileOptions::default())
            .expect("package");
    };
    let (dir, part, kind) = if ext == "docx" {
        ("word", "document", "wordprocessingml")
    } else {
        ("xl", "workbook", "spreadsheetml")
    };
    let main = format!("{dir}/{part}.xml");
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ns = "http://schemas.openxmlformats.org/package/2006/relationships";
    let sheet = if ext == "xlsx" {
        r#"<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
    } else {
        ""
    };
    add(
        "[Content_Types].xml",
        &format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/{main}" ContentType="application/vnd.openxmlformats-officedocument.{kind}.{}.main+xml"/>{sheet}</Types>"#,
            if ext == "xlsx" { "sheet" } else { "document" }
        ),
    );
    add(
        "_rels/.rels",
        &format!(
            r#"<Relationships xmlns="{ns}"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="{main}"/></Relationships>"#
        ),
    );
    if ext == "docx" {
        let body = "<w:p><w:r><w:t>Quarterly update</w:t></w:r></w:p>".repeat(12);
        add(
            &main,
            &format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
            ),
        );
    } else {
        let ss = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        add(
            &main,
            &format!(
                r#"<workbook xmlns="{ss}" xmlns:r="{rel}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            ),
        );
        add(
            "xl/_rels/workbook.xml.rels",
            &format!(
                r#"<Relationships xmlns="{ns}"><Relationship Id="rId1" Type="{rel}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
            ),
        );
        let mut rows = String::with_capacity(1536);
        for r in 1..=24 {
            write!(rows, r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c></row>"#).expect("row");
        }
        add(
            "xl/worksheets/sheet1.xml",
            &format!(r#"<worksheet xmlns="{ss}"><sheetData>{rows}</sheetData></worksheet>"#),
        );
    }
    zip.finish().expect("zip")
}

fn main() {
    let mut h = Harness::from_args();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .canonicalize()
        .expect("workspace target")
        .join(format!("conversion-{}", std::process::id()));
    fs::create_dir(&dir).expect("scratch");
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let node_modules = format!("{manifest_dir}/node_modules");
    let pdflib_out = dir.join("pdf-lib.pdf");
    h.group("build/text-20p")
        .ours("pdfc-build", build)
        .reference_external("pdf-lib", || {
            if !Command::new("node")
                .env("NODE_PATH", &node_modules)
                .args(["-e", "require.resolve('pdf-lib')"])
                .output()
                .ok()?
                .status
                .success()
            {
                return None;
            }
            external(
                Command::new("node")
                    .env("NODE_PATH", &node_modules)
                    .args(["-e", include_str!("creation.cjs"), "pdf-lib"])
                    .arg(&pdflib_out),
                &pdflib_out,
                20,
            )
        })
        .context("lopdf", || text_pdf(20, true));
    let image = image_pdf(1024, 1024);
    h.group("compress/lossless")
        .ours("pdfc-compress", || {
            compress(&image, Policy::Lossless).expect("lossless")
        })
        .reference("lopdf", || lopdf_compress(&image));
    let input = dir.join("image.pdf");
    fs::write(&input, &image).expect("image");
    let out = dir.join("downsample.pdf");
    h.group("compress/downsample")
        .ours("pdfc-compress", || {
            compress(
                &image,
                Policy::Jpeg {
                    quality: 75,
                    max_edge: 512,
                },
            )
            .expect("lossy")
        })
        .reference_external("gs", || {
            external(
                Command::new("gs")
                    .args([
                        "-q",
                        "-dBATCH",
                        "-dNOPAUSE",
                        "-dSAFER",
                        "-sDEVICE=pdfwrite",
                        "-dDownsampleColorImages=true",
                        "-dColorImageDownsampleType=/Average",
                        "-dColorImageResolution=44",
                        "-dAutoFilterColorImages=false",
                        "-dColorImageFilter=/DCTEncode",
                    ])
                    .arg(format!("-sOutputFile={}", out.display()))
                    .arg(&input),
                &out,
                1,
            )
        });
    let at_dpi_sample = compress_at_dpi(&image, 44, 75).expect("compress_at_dpi");
    assert_eq!(
        lopdf::Document::load_mem(&at_dpi_sample)
            .expect("valid PDF")
            .get_pages()
            .len(),
        1
    );
    h.group("compress/at-dpi")
        .ours("pdfc-compress", || {
            compress_at_dpi(&image, 44, 75).expect("compress_at_dpi")
        })
        .reference_external("gs", || {
            external(
                Command::new("gs")
                    .args([
                        "-q",
                        "-dBATCH",
                        "-dNOPAUSE",
                        "-dSAFER",
                        "-sDEVICE=pdfwrite",
                        "-dDownsampleColorImages=true",
                        "-dColorImageDownsampleType=/Average",
                        "-dColorImageResolution=44",
                        "-dAutoFilterColorImages=false",
                        "-dColorImageFilter=/DCTEncode",
                    ])
                    .arg(format!("-sOutputFile={}", out.display()))
                    .arg(&input),
                &out,
                1,
            )
        });
    for ext in ["docx", "xlsx", "pptx"] {
        let bytes = office_input(ext);
        let path = dir.join(format!("{ext}.{ext}"));
        fs::write(&path, &bytes).expect("office");
        let pages = if ext == "pptx" { 50 } else { 1 };
        let sample = pdfc_office::convert(&bytes).expect("convert");
        assert_eq!(
            lopdf::Document::load_mem(&sample)
                .expect("office output")
                .get_pages()
                .len(),
            pages
        );
        h.group(format!("office/{ext}"))
            .ours("pdfc-office", || {
                pdfc_office::convert(&bytes).expect("convert")
            })
            .reference_external("LibreOffice", || {
                external(
                    Command::new("soffice")
                        .arg(format!(
                            "-env:UserInstallation=file://{}/profile",
                            dir.display()
                        ))
                        .args(["--headless", "--convert-to", "pdf", "--outdir"])
                        .arg(&dir)
                        .arg(&path),
                    &dir.join(format!("{ext}.pdf")),
                    pages,
                )
            });
    }
    fs::remove_dir_all(dir).expect("clean scratch");
    h.finish();
}

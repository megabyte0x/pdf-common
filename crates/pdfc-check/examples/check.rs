//! Checks PDF files against the model and prints what it finds.
//!
//! ```text
//! cargo run --release -p pdfc-check --example check -- [--as-2.0] [--show N] [--tally] [--password P] file.pdf ...
//! ```
//!
//! One line per file: the version it was checked as, how many objects and
//! keys were looked at, and how many findings of each severity there are;
//! then the first `N` findings (10 unless `--show` says otherwise). A last
//! line adds up the kinds over all files. `--tally` also counts the kept
//! findings by kind, definition and key, the most frequent first.
//! `--password` opens encrypted files.

use std::io::Write;

use pdfc_check::{Kind, Options, Severity, check};
use pdfc_core::Document;

fn main() -> std::io::Result<()> {
    let mut options = Options::default();
    let mut show = 10;
    let mut password: Option<String> = None;
    let mut tally: Option<std::collections::BTreeMap<(Kind, &'static str, String), usize>> = None;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--as-2.0" => options.version = Some((2, 0)),
            "--tally" => tally = Some(std::collections::BTreeMap::new()),
            "--password" => password = args.next(),
            "--show" => {
                show = args
                    .next()
                    .and_then(|count| count.parse().ok())
                    .unwrap_or(show);
            }
            _ => paths.push(arg),
        }
    }
    let mut out = std::io::stdout().lock();
    let mut totals = [0_usize; 11];
    let (mut files, mut clean, mut unreadable) = (0_usize, 0_usize, 0_usize);
    for path in &paths {
        let bytes = std::fs::read(path)?;
        let mut document = match Document::load(&bytes) {
            Ok(document) => document,
            Err(error) => {
                unreadable += 1;
                writeln!(out, "{path}: not loaded: {error}")?;
                continue;
            }
        };
        if let (true, Some(password)) = (document.is_encrypted(), &password)
            && let Err(error) = document.decrypt(password.as_bytes())
        {
            writeln!(out, "{path}: not decrypted: {error}")?;
        }
        let report = check(&document, &options);
        files += 1;
        clean += usize::from(report.conforms());
        for (total, count) in totals.iter_mut().zip(report.counts) {
            *total += count;
        }
        writeln!(
            out,
            "{path}: PDF {}.{}, {} objects, {} keys, {} errors, {} warnings, {} notes, {} rules undecided{}",
            report.version.0,
            report.version.1,
            report.objects_checked,
            report.keys_checked,
            report.count_of(Severity::Error),
            report.count_of(Severity::Warning),
            report.count_of(Severity::Note),
            report.rules_undecided,
            if report.stopped_early {
                ", stopped early"
            } else {
                ""
            },
        )?;
        if report.still_encrypted {
            writeln!(
                out,
                "  still encrypted: part of the file could not be looked at"
            )?;
        }
        if let Some(tally) = tally.as_mut() {
            for finding in &report.findings {
                // Positions of arrays and names in name maps differ from file to file.
                let key = if finding.definition.starts_with("ArrayOf") {
                    "*"
                } else {
                    finding.key.as_str()
                };
                *tally
                    .entry((finding.kind, finding.definition, key.to_owned()))
                    .or_default() += 1;
            }
        }
        for finding in report.findings.iter().take(show) {
            writeln!(out, "  {finding}")?;
        }
    }
    writeln!(
        out,
        "{files} files checked, {clean} without errors, {unreadable} not loaded"
    )?;
    for (kind, total) in Kind::ALL.iter().zip(totals) {
        writeln!(out, "  {:>8}  {}", total, kind.label())?;
    }
    if let Some(tally) = tally {
        let mut rows: Vec<_> = tally.into_iter().collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.1));
        for ((kind, definition, key), count) in rows.into_iter().take(60) {
            writeln!(out, "  {count:>8}  {}: {definition}/{key}", kind.label())?;
        }
    }
    Ok(())
}

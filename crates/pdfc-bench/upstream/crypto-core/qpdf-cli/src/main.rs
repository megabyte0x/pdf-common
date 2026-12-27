//! The subset of the `qpdf` command line that qpdf 12.4.3's `performance_check`
//! script and `run-qpdf-perf.sh` use, implemented with `pdfc-core`:
//!
//! * `--help=all`: prints nothing (so `performance_check` drops
//!   `--report-memory-usage`, which it maps to no argument when unknown);
//! * `--empty <out>`: writes nothing and succeeds (the script's sanity check);
//! * `--show-npages <in>`: loads the file and prints its page count, like
//!   `qpdf --show-npages`;
//! * `<in> <out>`: loads the file and writes it back out, like `qpdf in out`
//!   (the "no arguments" test of `performance_check`).

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--help=all"] => ExitCode::SUCCESS,
        ["--empty", _] => ExitCode::SUCCESS,
        ["--show-npages", input] => {
            let bytes = std::fs::read(input).expect("read input");
            let document = pdfc_core::Document::load(&bytes).expect("load");
            println!("{}", document.page_ids().len());
            ExitCode::SUCCESS
        }
        [input, output] => {
            let bytes = std::fs::read(input).expect("read input");
            let document = pdfc_core::Document::load(&bytes).expect("load");
            std::fs::write(output, document.save()).expect("write output");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: pdfc-core-qpdf-cli [--show-npages] <in> [<out>]");
            ExitCode::from(2)
        }
    }
}

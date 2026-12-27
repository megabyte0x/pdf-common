//! Measure how paired workloads scale while varying one input dimension.
#![allow(clippy::expect_used)]

#[path = "growth/inputs.rs"]
mod inputs;
use pdfc_bench::{harness::Harness, text_pdf};

impl inputs::Measure for Harness {
    fn pair<A, B>(
        &mut self,
        group: String,
        ours: &str,
        run: impl FnMut() -> A,
        reference: &str,
        compare: impl FnMut() -> B,
    ) {
        self.group(group)
            .ours(ours, run)
            .reference(reference, compare);
    }
}

fn main() {
    if let Some(root) = std::env::var_os("PDFC_GROWTH_FIXTURES") {
        let root = std::path::PathBuf::from(root);
        std::fs::create_dir(&root).expect("new fixture directory");
        for step in 0..6 {
            let count = 16 << step;
            std::fs::write(root.join(format!("{count}.pdf")), text_pdf(count, false))
                .expect("write fixture");
        }
        return;
    }
    let mut h = Harness::from_args();
    inputs::sweep(&mut h);
    h.finish();
}

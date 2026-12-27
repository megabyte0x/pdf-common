//! Measure peak live allocations separately so the counting allocator never affects timings.
#![allow(clippy::expect_used, clippy::print_stdout)]

#[path = "growth/inputs.rs"]
mod inputs;

struct Heap;

fn peak<T>(mut run: impl FnMut() -> T) -> u64 {
    drop(std::hint::black_box(run()));
    allocation_counter::measure(|| drop(std::hint::black_box(run()))).bytes_max
}

impl inputs::Measure for Heap {
    fn pair<A, B>(
        &mut self,
        group: String,
        ours: &str,
        run: impl FnMut() -> A,
        reference: &str,
        compare: impl FnMut() -> B,
    ) {
        println!("{group}/{ours} {}", peak(run));
        println!("{group}/{reference} {}", peak(compare));
    }
}

fn main() {
    inputs::sweep(&mut Heap);
}

# Benchmark graphs

Start with the plain-language guide: [../BENCHMARKS.md](../BENCHMARKS.md). This page holds the charts.

## Intel Xeon, Linux x86-64 (2027-01-01, `main` `6110ff6`)

Speedup = reference time ÷ pdf-common time. The target is 1.5×. Tables: [RESULTS-x86.md](RESULTS-x86.md). The references' own benchmarks: [UPSTREAM.md](UPSTREAM.md).

![Races won by at least 1.5x on Intel x86-64, in 0.1.0 and now](x86-overview.svg)

![Speedup per race in 0.1.0 and now](x86-rows.svg)

## Apple M2 Pro, macOS arm64 (2026-12-15, code before this round)

### Speed against reference libraries

Speedup = reference time ÷ crate time. The target is 1.5×.
Each comparison uses the industry-standard reference for its job, on its latest version; [REFERENCES.md](REFERENCES.md) lists them and why. The chart counts the 163 target comparisons in [RESULTS.md](RESULTS.md); the 107 Rust context rows are listed there but not counted.

![109 of 163 target comparisons meet 1.5×; 54 fall short](overview.svg)

### PDF engines

Each [PDF engine comparison](engines.md) against its target reference. Filled dots meet 1.5×; hollow dots fall short.

![14 of 27 PDF engine comparisons meet 1.5×](engines.svg)

### Memory

Native runs measure peak live heap bytes on the calling thread during one warm call.
They exclude input setup, stack space and allocator overhead. Zero means no tracked allocation.
WebAssembly shows linear memory capacity in a fresh instance per size, including input buffers.

![Native heap and WebAssembly capacity by input size](memory.svg)

## Regenerate

For the x86 charts and tables, run `python3 scripts/benchmark-report.py x86`, with `--site` for the site's race data too (see [../BENCHMARKS.md](../BENCHMARKS.md#run-it-yourself)). The Apple charts are a record of the 2026-12-15 run. A new Mac run goes through the same script.

To measure peak heap again:

```sh
cargo run --locked --release -p pdfc-bench --example growth_memory
```

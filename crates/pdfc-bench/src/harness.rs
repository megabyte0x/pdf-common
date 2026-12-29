//! A small benchmark harness built on the standard library alone.
//!
//! Each group times our crate (`ours`) against the library it replaces
//! (`reference`) on the same input, prints one line per benchmark
//! (`name  time: [min median max]`) and, at the end, the speedup of every
//! pair: the reference's median time divided by ours.
//!
//! Method, per benchmark:
//! 1. Warm up for a fixed time, which also estimates the cost of one call.
//! 2. Pick an iteration count so that each sample takes about
//!    `measure / samples`, then time that many calls per sample.
//! 3. Report the minimum, median and maximum time per call over the samples.
//!
//! Command line (after `cargo bench -p pdfc-bench --bench <name> --`):
//! `--quick` shortens warm-up and measurement; any other argument is a
//! substring filter on `group/id`.

// Printing results is this module's job.
#![allow(clippy::print_stdout)]

use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

/// Speedup that every pair is expected to reach.
pub const TARGET_SPEEDUP: f64 = 1.5;

/// Samples taken when a group does not set its own count.
const SAMPLES_DEFAULT: usize = 30;
/// Bounds on the samples a group may ask for.
const SAMPLES_MIN: usize = 5;
const SAMPLES_MAX: usize = 200;
/// Upper bound on calls in one sample or in the warm-up, so that a
/// near-zero estimate cannot produce an endless loop.
const ITERATIONS_MAX: u64 = 1 << 32;

/// What one call of a benchmark processes, for the throughput column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Throughput {
    /// Bytes per call.
    Bytes(u64),
    /// Items (for example pixels) per call.
    Elements(u64),
}

/// Timing of one benchmark, in seconds per call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stats {
    /// Fastest sample.
    pub min: f64,
    /// Median sample: the figure used for comparisons.
    pub median: f64,
    /// Slowest sample.
    pub max: f64,
}

/// One finished comparison: ours against the reference on one input.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    /// `group/id` of our benchmark.
    pub ours: String,
    /// `group/id` of the reference benchmark.
    pub reference: String,
    /// Reference median divided by our median.
    pub speedup: f64,
    /// Whether this row is context-only and not counted toward the target.
    pub is_context: bool,
}

/// What the harness does with a selected benchmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Times it (the default).
    Time,
    /// Prints its name and runs nothing (`--list`).
    List,
    /// Calls it a fixed number of times through [`counted_call`], for a
    /// profiler that counts instructions (`--count=N`).
    Count(u64),
}

/// Runs the groups of one bench target and collects the pairs.
#[derive(Debug)]
pub struct Harness {
    filter: Option<String>,
    warm_up: Duration,
    measure: Duration,
    quick: bool,
    mode: Mode,
    /// The filter must be the whole name, not a part of it (`--exact`).
    exact: bool,
    pairs: Vec<Pair>,
}

impl Harness {
    /// Reads `--quick`, `--list`, `--count=N`, `--exact` and an optional
    /// filter from the command line. The `--bench` flag that `cargo bench`
    /// passes is ignored.
    ///
    /// The filter selects the benchmarks whose `group/id` contains it, or,
    /// with `--exact`, the one whose `group/id` is the filter.
    /// `--list` prints the name of every selected benchmark and runs none.
    /// `--count=N` calls every selected benchmark once to settle one-time
    /// setup, then exactly `N` times, and times nothing: it is for counting
    /// instructions with a profiler (see `scripts/bench-compare.py
    /// --instructions`), which gives the same answer on a busy machine.
    #[must_use]
    pub fn from_args() -> Self {
        let mut quick = false;
        let mut filter = None;
        let mut mode = Mode::Time;
        let mut exact = false;
        for arg in std::env::args().skip(1) {
            match arg.as_str() {
                "--quick" => quick = true,
                "--list" => mode = Mode::List,
                "--exact" => exact = true,
                "--bench" => {}
                other if other.starts_with("--count=") => {
                    let calls = other["--count=".len()..].parse().unwrap_or(1);
                    mode = Mode::Count(calls);
                }
                other if other.starts_with("--") => {}
                other => filter = Some(other.to_owned()),
            }
        }
        let mut harness = Self::new(quick, filter);
        harness.exact = exact;
        match mode {
            Mode::Time => harness,
            Mode::List => harness.listing(),
            Mode::Count(calls) => harness.counting(calls),
        }
    }

    /// Makes the harness print the names of the selected benchmarks and
    /// run none of them.
    #[must_use]
    pub fn listing(mut self) -> Self {
        self.mode = Mode::List;
        self
    }

    /// Makes the harness call every selected benchmark exactly `calls`
    /// times (after one call that is not counted) and time nothing.
    #[must_use]
    pub fn counting(mut self, calls: u64) -> Self {
        self.mode = Mode::Count(calls.clamp(1, ITERATIONS_MAX));
        self
    }

    /// A harness with explicit settings.
    #[must_use]
    pub fn new(quick: bool, filter: Option<String>) -> Self {
        let (warm_up, measure) = if quick {
            (Duration::from_millis(200), Duration::from_millis(800))
        } else {
            (Duration::from_secs(1), Duration::from_secs(4))
        };
        Self {
            filter,
            warm_up,
            measure,
            quick,
            mode: Mode::Time,
            exact: false,
            pairs: Vec::new(),
        }
    }

    /// Starts a group; benchmarks in it share a name prefix and throughput.
    pub fn group(&mut self, name: impl Into<String>) -> Group<'_> {
        Group {
            harness: self,
            name: name.into(),
            throughput: None,
            samples: SAMPLES_DEFAULT,
            iteration_limit: ITERATIONS_MAX,
            last_ours: None,
        }
    }

    /// The pairs measured so far.
    #[must_use]
    pub fn pairs(&self) -> &[Pair] {
        &self.pairs
    }

    /// Formats the speedup summary of every pair, marking context rows and
    /// target rows under [`TARGET_SPEEDUP`].
    #[must_use]
    pub fn format_summary(&self) -> String {
        if self.pairs.is_empty() {
            return String::new();
        }
        let width = self.pairs.iter().map(|p| p.ours.len()).max().unwrap_or(0);
        let mut out = String::from("\nspeedup (reference median / ours):\n");
        for pair in &self.pairs {
            let mark = if pair.is_context {
                "  context"
            } else if pair.speedup >= TARGET_SPEEDUP {
                ""
            } else {
                "  below target"
            };
            writeln!(
                out,
                "  {:width$}  {:>7.2}x  vs {}{mark}",
                pair.ours, pair.speedup, pair.reference
            )
            .expect("writing to a String cannot fail");
        }
        out
    }

    /// Prints the speedup of every pair, marking those under the target.
    pub fn finish(self) {
        let out = self.format_summary();
        if !out.is_empty() {
            print!("{out}");
        }
    }

    fn selected(&self, full_name: &str) -> bool {
        self.filter.as_ref().is_none_or(|filter| {
            if self.exact {
                full_name == filter
            } else {
                full_name.contains(filter)
            }
        })
    }
}

/// A set of benchmarks on the same input.
#[derive(Debug)]
pub struct Group<'h> {
    harness: &'h mut Harness,
    name: String,
    throughput: Option<Throughput>,
    samples: usize,
    iteration_limit: u64,
    /// Name and median of the latest `ours` benchmark, which the next
    /// `reference` benchmark is compared with.
    last_ours: Option<(String, f64)>,
}

impl Group<'_> {
    /// Sets what one call processes.
    pub fn throughput(&mut self, throughput: Throughput) -> &mut Self {
        self.throughput = Some(throughput);
        self
    }

    /// Sets the number of samples (clamped to a sane range).
    pub fn sample_size(&mut self, samples: usize) -> &mut Self {
        self.samples = samples.clamp(SAMPLES_MIN, SAMPLES_MAX);
        self
    }

    /// Caps calls in the warm-up and in each sample for finite resources such as TCP ports.
    pub fn iteration_limit(&mut self, calls: u64) -> &mut Self {
        self.iteration_limit = calls.clamp(1, ITERATIONS_MAX);
        self
    }

    /// Times our implementation.
    pub fn ours<R>(&mut self, id: impl std::fmt::Display, f: impl FnMut() -> R) -> &mut Self {
        let full = format!("{}/{id}", self.name);
        if let Some(stats) = self.run(&full, f) {
            self.last_ours = Some((full, stats.median));
        } else {
            self.last_ours = None;
        }
        self
    }

    /// Times the target reference library and compares it with the latest
    /// [`Group::ours`] benchmark of this group.
    pub fn reference<R>(&mut self, id: impl std::fmt::Display, f: impl FnMut() -> R) -> &mut Self {
        self.record_comparison(id, false, f)
    }

    /// Times a context-only reference library (for example, a pure-Rust crate
    /// when the target is a C/C++ library) and compares it with the latest
    /// [`Group::ours`] benchmark without counting it toward [`TARGET_SPEEDUP`].
    pub fn context<R>(&mut self, id: impl std::fmt::Display, f: impl FnMut() -> R) -> &mut Self {
        self.record_comparison(id, true, f)
    }

    fn record_comparison<R>(
        &mut self,
        id: impl std::fmt::Display,
        is_context: bool,
        f: impl FnMut() -> R,
    ) -> &mut Self {
        let full = format!("{}/{id}", self.name);
        if let Some(stats) = self.run(&full, f)
            && let Some((ours, median)) = self.last_ours.as_ref()
        {
            assert!(*median > 0.0);
            self.harness.pairs.push(Pair {
                ours: ours.clone(),
                reference: full,
                speedup: stats.median / *median,
                is_context,
            });
        }
        self
    }

    /// Records a reference timing measured outside this process (for
    /// example by a JavaScript library timing itself), in seconds per
    /// call, and compares it with the latest [`Group::ours`] benchmark.
    /// `measure` is only called when the benchmark is selected.
    pub fn reference_external(
        &mut self,
        id: impl std::fmt::Display,
        measure: impl FnOnce() -> Option<f64>,
    ) -> &mut Self {
        self.record_external(id, false, measure)
    }

    /// Like [`Group::reference_external`], for a context-only reference
    /// that is not counted toward [`TARGET_SPEEDUP`].
    pub fn context_external(
        &mut self,
        id: impl std::fmt::Display,
        measure: impl FnOnce() -> Option<f64>,
    ) -> &mut Self {
        self.record_external(id, true, measure)
    }

    fn record_external(
        &mut self,
        id: impl std::fmt::Display,
        is_context: bool,
        measure: impl FnOnce() -> Option<f64>,
    ) -> &mut Self {
        let full = format!("{}/{id}", self.name);
        // An external reference is a timing, so it has no part in the
        // listing and counting modes.
        if !self.harness.selected(&full) || self.harness.mode != Mode::Time {
            return self;
        }
        let Some(seconds) = measure().filter(|s| s.is_finite() && *s > 0.0) else {
            println!("{full:<48} skipped (reference not available)");
            return self;
        };
        let stats = Stats {
            min: seconds,
            median: seconds,
            max: seconds,
        };
        println!(
            "{}  (measured externally)",
            format_line(&full, &stats, self.throughput)
        );
        if let Some((ours, median)) = self.last_ours.as_ref() {
            assert!(*median > 0.0);
            self.harness.pairs.push(Pair {
                ours: ours.clone(),
                reference: full,
                speedup: seconds / *median,
                is_context,
            });
        }
        self
    }

    /// Whether this run is in `--quick` mode.
    #[must_use]
    pub fn is_quick(&self) -> bool {
        self.harness.quick
    }

    fn run<R>(&self, full: &str, mut f: impl FnMut() -> R) -> Option<Stats> {
        if !self.harness.selected(full) {
            return None;
        }
        match self.harness.mode {
            Mode::Time => {}
            Mode::List => {
                println!("{full}");
                return None;
            }
            Mode::Count(calls) => {
                // One call first: lazily built tables and caches are not
                // part of what a call costs.
                black_box(f());
                for _ in 0..calls {
                    counted_call(&mut f);
                }
                println!("{full:<48} counted: {calls} calls");
                return None;
            }
        }
        let samples = if self.harness.quick {
            self.samples.clamp(SAMPLES_MIN, 10)
        } else {
            self.samples
        };
        let per_call = warm_up(&mut f, self.harness.warm_up, self.iteration_limit);
        let per_sample = self.harness.measure.as_secs_f64() / samples as f64;
        let iterations = iterations_for(per_sample, per_call).min(self.iteration_limit);
        let mut times = Vec::with_capacity(samples);
        for _ in 0..samples {
            let start = Instant::now();
            for _ in 0..iterations {
                black_box(f());
            }
            times.push(start.elapsed().as_secs_f64() / iterations as f64);
        }
        let stats = summarize(&mut times);
        println!("{}", format_line(full, &stats, self.throughput));
        Some(stats)
    }
}

/// One call of a benchmark in counting mode. It is never inlined, so that a
/// profiler can collect inside it and nowhere else (callgrind:
/// `--toggle-collect='*counted_call*'`), which leaves the setup of the
/// inputs out of the count.
#[inline(never)]
fn counted_call<R>(f: &mut impl FnMut() -> R) {
    black_box(f());
}

/// Calls `f` for about `duration` (at least once); returns seconds per call.
fn warm_up<R>(f: &mut impl FnMut() -> R, duration: Duration, limit: u64) -> f64 {
    let start = Instant::now();
    let mut calls: u64 = 0;
    while calls < limit {
        black_box(f());
        calls += 1;
        if start.elapsed() >= duration {
            break;
        }
    }
    assert!(calls >= 1);
    start.elapsed().as_secs_f64() / calls as f64
}

/// Calls per sample so that a sample lasts about `per_sample` seconds.
fn iterations_for(per_sample: f64, per_call: f64) -> u64 {
    if per_call <= 0.0 {
        return ITERATIONS_MAX;
    }
    let wanted = (per_sample / per_call).round();
    if wanted < 1.0 {
        1
    } else if wanted >= ITERATIONS_MAX as f64 {
        ITERATIONS_MAX
    } else {
        // In range by the two checks above.
        wanted as u64
    }
}

/// Minimum, median and maximum of `times` (sorted in place).
fn summarize(times: &mut [f64]) -> Stats {
    assert_ne!(times.len(), 0);
    times.sort_by(f64::total_cmp);
    let mid = times.len() / 2;
    let median = if times.len() % 2 == 1 {
        times[mid]
    } else {
        f64::midpoint(times[mid - 1], times[mid])
    };
    Stats {
        min: times[0],
        median,
        max: times[times.len() - 1],
    }
}

fn format_line(full: &str, stats: &Stats, throughput: Option<Throughput>) -> String {
    let mut line = format!(
        "{full:<48} time:   [{} {} {}]",
        format_time(stats.min),
        format_time(stats.median),
        format_time(stats.max)
    );
    match throughput {
        Some(Throughput::Bytes(bytes)) => {
            let rate = bytes as f64 / stats.median / f64::from(1u32 << 30);
            write!(line, "  thrpt: {rate:.3} GiB/s").expect("writing to a String cannot fail");
        }
        Some(Throughput::Elements(items)) => {
            let rate = items as f64 / stats.median / 1e6;
            write!(line, "  thrpt: {rate:.2} Melem/s").expect("writing to a String cannot fail");
        }
        None => {}
    }
    line
}

/// Seconds as `12.345 µs`, `1.2345 ms` and so on (four significant digits).
#[must_use]
pub fn format_time(seconds: f64) -> String {
    let (value, unit) = if seconds >= 1.0 {
        (seconds, "s")
    } else if seconds >= 1e-3 {
        (seconds * 1e3, "ms")
    } else if seconds >= 1e-6 {
        (seconds * 1e6, "µs")
    } else {
        (seconds * 1e9, "ns")
    };
    let decimals = if value >= 100.0 {
        2
    } else if value >= 10.0 {
        3
    } else {
        4
    };
    format!("{value:.decimals$} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_of_odd_and_even_counts() {
        let mut odd = [3.0, 1.0, 2.0];
        assert_eq!(
            summarize(&mut odd),
            Stats {
                min: 1.0,
                median: 2.0,
                max: 3.0
            }
        );
        let mut even = [4.0, 1.0, 3.0, 2.0];
        assert!((summarize(&mut even).median - 2.5).abs() < f64::EPSILON);
    }

    #[test]
    fn iteration_counts_stay_in_range() {
        assert_eq!(iterations_for(0.1, 1.0), 1);
        assert_eq!(iterations_for(0.1, 0.01), 10);
        assert_eq!(iterations_for(0.1, 0.0), ITERATIONS_MAX);
        assert_eq!(iterations_for(1.0, 1e-30), ITERATIONS_MAX);
    }

    #[test]
    fn iteration_budget_includes_warm_up() {
        let mut harness = Harness::new(false, None);
        let mut calls = 0;
        harness
            .group("bounded")
            .sample_size(10)
            .iteration_limit(1)
            .ours("once", || calls += 1);
        assert_eq!(calls, 11);
    }

    #[test]
    fn counting_mode_calls_a_fixed_number_of_times() {
        let mut harness = Harness::new(true, Some("wanted".to_owned())).counting(5);
        let (mut wanted, mut other) = (0, 0);
        let mut external = false;
        harness
            .group("g")
            .ours("wanted", || wanted += 1)
            .reference("other", || other += 1)
            .reference_external("wanted-external", || {
                external = true;
                Some(1.0)
            });
        // One call that is not counted, then five.
        assert_eq!((wanted, other), (6, 0));
        assert!(!external, "external timings have no part in counting");
        assert_eq!(harness.pairs().len(), 0);
    }

    #[test]
    fn exact_filter_selects_one_name() {
        let mut harness = Harness::new(true, Some("g/a".to_owned())).counting(1);
        harness.exact = true;
        let (mut a, mut longer) = (0, 0);
        harness
            .group("g")
            .ours("a", || a += 1)
            .ours("a-longer", || longer += 1);
        assert_eq!((a, longer), (2, 0));
    }

    #[test]
    fn listing_mode_runs_nothing() {
        let mut harness = Harness::new(false, None).listing();
        let mut calls = 0;
        harness.group("g").ours("a", || calls += 1);
        assert_eq!(calls, 0);
    }

    #[test]
    fn times_are_formatted_with_units() {
        assert_eq!(format_time(1.5), "1.5000 s");
        assert_eq!(format_time(0.012_345), "12.345 ms");
        assert_eq!(format_time(0.000_123_4), "123.40 µs");
        assert_eq!(format_time(5e-9), "5.0000 ns");
    }

    #[test]
    fn pairs_compare_reference_with_the_latest_ours() {
        let mut harness = Harness::new(true, None);
        harness.warm_up = Duration::from_millis(1);
        harness.measure = Duration::from_millis(5);
        let mut group = harness.group("g");
        group
            .ours("fast", || black_box(1u64) + 1)
            .reference("slow", || {
                std::thread::sleep(Duration::from_micros(200));
            });
        let pairs = harness.pairs();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].ours, "g/fast");
        assert_eq!(pairs[0].reference, "g/slow");
        assert!(pairs[0].speedup > 1.0);
    }

    #[test]
    fn filter_skips_unselected_benchmarks() {
        let mut harness = Harness::new(true, Some("other".to_owned()));
        let mut group = harness.group("g");
        group.ours("a", || 1).reference("b", || 2);
        assert_eq!(harness.pairs().len(), 0);
    }

    #[test]
    fn context_rows_pair_with_ours_and_print_as_context() {
        let mut harness = Harness::new(true, None);
        harness.warm_up = Duration::from_millis(1);
        harness.measure = Duration::from_millis(5);
        harness
            .group("g")
            .ours("ours", || black_box(1u64) + 1)
            .reference("target", || {
                std::thread::sleep(Duration::from_micros(200));
            })
            .context("rust-ctx", || black_box(1u64) + 2);
        let pairs = harness.pairs();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].reference, "g/target");
        assert!(!pairs[0].is_context);
        assert_eq!(pairs[1].ours, "g/ours");
        assert_eq!(pairs[1].reference, "g/rust-ctx");
        assert!(pairs[1].is_context);

        let summary = harness.format_summary();
        let ctx_line = summary
            .lines()
            .find(|l| l.contains("g/rust-ctx"))
            .expect("context line");
        assert!(ctx_line.ends_with("  context"), "got: {ctx_line}");
        assert!(!ctx_line.contains("below target"), "got: {ctx_line}");
    }
}

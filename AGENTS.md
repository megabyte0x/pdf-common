# AGENTS.md

## Mandatory Engineering Standard: TigerStyle

All agents and contributors **MUST** strictly follow [TigerStyle](https://tigerstyle.dev/) and the repository's crate-level boundary map in [docs/TIGERSTYLE.md](docs/TIGERSTYLE.md) for every change:

1. **Safety first — zero panics on untrusted input:**
   - Validate all external inputs, lengths, dimensions, indices, and counts **before** indexing, allocating, or entering `unsafe` code.
   - A count or length read from an untrusted file alone must never justify an unbounded allocation.
   - Use checked/saturating arithmetic on untrusted sizes and offsets; never silently wrap or truncate.
2. **Explicit upper bounds on every resource:**
   - Put explicit, finite limits on all loops, recursion depth, queue/collection growth, decoded byte budgets, and pixel/object counts.
   - Name limit constants with both **resource and unit** (e.g., `MAX_INPUT_BYTES`, `MAX_NESTING_DEPTH`, `MAX_FRAME_PIXELS`).
   - Guarantee forward progress on every iteration over malformed input.
3. **Assertions for internal invariants:**
   - Assert internal preconditions, postconditions, and invariants that would indicate a programming error (never use assertions to handle untrusted input—return a typed error instead).
   - Keep functions short, focused, and easy to audit.
4. **`unsafe` discipline:**
   - Avoid `unsafe` unless required (e.g., gated SIMD kernels or FFI).
   - Every `unsafe` block must be preceded by a `// SAFETY:` comment proving its preconditions (enforced by `-D clippy::undocumented_unsafe_blocks`) and tested against the portable fallback.
5. **Test boundaries:**
   - Test exact limits, the first rejected value (`limit + 1`), malformed/hostile inputs, and parity against reference implementations.

## Required Checks Before Pushing

- Zero external dependencies in workspace libraries: `python3 scripts/check-no-external-deps.py`
- Formatting: `cargo fmt --all --check`
- Lint: `cargo clippy --locked --workspace --exclude pdfc-bench --all-targets -- -D warnings -D clippy::undocumented_unsafe_blocks`
- Tests: `cargo test --locked -p <modified-crate>`

# AGENTS.md — jlens-capi

Guidance for working on the C API under the Java package (ADR 0021; not published). The
repository-wide rules are in the root [AGENTS.md](../../AGENTS.md).

## Map

The design is documented where the code is: at the head of `src/lib.rs` (handles and their
caches, replies, the scratch buffer, the objects known by handle) and of each module. Comments in
`Cargo.toml` and in the root's `.cargo/config.toml` say why mimalloc is at version 2 and how its
arenas are set. ADR 0021 and ADR 0023 hold the decisions, such as what does not cross.

The tests count the locks a thread takes (`handles::locks()`): none for an evaluation whose host
keeps its scratch buffer on a thread (0.40 #48), four when the reply does not fit that buffer,
whatever the input (0.40 #49), and none that threads share for a host function's call (0.40 #47).

## Rules

- **An unknown handle is told first.** An export with more than one handle checks them all
  (`api::known` for a buffer) before it reads what any of them holds, and has a line in the table
  of `tests/exports.rs` that checks it (`EXPORTS`, 0.40 #63).
- **`unsafe_code` is `deny` here**, as in the Python package: it is allowed only on
  `src/exports.rs` for `#[unsafe(no_mangle)]`, and on `src/allocator.rs` for its one call to
  mimalloc on each platform, `mi_process_info` (0.40 #1), and on Windows `mi_stats_get`, which
  it declares (0.40 #23), which `tests/no_unsafe.rs` checks, in this crate and in
  `jlens-python`.
- **Every export catches panics**: a panic in `extern "C"` aborts the JVM.

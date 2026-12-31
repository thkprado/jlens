# AGENTS.md — jlens-python

Guidance for working in the Python package. The repository-wide rules are in the root
[AGENTS.md](../../AGENTS.md).

## Map

- PyO3 bindings built by maturin (`pyproject.toml`).
- `src/source.rs` reads `evaluate`'s input one level at a time.
- `src/host.rs` calls Python functions as host functions.
- `python/jlens/` holds the package, the stubs (`_jlens.pyi`), the audit types (`_types.py`)
  and `py.typed`.
- `src/convert.rs` reads what Python gives. A type's name comes from `type_name`, never from
  PyO3's `name`, which runs a metaclass's code in the abi3 wheel (`clippy.toml` refuses it), and
  an exception's text from `text_read`, never from `PyErr`'s `to_string`, which does the same and
  panics when that code raises (0.40 #63).
- `src/allocator.rs` reads the count of the memory that mimalloc has committed (ADR 0014,
  amendment of 0.41 #5). `jlens-capi`'s does the same, with the unit tests of how mimalloc's text
  is read, since `cargo test` does not run this crate's.
- `tests/` holds the pytest suite; `tests/guide/` holds the scripts the Python guide
  (`docs/src/guides/python.md`) includes, which `test_guide.py` runs.

## Testing

Its Rust code is not unit-tested by `cargo test`: `maturin develop` in a virtual environment,
then `python -m pytest -p no:cacheprovider tests`. `uv sync --locked --only-group dev` makes that
environment, with CI's maturin and pytest, at the versions and hashes of `uv.lock`; run both in it
with `uv run --no-sync`, as without the option uv builds the package too, optimized. PyO3 takes
other paths before Python 3.11, and so does the abi3 wheel on any Python: run the suite on Python
3.10 too after a change to what is read of a type or an exception.

`.github/workflows/wheels.yml` builds the abi3 and abi3t wheels of every release target and the
source distribution, and tests each (CI, on pushes to `main`), with the uv, the maturin and the
pytest of `uv.lock`, on Linux in the containers of `containers/Dockerfile`, with the
runner's Rust mounted; the `Release` workflow publishes them to PyPI (CONTRIBUTING.md). Never take
the newest of a tool there, nor an image by its tag alone: Dependabot moves the lock and the
images' digests, once a release is three days old (`.github/dependabot.yml` says for which images
it does not wait).

The wheels for x86-64 have their code aligned, by the options of `xtask/x86_64-rustc-args.txt` that
the workflow gives maturin (0.41 #27); the source distribution and `maturin develop` do without
them. To compare the time of two builds on x86-64, give both the options
(`benches/compare/README.md`).

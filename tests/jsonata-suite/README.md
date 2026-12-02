# Vendored JSONata test suite

Pinned copy of `test/test-suite` from [jsonata-js](https://github.com/jsonata-js/jsonata)
at commit **`b0c5b68`** of its main branch: the suite of tag v2.3.0 (`d19d8d7`) and the cases
of pull requests #885 and #886, merged after it, distributed under the MIT license (see `LICENSE` in this directory). Do not edit
these files by hand; record deviations in `../conformance/overrides.json` instead. The only
edit is the one `update-suite` applies (`SUITE_EDITS` in `xtask/src/main.rs`), which renames a
company in the sample data. Update with `cargo xtask update-suite <path>`.

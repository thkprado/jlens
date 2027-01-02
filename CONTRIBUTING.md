# Contributing to jlens

Everyone who takes part in the project follows the [code of conduct](CODE_OF_CONDUCT.md).

## Setting up

You need Rust 1.88 or later (stable). Some tasks need more:

| Task | Needs |
|---|---|
| The WebAssembly package | the `wasm32-unknown-unknown` target; `wasm-bindgen-cli` at the version in `Cargo.lock`; Node.js 22+ |
| Browser tests | Chrome, Chromium or Edge, and Firefox (`JLENS_BROWSER` and `JLENS_FIREFOX` to choose); one that is missing is left out |
| The Python package | [uv](https://docs.astral.sh/uv/), which brings maturin and pytest at the versions CI uses (the [Python guide](docs/src/guides/python.md#building-from-source)) |
| The VS Code extension | Node.js 24.5+ and `npm ci` in `editors/vscode` |
| The book | `mdbook` |
| Comparisons with jsonata-js | Node.js and `npm install` in `benches/compare` |
| Comparisons with the JVM implementations | a JDK 25 or later (`cargo xtask java-compare`, `benches/compare/README.md`) |

## Checks

CI runs the following; run them before sending a change:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets         # warnings are errors in CI
cargo test --workspace                         # includes the conformance baseline
cargo test -p jlens-regress --features utf16 --lib --test tests --test interrupt  # and --doc: its UTF-16 searches
cargo xtask gen-docs --check                   # generated pages are up to date
cargo xtask doc-check                          # the book's examples and the differences' run, its links resolve, its tables and its lists of options are whole
cargo xtask wasm-test                          # the browser package: its types, and its suite in Node.js and the browsers
cargo semver-checks -p jlens-core -p jlens-schema -p jlens-lsp  # the API against the last release on crates.io
cargo semver-checks -p jlens-regress --only-explicit-features --features std,alloc,backend-pikevm,index-positions,prohibit-unsafe,utf16  # all but `pattern`, which follows the latest nightly's std
cargo xtask regress-version                    # jlens-regress's version: new, or on crates.io unchanged
cargo +1.88 check --workspace --all-targets    # the minimum Rust version
cargo deny check                               # advisories, licenses and sources of dependencies
actionlint                                     # the workflows, with shellcheck on their scripts
```

`cargo semver-checks` fails on a breaking change while `Cargo.toml` still carries the version
of the last release. A breaking change is fine before 1.0, but it is deliberate: the change that
introduces the first one after a release also raises the minor version in `Cargo.toml` (step 1
of [Releasing](#releasing)), and records the break in the `Changed` section of `CHANGELOG.md`.

`jlens-regress` has a version of its own
([ADR 0020](docs/src/adr/0020-own-regress-fork.md#amendment-a-version-of-its-own-036)), in
`crates/jlens-regress/Cargo.toml`, raised only when the crate changes: the commit that first
changes what it packages after its last publication, apart from its README, raises the version
there and in the `regress` entry of `[workspace.dependencies]`. Before 1.0, as Cargo reads
versions, the patch for a fix or an addition (0.35.0 to 0.35.1), the minor for a break.
`cargo xtask regress-version` fails while crates.io has the version with other contents; it
ignores the README, which ships with the next version, so that recording an upstream review
does not publish one.

Other useful tasks:

```sh
cargo xtask conformance                        # full suite run, writes tests/conformance/REPORT.md
cargo bench -p jlens-core                      # criterion benchmarks
cargo xtask ab main .                          # compare the speed of main and the working tree
cargo xtask ab main . --mode schema            # the same, of the loads of schemas
PROPTEST_CASES=100000 cargo test -p jlens-core --test robustness
cargo xtask serve                              # serve the repository, for examples/web-editor
cargo xtask site && cargo xtask serve --site   # build and preview the site (book + web editor)
(cd benches/compare && npm install && node compare.mjs && node doc-examples.mjs)
cargo xtask differential                       # generated expressions, jlens against jsonata-js
cargo +nightly fuzz run evaluate --sanitizer none --debug-assertions  # fuzzing, Linux only
cargo xtask fuzz-replay evaluate <file or directory>  # replay saved fuzz inputs, any platform
```

## Guidelines

- **Conformance first.** jlens follows jsonata-js 2.3.3. A difference must be deliberate,
  explained in `docs/src/language/compatibility.md` with examples in
  `tests/conformance/compatibility.txt`, which CI runs in both engines, and, if it affects the
  suite, recorded in `tests/conformance/overrides.json` with a reason. The baseline in
  `tests/conformance/baseline.txt` may only grow.
- **Compatibility is weighed against precision, correctness and performance.** Copying a
  jsonata-js behaviour is right when its cost stays in unusual input or error paths. When it
  would lose precision, give a result that is wrong by the JSONata documentation or exposes a
  JavaScript internal, or slow down a common path (measure with `benches/`), jlens may differ
  on purpose. Either way the compatibility page records the decision and its reason, including
  the jsonata-js bugs jlens reproduces.
- **Errors have codes.** New errors reuse the JSONata codes, or `U1001` with a message for
  limits; warnings use `W` codes (`crates/jlens-core/src/error.rs`).
- **Documentation is part of the change.** Examples in the book use `jsonata-example` blocks,
  which `cargo xtask doc-check` runs. The `jlens` commands that the pages show are run by
  `crates/jlens-cli/tests/guide.rs`, which compares what each prints. Rust snippets in the crate
  guide come from `crates/jlens-core/tests/guide.rs`. Significant design decisions get a record in
  `docs/src/adr/`. What the changelog says something took *before* is what the last release took,
  not the last commit.
- **Commits** describe why, not only what.
- **Vulnerabilities** are reported privately, as [SECURITY.md](SECURITY.md) describes, not in
  public issues.

## Releasing

### Cadence

A minor release every two or three weeks, the plan of the [roadmap](docs/src/architecture/roadmap.md)
whose items are done: a plan not done in three weeks releases what is, and its other items move
to the next plan. Between minors, a patch release only for a fix: a wrong result, a panic, a
package that fails to install, an advisory of a dependency; never a feature, nor a change of
behaviour that fixes nothing. An adopter can then plan for each minor and take a patch at once.

A patch release follows the [steps](#steps) below, with three differences. Step 1 moves only
the dependency of an advisory. Step 3 measures nothing unless the fix touches the evaluation or
the load of a schema, and then compares the patch with the release before it (`cargo xtask ab`,
with `--mode schema` for a load, into `docs/notes/perf-X.Y.md`); the tables keep the version of the
minor. And when `main` has changes since the last release other than the fix, the patch is made on
a branch of the last tag, `git switch -c release-X.Y vX.Y.Z`, with the fix alone (committed to
`main` too, with its changelog entry). On that branch, before the tag, add `release-X.Y` to the
`push` branches of `.github/workflows/ci.yml`, and give the `ci` job of
`.github/workflows/release.yml` `--branch release-X.Y` instead of `--branch main`, so that the
release waits for the CI run of that branch.

### Channels

The channels come in two tiers, which say what a failed one means.

**Tier 1, the libraries**, which applications pin: crates.io (the five crates, published in
order), npm's `jlens-wasm`, PyPI's `jlens` and Maven Central's `io.github.thkprado:jlens`. A
release is done when all four serve the version and step 7 has checked each: it installs, its
provenance or signature is the workflow's, and it evaluates an expression. When one fails,
finish it before anything else: re-run its job, or publish it by hand as its section says. A
failure that needs a change of code is fixed by a patch release, as the versions already
published cannot be taken back. The one exception is Maven Central without room for the release
([its limits](#publishing-the-java-package)), where the Java package skips that version and the
changelog says so.

**Tier 2, the tools**, which follow the release: the GitHub release with the binaries and
`SHA256SUMS` (which `cargo binstall` reads), npm's `jlens-cli` and its five platform packages,
the image on ghcr.io, Homebrew, Scoop, the VS Code extension on the Marketplace and Open VSX,
and the site. One that fails does not hold the release: it is fixed when it can be, and at the
latest by the next release; until then, the GitHub release's notes say which channel lacks the
version. Step 7 checks that each serves the version, that its attestation verifies where it has
one, and that its `jlens` answers. The `github` job of the `Release` workflow, which drafts the
GitHub release, waits only for the channels of tier 1 and the binaries it attaches, so a failed
`npm (CLI)`, `Container image` or `VS Code extension` job holds neither the draft nor, with it,
Homebrew and Scoop: re-run the failed job, and if it keeps failing, say in the draft's notes which
channel lacks the version and fix it apart.

### Steps

1. Update the version in `[workspace.package]` and in the `jlens-core`, `jlens-schema` and
   `jlens-lsp` entries of `[workspace.dependencies]` (`Cargo.toml`; not `jlens-regress`'s, which
   [has its own](#checks)), the project's `<version>` in `crates/jlens-java/java/pom.xml` and
   `VERSION` in that project's `Native.java` (`cargo xtask java` fails while they differ). Also
   the version of the Maven and Gradle snippets of `docs/src/getting-started/installation.md` and
   `docs/src/guides/java.md`, and of the `Cargo.toml` snippets of the installation page and of
   `docs/src/guides/crate.md`, the others that the installation page names, of an archive, of the
   image and of what `jlens --version` prints (`crates/jlens-cli/tests/guide.rs` fails while this
   one differs), and the versions that a project's CI takes: `JLENS_VERSION` and
   `rev` in the CLI guide's [section on CI](docs/src/guides/cli.md#in-continuous-integration),
   and `jlens-cli@` in `.pre-commit-hooks.yaml` (`crates/jlens-cli/tests/ci.rs` fails while
   they differ from the workspace's). Before measuring, merge what Dependabot proposes
   (`.github/dependabot.yml`) and bring the dependencies to their newest versions, as new
   advisories keep coming, each once it has been out for three days, as Dependabot waits
   (sooner when it fixes an advisory): `cargo update`, here and in `fuzz/`; `npm outdated`,
   `npm audit` and, for the packages that others bring, `npm update --before=<date>`, the date
   of three days ago, in `editors/vscode` and `benches/compare`; `uv lock --upgrade` in
   `crates/jlens-python`, for the uv, the maturin and the pytest of CI and of the wheels, which
   waits the three days by itself (`exclude-newer` in its `pyproject.toml`); the versions in both
   `pom.xml` files, the Maven Wrapper's and the actions' (each pinned by commit SHA with its
   version in a comment; `dtolnay/rust-toolchain`, which has no tags, at the newest commit of its
   `master`); the images of `containers/Dockerfile`, each at its digest, which a release
   is built with (Dependabot waits for Docker Hub's alone, so look at the date of the others:
   manylinux's is its tag); and those that no tool proposes: `binaryen` and TypeScript in
   `xtask/src/wasm.rs`, and actionlint in `.github/workflows/ci.yml`. Keep an older version only
   for a stated reason, such as the minimum Rust version, or a floor the package supports
   (`@types/vscode` is `engines.vscode`'s). `jlens-regress` is a fork, so that none of these sees
   `regress`: read the commits after the last one its README's "Ported from upstream" names, and
   port them or record why not.
2. Move the `Unreleased` entries of `CHANGELOG.md` under the new version, and open the section
   with a sentence that sums up the release. Close it with the table of what a caller has to
   change, `Migration from X.Y`, from the APIs themselves: `cargo semver-checks -p jlens-core
   -p jlens-schema -p jlens-lsp --release-type patch` lists every break of Rust's, which CI lets
   pass once `Cargo.toml` is a minor ahead, so that one nobody meant is found here (0.41 #23);
   and `git diff vX.Y.Z` those of `types.d.ts`, of `_jlens.pyi` and of the public classes of
   Java. The section becomes the GitHub release notes;
   preview them with `cargo xtask release-notes X.Y.Z`, which points relative links
   (`](docs/...)`) at the files of the tag.
3. Measure the tables of the [performance page](docs/src/architecture/performance.md) again,
   all on the machine the page names, an Apple M1 (if the plan changed the evaluation without
   measuring every such change on x86_64, also compare the release with the one before it there,
   with `cargo xtask ab` and `python.py ab`, into `docs/notes/perf-X.Y.md`),
   and set the new version in the sentence above them (`for jlens X.Y.Z`): the native table
   with `cargo xtask bench-table`, the median of three runs, each on a new copy of the program,
   built without the alignment flags (the [performance page](docs/src/architecture/performance.md#native-criterion) says how to
   read it), the WebAssembly one with `node compare.mjs` in
   `benches/compare` after `cargo xtask wasm`, the Python one with `python.py speed` (its
   docstring says how), and the Java ones with `cargo xtask java-compare`
   (`benches/compare/README.md`), together with the text that quotes their numbers. Compare the new
   numbers with the old table, not only one revision with another: a change in the benchmark
   scripts shows only there. Compare the release with the one before it too: with `cargo xtask ab
   vX.Y.Z main` in each of its modes, of which `--mode schema` is the only measure of a schema's
   load, and the Python and Java packages with `python.py ab` and `cargo xtask java-compare ab`.
   Update the summary at the top of the page, and replace its "X against the previous release"
   section with the new one, its full comparison in `docs/notes/perf-X.Y.md`. Write there also the
   size of the `.wasm` that `cargo xtask wasm` prints, gzipped, against the release before it, and
   the reason for any raise of its budget (`SIZE_BUDGET_GZIP` in `xtask/src/wasm.rs`), and set the
   sizes that the [WebAssembly guide](docs/src/guides/wasm.md) gives. Condense the
   finished plan of the [roadmap](docs/src/architecture/roadmap.md) into a paragraph of the
   [roadmap history](docs/src/architecture/roadmap-history.md).
4. Check that everything passes, including the packages:

   ```sh
   cargo package --workspace --exclude jlens-wasm --exclude xtask
   cargo xtask wasm-test --require-browser --example
   (cd crates/jlens-wasm/pkg && npm pack --dry-run)
   ```

   Run `cargo test --workspace` on a Mac with Apple silicon too, and there, over a copy of the package
   just built, `node --test safari.test.mjs` in `crates/jlens-wasm/tests`: CI runs both on macOS on
   Intel only, as GitHub often has no ARM64 runner to give. What is released for Apple silicon is still
   built there by CI, and the wheels and the JAR are tested there.

5. Before the tag, check that Maven Central has room for one more release
   ([its limits](#publishing-the-java-package)). Commit, push the commit to `main`, tag it
   `vX.Y.Z`, and push the tag. The `Release` workflow
   first builds the `jlens` binaries for Linux, macOS and Windows, the Python wheels and
   source distribution, and the Java package's JAR with the libraries of its seven targets,
   each tested on its platform (CI builds all three on each push to `main` too), and waits for
   the CI run of the tagged commit on `main`: nothing is published unless it passed, and a tag
   on a commit not pushed to `main` publishes nothing. When jobs of that CI run got no runner,
   or failed only because a download or an upload did, the `Retry CI` workflow runs them again, up
   to 10 attempts, while the commit is the latest of `main`, and the `Release` run waits for it.
   When the CI run failed for another reason outside the code and passes when run again, or a job
   of the `Release` run itself got no runner or no network, "Re-run failed jobs" on the `Release`
   run resumes it. The jobs that run Java hold a release
   too, those on the newest Java among them, but Adoptium's API being down does not: that Java
   is asked for as a range (`>25`), whose version `setup-java` looks up once a week and keeps in
   the repository's cache, taking the last one it found while the API does not answer. Only
   after a week without a CI run, when GitHub has dropped that cache, do they fail with it. A
   JDK that is downloaded without Adoptium's signature fails its job (`verify-signature`), and
   that is no reason to turn the check off: read what Adoptium says of it, and if its key has
   changed, take the `setup-java` that brings the new one. Then the workflow publishes
   `jlens-regress` (when crates.io does not have its version yet), `jlens-core`, `jlens-schema`,
   `jlens-lsp` and `jlens-cli` to crates.io, in that order, and to npm with provenance
   `jlens-wasm` and the packages of the CLI (ADR 0012: the five `jlens-cli-<os>-<cpu>` packages
   built by `cargo xtask npm-cli` from the archives, then `jlens-cli`; only when the repository
   variable `PUBLISH_NPM_CLI` is `true`), and to PyPI the Python package `jlens` (ADR 0014:
   fourteen wheels and the source distribution, with attestations), and to the Central Portal
   the Java package `io.github.thkprado:jlens` (ADR 0021: the JAR, its sources and Javadoc and
   the POM, signed with GPG), which waits there for step 6, and to ghcr.io the container image
   `ghcr.io/thkprado/jlens` (`crates/jlens-cli/Dockerfile`, the two static Linux binaries; tags
   `X.Y.Z`, `X.Y` and `latest`), and to the Visual Studio Marketplace and Open VSX the VS Code
   extension `thkprado.jlens` (ADR 0013: the seven VSIX files of the targets and the one that
   uses the `PATH`, built by `cargo xtask vscode` from the archives), then attests the binary
   archives and the image (build provenance, through `actions/attest`) and, once those of tier
   1 are uploaded, drafts the GitHub release with the notes of the version, the archives and
   their `SHA256SUMS`, without waiting for those of tier 2. It needs the
   repository secret `CARGO_REGISTRY_TOKEN`. The npm packages are published from the
   environment `npm`, the Python package from the environment `pypi`, the Java package from the
   environment `maven-central`, and the extension from the environment `vscode`, set up as
   [Publishing to npm](#publishing-to-npm),
   [Publishing the Python package](#publishing-the-python-package),
   [Publishing the Java package](#publishing-the-java-package) and
   [Publishing the VS Code extension](#publishing-the-vs-code-extension) say. The image is
   pushed with the run's `GITHUB_TOKEN`. The provenance and the attestations are signed with
   the run's OIDC token, so they need no secret. If the CLI's npm job, the PyPI job or the
   extension's job fails halfway, re-run it: it skips the files whose version is already
   published. The Maven Central job uploads a new deployment each time it runs: drop the
   Portal's extra ones before publishing one.

   To publish by hand instead: `cargo publish -p jlens-regress` (if `cargo xtask
   regress-version` says so), then `-p jlens-core`, then
   `-p jlens-schema`, then `-p jlens-lsp`, then `-p jlens-cli`; then
   `npm publish --access public` in `crates/jlens-wasm/pkg` after `cargo xtask wasm` (without
   provenance and attestations, which only a workflow run can sign); then the Python package
   as [Publishing the Python package](#publishing-the-python-package) says; then
   `cargo xtask release-notes X.Y.Z > notes.md` and
   `gh release create vX.Y.Z --draft --verify-tag --title "jlens X.Y.Z" --notes-file notes.md`.

   If a binary fails, nothing has been published: fix the cause on `main`, then move the tag to
   the fixed commit (`git tag -f vX.Y.Z`, `git push -f origin vX.Y.Z`), which the repository's
   ruleset `version tags` (no update, no deletion of `refs/tags/v*`) refuses until the
   maintainer disables it in the repository's **Settings**, **Rules** (and enables it again
   after); re-run the failed jobs
   instead when only a runner failed. If the draft release fails after the packages are
   published, run the workflow by hand on the tag: `gh workflow run release.yml --ref vX.Y.Z`.
   That run publishes nothing; it builds the binaries of the tag, attests them and drafts the
   release. It runs the workflow as it was at the tag, never one given by a branch, so that no
   run checks out other code in the cache scope of `main`. When that workflow itself is broken,
   draft the release by hand as above (without attestations) and fix the workflow on `main` for
   the next release.
6. Wait for every job of the `Release` run to end, as the draft may come before those of tier 2
   do; then review the draft on the Releases page, edit it if needed (a channel of tier 2 that
   failed, [Channels](#channels) says how), and publish it. `cargo binstall`
   finds the binaries once the release is published. Publishing it starts the `Homebrew`
   workflow, which writes the formula of the release (`cargo xtask homebrew`, from its
   `SHA256SUMS`) to the tap `thkprado/homebrew-jlens`. It needs the repository secret
   `HOMEBREW_TAP_TOKEN`: a fine-grained personal access token whose only repository is
   `thkprado/homebrew-jlens`, with the permission Contents: read and write and nothing else.
   Such a token expires: renew it before then, or the workflow fails. To write the formula
   again (after renewing the token, say), run the workflow by hand on the tag:
   `gh workflow run homebrew.yml --ref vX.Y.Z`. It also starts the `Scoop` workflow, which
   writes the manifest of the Windows binary (`cargo xtask scoop`) to the bucket
   `thkprado/scoop-jlens`, with the secret `SCOOP_BUCKET_TOKEN`: a token like the one of the
   tap, whose only repository is `thkprado/scoop-jlens`. It is run again the same way:
   `gh workflow run scoop.yml --ref vX.Y.Z`.

   Then publish the Java package: on <https://central.sonatype.com/publishing/deployments>, the
   deployment `jlens X.Y.Z` that the `Maven Central` job uploaded is *Validated*. Check that it
   holds the JAR, the sources, the Javadoc and the POM, each with its `.asc` and checksums, and
   press **Publish**. A version published there can never be removed or replaced: when in doubt,
   **Drop** the deployment instead, fix the cause and upload again (re-run the job, or publish
   by hand as [Publishing the Java package](#publishing-the-java-package) says). It reaches
   `repo1.maven.org` within about half an hour, and the search of central.sonatype.com later.
7. Check the [channels](#channels), and that the packages prove where they were built. Tier 1
   first; the release is done when it passes:

   ```sh
   mkdir dist && cd dist
   cargo search jlens-core --limit 1             # and jlens-schema, jlens-lsp, jlens-cli (jlens-regress when published) at X.Y.Z
   npm view jlens-wasm@X.Y.Z dist.attestations   # lists the provenance (slsa.dev) statement
   npm init -y && npm i jlens-wasm@X.Y.Z && node --input-type=module -e "await import('jlens-wasm/global'); await jlens.init(); console.log(new jlens.Expression('\$sum([1, 2, 3])').evaluate())"   # 6
   uv run --no-project --with jlens==X.Y.Z python -c "import jlens; print(jlens.__version__, jlens.Expression('\$sum([1, 2, 3])').evaluate())"   # X.Y.Z 6, the wheel of this platform, from PyPI
   curl -s https://pypi.org/integrity/jlens/X.Y.Z/jlens-X.Y.Z.tar.gz/provenance | jq '.attestation_bundles[].publisher'
   (cd ../crates/jlens-java/java && ./mvnw -q dependency:get -Dartifact=io.github.thkprado:jlens:X.Y.Z)   # resolved from Maven Central
   m=https://repo1.maven.org/maven2/io/github/thkprado/jlens/X.Y.Z
   for f in jlens-X.Y.Z.jar jlens-X.Y.Z-sources.jar jlens-X.Y.Z-javadoc.jar jlens-X.Y.Z.pom; do curl -sfO "$m/$f" && curl -sfO "$m/$f.asc"; done
   gpg --keyserver keyserver.ubuntu.com --recv-keys D007C3464271F80C1C1DF11BF1B365D7F599090B   # the release key
   for f in jlens-X.Y.Z*.jar jlens-X.Y.Z.pom; do gpg --verify "$f.asc" "$f"; done   # Good signature, from that fingerprint
   echo 'System.out.println(io.github.thkprado.jlens.Expression.compile("$sum([1, 2, 3])").evaluateJson("null"))' | jshell --class-path jlens-X.Y.Z.jar -R--enable-native-access=ALL-UNNAMED -q -   # 6, the library of this platform
   ```

   Then tier 2, after the draft is published:

   ```sh
   mkdir ../tools && cd ../tools
   gh release download vX.Y.Z --pattern 'jlens-*'
   for f in jlens-*; do gh attestation verify "$f" --repo thkprado/jlens; done
   npm view jlens-cli@X.Y.Z dist.attestations    # and of jlens-cli-<os>-<cpu> likewise
   npx -y jlens-cli@X.Y.Z --version              # the binary of this platform, from npm
   brew upgrade thkprado/jlens/jlens && jlens --version   # macOS and Linux, after the Homebrew run
   scoop update jlens; jlens --version                    # Windows, after the Scoop run
   docker run --rm ghcr.io/thkprado/jlens:X.Y.Z --version
   gh attestation verify oci://ghcr.io/thkprado/jlens:X.Y.Z --repo thkprado/jlens
   code --install-extension thkprado.jlens --force   # from the Marketplace, then open a .jsonata file
   node ../editors/vscode/node_modules/@vscode/vsce/vsce show thkprado.jlens   # the Marketplace's version
   curl -s "https://open-vsx.org/api/-/query?extensionId=thkprado.jlens&extensionVersion=X.Y.Z" | jq '[.extensions[].targetPlatform]'
   git init hook && cd hook && echo '$sum(a)' > rule.jsonata && git add .   # the pre-commit hook, with a version old and new
   for v in 4.2.0 latest; do uvx pre-commit@$v try-repo https://github.com/thkprado/jlens jlens-check --ref vX.Y.Z --all-files; done
   ```

   Open VSX lists eight targets: the seven platforms and `universal`. The Marketplace serves
   each package only after checking it, a few minutes after `vsce` publishes it; until then,
   `code --install-extension` may install the package without a binary (its folder has no
   `-win32-x64`, say, suffix). The extension's **jlens** output channel shows the version of
   the server it started.

   The first push of the image creates the package `jlens` on GitHub, private: make it public
   once, in its Package settings (Change visibility), so that `docker pull` needs no login.

   The package page on npmjs.com also shows a Provenance section linking to the workflow run,
   and each file on pypi.org/project/jlens a Verified details section naming the workflow.
8. Check the site, a channel of tier 2. The tag also runs the `Pages` workflow, which builds
   the book and the web editor of the tag (`cargo xtask site`) and deploys them to <https://thkprado.github.io/jlens/>
   (the `github-pages` environment accepts `v*` tags). Check that the run passed
   (`gh run list --workflow pages.yml --limit 1`), that the book's introduction names the new
   version, and that the editor evaluates an example. If only the deployment failed, re-run it
   on the tag: `gh workflow run pages.yml --ref vX.Y.Z`.

### Publishing to npm

The `npm` and `npm (CLI)` jobs of the `Release` workflow run in the GitHub environment `npm`,
whose deployment rules accept only `v*` tags. It holds no secret: npm trusts the run through
trusted publishing, which needs npm 11.5.1 or later (the jobs use Node.js 24). The seven
packages, `jlens-wasm`, `jlens-cli` and the five `jlens-cli-<os>-<cpu>`, belong to the
maintainer's account, and each registers as its trusted publisher (on npmjs.com, in the
package's **Settings**) GitHub Actions with the owner `thkprado`, the repository `jlens`, the
workflow `release.yml`, the environment `npm` and the action "Allow npm publish". A new
connection expires unless a publish validates it within two days, so register it shortly
before a release tag; the same applies when the workflow file, the environment or the
repository is renamed. A new package cannot have a trusted publisher until it exists: publish
its first version by hand or with a short-lived granular token, then register it. Once a
package has been published through trusted publishing, its **Publishing access** is set to
"Require two-factor authentication and disallow bypass 2fa tokens", so that no token can
publish it.

### Publishing the Python package

The `pypi` job of the `Release` workflow runs in the GitHub environment `pypi`, whose deployment
rules accept only `v*` tags. It holds no secret: PyPI trusts the run through trusted publishing.
The project `jlens` on PyPI belongs to the maintainer's account, and registers as its trusted
publisher the owner `thkprado`, the repository `jlens`, the workflow `release.yml` and the
environment `pypi` (on pypi.org, under the project's **Publishing** settings). Until the first
release the project does not exist: the publisher is registered as a *pending* publisher (under
the account's **Publishing**), which creates the project on its first upload. If the
workflow file, the environment or the repository is renamed, register the publisher again.
`pypa/gh-action-pypi-publish` exchanges the run's OIDC token for an upload token valid for a few
minutes, and signs a PEP 740 attestation for each file with the same token.

To publish a release by hand (without attestations), download the wheels and the source
distribution of a `Release` run that built them,
`gh run download <run> --pattern 'python-*' --dir dist`, which puts each artifact in a folder of
its own, then run `uvx twine upload --skip-existing dist/*/*` with an API token of the project.

### Publishing the Java package

The `Maven Central` job of the `Release` workflow runs in the GitHub environment
`maven-central`, whose deployment rules accept only `v*` tags. The Central Portal has no trusted
publishing: the environment holds four secrets, `MAVEN_CENTRAL_USERNAME` and
`MAVEN_CENTRAL_PASSWORD` (a user token of the Portal) and `MAVEN_GPG_KEY` and
`MAVEN_GPG_PASSPHRASE` (the release key, which signs every file, as Maven Central requires). The
job runs `mvnw -P release deploy` (the profile `release` of `pom.xml`): the sources and Javadoc
JARs, the signatures, made by the GPG plugin in Java (no `gpg` program), and the upload of one
deployment, which the Portal validates and then holds until the maintainer publishes it
(`autoPublish` false). Before the upload, the job checks that the tag is the version of the
workspace and of `pom.xml` (CI's Java job fails on each push while those two differ), and that
the JAR it built is byte for byte the one the JAR workflow tested on the seven targets: the JAR's
entries have a fixed time (`project.build.outputTimestamp`).

Maven Central limits what a namespace publishes. Since November 2026 `io.github.thkprado` has an
open-source exemption (Sonatype ticket #130375): 24 releases, 250 MB and 1,000 files a month,
set from the project's past releases; ask Sonatype support to review them if the release pace
changes. A release of jlens is about 10.7 MB in 24 files, so the number of releases binds first;
going past a limit starts a grace period of 30 days. Before each tag, read the
count in the Portal's **Usage Center**. When it leaves no room, release the other channels and
**Drop** the Java deployment at step 6: the Java package then skips that version. Say so in the
version's section of `CHANGELOG.md`, and keep the Maven and Gradle snippets of the installation
page and the Java guide at the last version published there. The next release with room
publishes the Java package again. Whether a dropped deployment counts toward the limit is not
known yet.

To set it up, once:

1. Sign in to <https://central.sonatype.com> with the GitHub account `thkprado`. The Portal then
   verifies the namespace `io.github.thkprado` by itself; it is listed under **Namespaces**.
2. Under **View Account**, **Generate User Token**. Set its two parts as the environment's
   secrets `MAVEN_CENTRAL_USERNAME` and `MAVEN_CENTRAL_PASSWORD`. Generating a new token revokes
   the old one: set the secrets again then.
3. Make the release key, an Ed25519 signing key, with the GitHub noreply address, never a
   personal one: `gpg --quick-gen-key "jlens releases <2347749+thkprado@users.noreply.github.com>"
   ed25519 sign never`. Keep the revocation certificate that gpg writes, and the key, out of the
   repository. Send the public key to a key server the Portal reads, one that keeps its user ID
   without a confirmation mail, which a noreply address cannot receive:
   `gpg --keyserver keyserver.ubuntu.com --send-keys <fingerprint>`. Send it to
   `keys.openpgp.org` as well, `gpg --keyserver keys.openpgp.org --send-keys <fingerprint>`,
   which serves it by fingerprint without the user ID. Set
   `gpg --armor --export-secret-keys <fingerprint>` as the secret `MAVEN_GPG_KEY` and its
   passphrase as `MAVEN_GPG_PASSPHRASE`.

The release key's fingerprint is `D007C3464271F80C1C1DF11BF1B365D7F599090B` (`jlens releases`,
Ed25519, made 2026-10-26). It is on `keyserver.ubuntu.com`, with its user ID, and since 0.33.0
on `keys.openpgp.org`, without it.

If the Portal fails a deployment with "Could not find a public key by the key fingerprint", it
did not find the key on the servers it reads, whatever they answer elsewhere. The deployment of
0.33.0 failed so three times while the key was on `keyserver.ubuntu.com` alone, where the Portal
had found it for every release before, and passed once the key was on `keys.openpgp.org` too.
Check both servers, send the key where it is missing, and run the job again
(`gh run rerun <run> --failed`); the failed deployments stay in the Portal until dropped.

If the key is lost or leaks, revoke it with the certificate, send the revocation to both key
servers, and make a new one: the versions already published stay signed by the old key.

To publish a release by hand, download the libraries of a `Release` (or CI) run,
`gh run download <run> --pattern 'java-native-*' --dir dl`, which puts each artifact in a folder
of its own, copy them with `cp -r dl/*/* crates/jlens-java/java/native/`, then, in
`crates/jlens-java/java`, with the Portal's token in a server `central` of
`~/.m2/settings.xml` and the key in the two environment variables, run
`./mvnw -B -P release deploy -DskipTests`, and publish the deployment on the Portal.
`-DskipUpload=true` builds the bundle without sending it
(`target/central-publishing/central-bundle.zip`).

### Publishing the VS Code extension

The `vscode` job of the `Release` workflow runs in the GitHub environment `vscode`, which holds
what both registries need. Its deployment rules accept only `v*` tags. The publisher `thkprado`
on the Marketplace and the namespace `thkprado` on Open VSX belong to the maintainer.

The Marketplace is reached as a Microsoft Entra ID application, `jlens-release`, without a
secret: global Azure DevOps personal access tokens stop working on 2026-12-01. It lives in the
tenant `thkpradooutlook.onmicrosoft.com`, which the Azure sign-up of the maintainer's Microsoft
account created (a personal account alone cannot register applications). An application needs
no subscription and no role, so it keeps working whatever happens to the subscription. To set
it up:

1. In the Azure portal, under **App registrations**, register an application for this tenant
   only, without a redirect URI. Under **Certificates & secrets**, **Federated credentials**,
   add one for the scenario *GitHub Actions deploying Azure resources*: organization `thkprado`
   (ID 2347749), repository `jlens` (ID 1413211223), entity *Environment*, name `vscode`. The
   repository's OIDC tokens carry immutable subjects
   (`gh api repos/thkprado/jlens/actions/oidc/customization/sub`), so the subject is
   `repo:thkprado@2347749/jlens@1413211223:environment:vscode`.
2. In the repository's environment `vscode`, set the variables `AZURE_CLIENT_ID` (the
   application's client ID) and `AZURE_TENANT_ID`.
3. Only a workflow run can sign in as the application, so its Marketplace ID is read by one: let
   the environment accept the branch `main` too, run `gh workflow run marketplace-identity.yml`,
   and read the ID in the log of its `az rest` step (`gh run view --log`). Remove `main` from
   the environment's rules after step 4.
4. On <https://marketplace.visualstudio.com/manage/publishers/thkprado>, add that ID as a member
   with the role **Contributor**. The member list shows it as `<tenant ID>\<object ID>`. Run
   the workflow again: its last step (`vsce verify-pat --azure-credential thkprado`) now passes.

Nothing expires. If the environment, the repository or the publisher is renamed or recreated,
change the federated credential, run step 3 again and replace the member.

Open VSX is reached through trusted publishing: the namespace `thkprado`, which the account
`thkprado` owns, registers a trusted publisher for the repository `thkprado/jlens`, the workflow
`release.yml` and the environment `vscode` (in the open-vsx.org settings, under the namespace).
With the secret `OVSX_PAT` unset, `ovsx` exchanges the run's OIDC token for a token valid for a
few minutes. If the workflow file or the environment is renamed, register the publisher again.
Open VSX asks the Eclipse Foundation whether the publisher agreement is signed. Without an answer it
refuses every file as if it were not, as it did 0.41.0's while the Foundation's services were shut
down ("You must log in with Eclipse and sign the publisher agreement"); 0.32.0's were refused once
too, and passed when the job ran again. Look at <https://www.eclipsestatus.io/> before signing
anything, and re-run the job once the services are back.
Open VSX publishes the first version of a new extension only with an access token: create one
under **Access Tokens**, set it as the environment's secret `OVSX_PAT` for that release, then
delete the secret and the token.

To publish a release by hand, build its VSIX files on Linux or macOS (Windows loses the
executable bit): `gh release download vX.Y.Z --dir dist`, `npm ci` in `editors/vscode`, then
`cargo xtask vscode dist`, which writes them to `target/vscode`. Upload them on the publisher's
page of the Marketplace, and publish them to Open VSX with the `ovsx` of the same `npm ci`:

```sh
node editors/vscode/node_modules/ovsx/bin/ovsx publish --skip-duplicate --packagePath target/vscode/*.vsix -p <token>
```

## License

By contributing, you agree that your contributions are licensed under the MIT license.

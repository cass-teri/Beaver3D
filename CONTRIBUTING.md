# Contributing to Beaver3D

Beaver3D is maintained by Cassandra Thompson. Start with the [README](README.md) for platform prerequisites and the [application guide](rust/README.md) for renderer and importer behavior.

## Proposing a change

Use an issue to discuss substantial renderer, file-format, or workflow changes before implementation. Small bug fixes and documentation corrections can go directly to a pull request. Keep each pull request focused and explain the user-visible problem and resulting behavior.

Contributions of original code are provided under the project's [MIT License](LICENSE). Include the source, authorship, and license of any third-party code, data, artwork, or fixtures you introduce. Do not include assets that you cannot redistribute.

## Development

The Rust application is in `rust/`; Python import and setup tools are in `rust/tools/`. Keep `rust/Cargo.lock` committed. Vendored OpenPBR and GLM sources have pinned revisions documented in [rust/vendor/README.md](rust/vendor/README.md); preserve their upstream notices.

The first Cargo build provisions the pinned FFmpeg runtime, and on Windows the pinned DXC runtime, by running their setup scripts in `rust/tools/` with Python 3; it needs network access once. Install the OpenUSD runtime before testing USD import, as described in the root README. For development checks with an existing Python 3.12 installation, install `rust/tools/requirements-usd.txt` and set `BEAVER_USD_PYTHON` to that interpreter's absolute path. Run Python checks with that same interpreter.

From the repository root, maintainers and contributors can run:

```sh
cargo fmt --check --manifest-path rust/Cargo.toml
cargo clippy --locked --manifest-path rust/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path rust/Cargo.toml
python rust/tools/test_import_usd.py
cargo build --release --locked --manifest-path rust/Cargo.toml
```

On macOS, also run `sh rust/build-macos.sh` when verifying app packaging. The CI workflow checks formatting, Clippy, importer tests, Rust tests, and a release build on macOS, Windows, and Linux. Native GPU tests are opt-in and need a suitable graphics device; see the [verification guide](rust/README.md#verify).

When using a coding agent, follow the maintainer's session instructions about who runs builds and tests. Report checks that were not run instead of claiming validation.

## Rendering and import bug reports

Include the source version or commit, operating system, CPU/GPU, driver version, renderer backend, steps to reproduce, and expected versus actual results. For rendering differences, include sample count, bounces, camera, lighting, exposure, and view transform. Attach a minimal scene only when its license permits redistribution, and remove private paths and confidential assets from logs and screenshots.

## Pull requests

Describe what changed, why it changed, and the checks actually performed. Include before/after images for visual changes when available. Mark completed roadmap deliverables in `GOAL.md` without checking off work that remains unverified or incomplete. Never use `Min` or `Max` editor attributes.

Be respectful and constructive in issues and reviews. Report security concerns through the process in [SECURITY.md](SECURITY.md).

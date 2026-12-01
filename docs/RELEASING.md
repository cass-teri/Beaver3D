# Releasing Beaver3D

The public source repository is [cass-teri/Beaver3D](https://github.com/cass-teri/Beaver3D). Release preparation is separate from running checks and publishing. No public release or binary validation is implied by the presence of this guide.

## First public source snapshot

The repository is intended to start on `main` with fresh history. Keep the previous Git metadata in the ignored `.local-backup/` directory locally; never upload that directory. The public snapshot includes the current source changes, fixtures, presets, public documentation, and the credited README comparison in `docs/images/` with its asset license. Local IDE settings, the working `Goal/` reference images, `Claude outputs/`, build products, and downloaded runtimes are excluded.

Before the first push:

- Review the initial snapshot and confirm all intended source files are included.
- Confirm MIT licensing under Cassandra Thompson and retain every third-party notice.
- Inspect included files for credentials, private paths, personal data, and assets without redistribution rights. Pattern searches alone do not establish that a snapshot is free of sensitive data.
- Run the platform build and relevant checks in [CONTRIBUTING.md](../CONTRIBUTING.md). Record failures and unverified platforms. This preparation was performed without running builds, tests, or the application, at the maintainer's request.
- Confirm the GitHub destination contains no history that needs to be retained. Do not force-push to replace an existing repository.

The configured remote should be:

```sh
git remote -v
# origin https://github.com/cass-teri/Beaver3D.git
```

After review and validation, publish the initial commit:

```sh
git push -u origin main
```

If GitHub already has an initial README, license, or other commit, resolve that explicitly before pushing. Do not import the private development history to reconcile it.

## GitHub repository settings

After the repository is available on GitHub:

- Set a description and topics such as `rust`, `renderer`, `path-tracing`, `openpbr`, `usd`, `egui`, and `wgpu`.
- Enable Issues and Actions, and enable [private vulnerability reporting](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/configure-vulnerability-reporting/configure-for-a-repository) so the process in `SECURITY.md` is available.
- Keep Actions permissions restricted to read access by default. The source CI workflow declares `contents: read` and does not publish releases.
- Once CI has run, configure the desired `main` branch protection and required build checks.

No GitHub settings are changed by these repository files.

## Prepare a version

1. Update `rust/Cargo.toml` and its lockfile package version, plus `CFBundleShortVersionString` in `rust/build-macos.sh`, together. Also update the installer file name in `README.md` and this guide, and the macOS app version in `rust/README.md`. The current application version is 0.11.0.
2. Move the relevant `CHANGELOG.md` notes into a dated version entry. State known platform and renderer limitations.
3. Complete the source review and run CI. Inspect build results on macOS, Windows, and Linux; the existence of a workflow is not a passing result.
4. Test native GPU behavior and representative import/render/export workflows on the actual supported hardware. Default headless tests do not establish GPU compatibility or visual parity.
5. If publishing binaries, complete the packaging steps below before tagging. Keep release notes explicit about which artifacts and platforms were tested.
6. Commit the final release changes, create an annotated tag such as `v0.11.0`, and push that tag. Create the GitHub Release from the reviewed tag; use a prerelease while compatibility remains experimental.

## Binary packaging

Distribute `LICENSE`, `THIRD_PARTY_NOTICES.md`, `rust/licenses/`, and the vendored OpenPBR/GLM license texts with every binary package. Also collect the license texts, copyright notices, and any required notices from every Rust dependency resolved in the release lockfile, including transitive and target-specific dependencies. Use the matching Cargo registry sources and preserve multiple applicable license files. This repository's hand-written notices are not a replacement for that binary dependency inventory.

Sequence Export bundles a separate FFmpeg executable under the GPL version 2
or later. `rust/tools/build_ffmpeg_runtime.sh` builds it with x264 from pinned
sources, and each runtime archive carries its complete corresponding source:
the FFmpeg and x264 source archives and the build script. To update FFmpeg or
x264, change the pins and `REVISION` in that script, push the matching
`ffmpeg-runtime-*` tag so `.github/workflows/ffmpeg-runtime.yml` builds, tests
and publishes the archives as a prerelease, then pin the release and its
checksums in `rust/tools/setup_ffmpeg_runtime.py` and the release in
`rust/build.rs`. Preserve `runtime/ffmpeg/` (macOS: `Contents/Resources/FFmpeg/`)
in extracted packages and verify GIF and H.264 exports without a system FFmpeg
installation.

For each target:

| Target | Packaging requirements |
| --- | --- |
| macOS | Run `sh rust/build-macos.sh`. It places project and bundled-asset notices in `Contents/Resources` and bundles the provisioned Python/OpenUSD tree with package license metadata. Add the collected Rust dependency notices to the distribution. Verify the macOS deployment target: the legacy converter is built for macOS 14 while the bundle currently declares 11.0; resolve and test the supported minimum before advertising compatibility. Use developer signing/notarization for public app binaries. |
| Windows | Run `./rust/build-windows.ps1` in PowerShell with Visual Studio C++ Build Tools, Rust MSVC, Python 3.11+, and Inno Setup 7 installed. It provisions pinned DXC and Python/OpenUSD, builds the explicit x64 target, collects dependency notices, and compiles a per-user installer with the app-local Microsoft C++ runtime. It writes the installer and SHA-256 checksum to `dist/`. Verify installation, import/render/export, and uninstallation before publishing. Public signing remains pending. |
| Linux | Build on a documented distribution and report its graphics and native library requirements. Ship project and dependency notices. USD import needs the local runtime or `BEAVER_USD_PYTHON`; a standalone installer/runtime bundle remains pending. |

Do not attach an entire `target/`, `.runtime/`, or `dist/` tree without reviewing its contents. The macOS packager retains old runtime directories during replacement to protect running apps; use a clean staging directory for distributable builds so previous runtimes are not shipped. Keep Python's license files and installed package license metadata with any redistributed runtime. Review DXC's included release notes for its component licenses.

Create archives from clean staging directories, verify that each archive contains its runtime companions and notices, and produce SHA-256 checksums. Test extracted packages on machines without the development toolchain before describing them as standalone builds.

## Windows installer

`rust/build-windows.ps1` accepts `-InnoCompiler C:/path/to/ISCC.exe` or the `BEAVER_INNO_COMPILER` environment variable. It also detects a project-local compiler at `rust/.runtime/inno/ISCC.exe`. `-SkipBuild` packages the existing `rust/target/x86_64-pc-windows-msvc/release/` output; use it only after building the intended source revision. Packaging refuses to overwrite an existing installer. Preserve previous release artifacts elsewhere before packaging the same version again.

Each invocation creates a new staging directory under `rust/target/windows-package/`. Only the selected managed Python prefix is copied; the runtime cache, bootstrap tools, older Python installations, and DXC download archives are excluded. Python package license metadata remains in the runtime. `build-info.json` records the source commit, whether the checkout had uncommitted changes, runtime provenance, and payload hashes.

The Rust dependency inventory is generated with locked Cargo metadata for the Windows target and includes build and test dependencies. License, copyright, and notice files are copied from the resolved Cargo sources. Crates that omit separate license files use the revision-specific notices in `rust/licenses/rust-supplemental/`; `sources.json` records upstream URLs and hashes. After dependency updates, run `python rust/tools/collect_rust_notices.py` to refresh these supplemental notices, review them, and commit them. Packaging stops when a resolved dependency has no notice texts.

The installer does not change file associations or install system-wide prerequisites. It offers an optional desktop shortcut, adds a Start menu entry, and registers an uninstaller. User projects are not part of its uninstall file list. Run `./rust/tools/test_windows_installer.ps1 -Installer ./dist/Beaver3D-0.11.0-windows-x64-setup.exe` to verify installed file hashes, runtime imports, application USD imports, and uninstallation. It refuses to replace an existing registered installation; use a separate Windows account in that case. Also test the package on a clean Windows x64 machine; local installation on a development machine does not establish compatibility elsewhere.

`.github/workflows/windows-release.yml` builds and uploads installer artifacts on manual dispatch. It does not publish a GitHub Release. macOS and Linux releases can be built on their respective GitHub-hosted runners without owning those machines; those packaging jobs and native hardware validation remain separate work.

## Current preparation status

- Project license, contributor/security documentation, templates, and source CI configuration are prepared.
- Project and bundled-asset notices are included in macOS packaging.
- The [Windows x64 v0.10.1 prerelease](https://github.com/cass-teri/Beaver3D/releases/tag/v0.10.1) is published with its installer and SHA-256 checksum, bundled runtimes, and dependency notices. See [its release notes](releases/0.10.1-windows-preview.md) for actual verification and remaining limitations.
- The [Windows x64 v0.11.0 prerelease](https://github.com/cass-teri/Beaver3D/releases/tag/v0.11.0) is published with its installer and SHA-256 checksum. The installer is packaged from `54b3f35` and passed local installation, payload, runtime, import and uninstallation checks; see [its release notes](releases/0.11.0-windows-preview.md). It bundles the project's FFmpeg build from the [`ffmpeg-runtime-7.1.5-1`](https://github.com/cass-teri/Beaver3D/releases/tag/ffmpeg-runtime-7.1.5-1) prerelease with its complete corresponding source.
- macOS/Linux packaging validation, Windows clean-machine testing, and signing remain pending.
- Pushing source, creating a tag, changing GitHub settings, and publishing a GitHub Release are separate actions.

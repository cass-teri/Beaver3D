# Bundled assets

## Tabler panel icons

`tabler-icons.ttf` is the unmodified outline font from the official
[`@tabler/icons-webfont` v3.53.0 package](https://www.npmjs.com/package/@tabler/icons-webfont/v/3.53.0).
Upstream: [tabler/tabler-icons](https://github.com/tabler/tabler-icons).
Copyright (c) 2020-2026 Paweł Kuna. Licensed under MIT; the complete upstream
license is retained in [Tabler-Icons.txt](../licenses/Tabler-Icons.txt).

The font is embedded at compile time. Application builds require no font
generator, Node installation, or icon download. Beaver3D uses the following
codepoints from the package's `dist/tabler-icons.css`:

| Application icon | Tabler name | Codepoint |
| --- | --- | --- |
| Asset | `box` | U+EA45 |
| Scene | `packages` | U+F2C9 |
| Project | `folder-open` | U+FAF7 |
| Camera | `camera` | U+EA54 |
| Lighting | `bulb` | U+EA51 |
| Material | `palette` | U+EB01 |
| Output | `device-floppy` | U+EB62 |
| Presets | `adjustments` | U+EA03 |
| Menu | `menu-2` | U+EC42 |
| Frame | `focus-2` | U+EBD3 |
| Maximize | `maximize` | U+EAEA |
| Minimize | `minimize` | U+EAF1 |

Pinned font SHA-256:
`b169954f572d8acfb6c3bebbe6999462337708d3ccefa2b886cb6aee5d464ccd`.

To update, obtain an explicit version of the official npm package and copy
`dist/fonts/tabler-icons.ttf` into this directory and `LICENSE` into
`rust/licenses/Tabler-Icons.txt`. Review the selected glyphs against that
version's CSS, update `src/panel_icons.rs`, this version/hash, and the
third-party notices together. The pinned v3.53.0 npm archive integrity is:
`sha512-wEQBk30jagN6DrDbD4dmmiL+pdIUJQ9DkLAc3zPIOXGgnOFbG5dJLK9jhzoY0ndWXqdOZhVdkDpk26sBFSV2RA==`.

## Application artwork

`beaver-app-icon-v1.png` and `beaver-project-icon.png` are project-owned
application/project icons covered by the root MIT License. The app icon's
generation prompt is retained alongside it.

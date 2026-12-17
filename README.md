<div align="center">

<img src="assets/kirie-256.png" width="96" alt="Kirie logo">

# Kirie

**A fast, native snipping tool for Windows — written in Rust.**

Kirie (切り絵, *kirie*: the Japanese art of paper cutting) brings the familiar Windows 11
snipping workflow in a single, tiny executable that starts instantly and stays out of your way.

[![CI](https://github.com/Joansitoh/kirie/actions/workflows/ci.yml/badge.svg)](https://github.com/Joansitoh/kirie/actions/workflows/ci.yml)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4)
![Rust](https://img.shields.io/badge/rust-stable-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

---

## Why Kirie?

- **Instant.** No runtime, no web view, no GPU device to spin up: the overlay is on screen a few
  milliseconds after you press the shortcut.
- **Light.** One self-contained `kirie.exe` of roughly a megabyte, idling at a few MB of RAM in
  the tray.
- **Familiar.** Same modes, shortcuts and flow as the built-in Windows 11 snipping experience,
  with a Fluent look (Mica, rounded corners, light/dark themes).
- **Private.** Everything happens locally. No telemetry, no network access.

## Install

Open **PowerShell** and run:

```powershell
irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1 | iex
```

The installer is per-user (no administrator rights), verifies the SHA-256 checksum of the
download, adds a Start menu shortcut and an *Apps & features* entry, and launches Kirie.
Run the same command again at any time: it detects the installed version and offers to update.

<details>
<summary>More options (specific version, uninstall, private repository)</summary>

```powershell
# Install a specific version without prompts
$env:KIRIE_VERSION = '0.1.0'; $env:KIRIE_YES = '1'
irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1 | iex

# Uninstall (add -Purge to also remove settings)
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1))) -Uninstall

# Start Kirie with Windows
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1))) -Autostart
```

While the repository is **private**, anonymous downloads are not possible. Sign in with the
[GitHub CLI](https://cli.github.com/) (`gh auth login`) and run:

```powershell
iex ((gh api -H "Accept: application/vnd.github.raw" repos/Joansitoh/kirie/contents/install.ps1) -join "`n")
```

The installer picks up the `gh` session (or `GITHUB_TOKEN`) to download release assets.

</details>

Prefer a manual install? Grab `kirie.exe` from the
[latest release](https://github.com/Joansitoh/kirie/releases/latest) and run it from anywhere.

## Features

| | |
|---|---|
| **Snipping modes** | Rectangle, window, full screen (all monitors) and freeform |
| **Overlay** | Frozen, dimmed copy of every monitor; per-monitor DPI aware; floating toolbar with modes, delay (none / 3 / 5 / 10 s) and close; <kbd>Esc</kbd> cancels |
| **Shortcuts** | Global <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> (intercepted when Windows owns it) and optional <kbd>Print Screen</kbd> |
| **After a snip** | Copied to the clipboard (bitmap + PNG with transparency), optionally saved to *Pictures › Screenshots*, preview notification that opens the editor |
| **Editor** | Ballpoint pen, highlighter, stroke eraser, ruler and protractor, image crop, zoom, undo/redo, save as PNG / JPEG / GIF, copy, open with, print, drag & drop |
| **Settings** | Auto copy, auto save, ask to save, multiple windows, snip outline (color & thickness), notification, light / dark / system theme, Spanish / English, start with Windows |
| **Look** | Fluent design: Mica title bar, rounded corners, accent color, original icon set drawn in code |

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> | New snip (anywhere) |
| <kbd>Print Screen</kbd> | New snip (when enabled in settings) |
| <kbd>Esc</kbd> | Cancel the snip / crop |
| <kbd>Ctrl</kbd>+<kbd>N</kbd> | New snip from the editor |
| <kbd>Ctrl</kbd>+<kbd>O</kbd> | Open an image |
| <kbd>Ctrl</kbd>+<kbd>S</kbd> | Save as |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> | Copy the snip (with annotations) |
| <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Ctrl</kbd>+<kbd>Y</kbd> | Undo / redo |
| <kbd>Ctrl</kbd>+<kbd>P</kbd> | Print |
| <kbd>Ctrl</kbd>+<kbd>R</kbd> | Crop |
| <kbd>Ctrl</kbd>+<kbd>+</kbd> / <kbd>Ctrl</kbd>+<kbd>-</kbd> / <kbd>Ctrl</kbd>+<kbd>0</kbd> | Zoom in / out / fit |
| <kbd>Ctrl</kbd>+mouse wheel | Zoom at the pointer |
| Mouse wheel over ruler / protractor | Rotate the ruler / resize the protractor |

### Command line

```text
kirie.exe                 open the editor (and keep Kirie in the tray)
kirie.exe --snip[=mode]   start a snip: rect | window | full | freeform
kirie.exe --background    start in the tray only (used by "Start with Windows")
kirie.exe --settings      open the settings window
kirie.exe <image>         open a PNG / JPEG / GIF in the editor
```

A second launch forwards its command to the running instance.

## Building from source

Requirements: Windows 10 1809+ and the stable Rust toolchain (MSVC).

```powershell
git clone https://github.com/Joansitoh/kirie
cd kirie
cargo build --release          # target\release\kirie.exe
cargo test --workspace
```

The release profile uses fat LTO, `codegen-units = 1`, `opt-level = 3`, `panic = "abort"` and
strips symbols. Every push is built by [GitHub Actions](.github/workflows/ci.yml) (rustfmt, clippy
with `-D warnings`, tests, release build) and tags matching `v*` publish a release with the
executable, a zip and `SHA256SUMS.txt`.

## Architecture

```mermaid
flowchart LR
    subgraph app["kirie (app)"]
        host["Host window<br/>tray · IPC · settings store"]
        hk["Shortcuts<br/>RegisterHotKey / LL hook"]
        toast["Notification card"]
        settingsw["Settings window"]
    end
    overlay["kirie-overlay<br/>selection overlay"]
    capture["kirie-capture<br/>monitors · windows · BitBlt"]
    editor["kirie-editor<br/>ink · crop · zoom · save/print"]
    core["kirie-core<br/>raster · text · icons · theme<br/>i18n · settings · clipboard · codecs"]

    hk --> host --> overlay --> capture
    host --> toast --> editor
    host --> editor
    overlay & capture & editor & app --> core
```

```mermaid
sequenceDiagram
    participant U as User
    participant H as Host
    participant O as Overlay
    participant C as Capture
    U->>H: Win+Shift+S
    H->>C: enumerate windows, BitBlt virtual screen
    H->>O: show frozen, dimmed screenshot
    U->>O: drag / click / draw
    O-->>H: cropped image (alpha for freeform)
    H->>H: outline → clipboard (DIB + PNG) → auto-save
    H-->>U: preview notification → editor
```

### Design decisions

- **`windows-sys` + Win32, no UI framework.** All windows are plain Win32 windows. Raw bindings
  compile fast, add no runtime and keep the binary small; COM/WinRT layers are not needed for the
  core features.
- **GDI capture.** One `BitBlt` of the composed desktop is enough for still screenshots and is
  faster to start than Desktop Duplication or `Windows.Graphics.Capture`, which need a D3D device
  (tens of milliseconds and megabytes of RAM per snip).
- **Software rendering.** UI and ink are drawn by a small anti-aliased rasterizer
  (`kirie-core::raster`) into DIB sections, with GDI used only to rasterize glyphs and to scale
  the image. Interfaces this size render in well under a millisecond, and there is no device
  to create, lose or keep alive in the background.
- **Fluent look without assets.** Mica comes from DWM (`DWMWA_SYSTEMBACKDROP_TYPE`) with a
  custom-drawn title bar; every icon is a vector shape defined in code
  (`kirie-core::icons`); the logo is original.
- **Re-entrancy safety.** Anything that opens a nested modal loop (menus, dialogs, the overlay)
  is queued and executed from the top-level message loop, never inside a window procedure.

| Crate | Responsibility |
|---|---|
| [`kirie-core`](crates/kirie-core) | Image type, rasterizer, text, icons, theme, i18n, settings, clipboard, PNG/JPEG/GIF, Win32 helpers, popups |
| [`kirie-capture`](crates/kirie-capture) | Monitors (with DPI), visible window list (DWM frame bounds), desktop capture |
| [`kirie-overlay`](crates/kirie-overlay) | Selection overlay and toolbar |
| [`kirie-editor`](crates/kirie-editor) | Editor window, document model with undo/redo, ink, crop, zoom |
| [`kirie-app`](crates/kirie-app) | `kirie.exe`: entry point, single instance, tray, shortcuts, notification, settings |

## Roadmap

- [ ] Screen recording (video snips)
- [ ] Windows share sheet (`DataTransferManager`) for the *Share* button
- [ ] Text actions (OCR) and redaction
- [ ] Keyboard-only selection in the overlay
- [ ] Shapes and arrows, emoji stamps
- [ ] HDR-aware capture
- [ ] Signed releases and a `winget` manifest

## Contributing

Issues and pull requests are welcome — please read [CONTRIBUTING.md](CONTRIBUTING.md) and the
[Code of Conduct](CODE_OF_CONDUCT.md) first.

## License

[MIT](LICENSE) © 2026 Joansitoh

Kirie is an independent project. It is not affiliated with, endorsed by or derived from
Microsoft; Windows is a trademark of Microsoft Corporation.

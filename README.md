<div align="center">

<img src="assets/kirie-256.png" width="96" alt="Kirie logo">

# Kirie

**A fast, native snipping tool for Windows — written in Rust.**

Kirie (切り絵, *kirie*: the Japanese art of paper cutting) brings the familiar Windows 11
snipping workflow in a single, tiny executable that starts instantly and stays out of your way.

<a href="https://github.com/Joansitoh/kirie/releases/latest"><img src="assets/button-download.svg" alt="Download for Windows" height="48"></a>&nbsp;&nbsp;
<a href="https://buymeacoffee.com/joancabrera"><img src="assets/button-coffee.svg" alt="Buy me a coffee" height="48"></a>

[![CI](https://github.com/Joansitoh/kirie/actions/workflows/ci.yml/badge.svg)](https://github.com/Joansitoh/kirie/actions/workflows/ci.yml)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4)
![Rust](https://img.shields.io/badge/rust-stable-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

---

## Why Kirie?

- **Instant.** No runtime, no web view, no GPU device to spin up: the overlay is on screen a few
  milliseconds after you press the shortcut.
- **Light.** One self-contained `kirie.exe` of 2 MB, idling at about 11 MB of RAM in the tray
  (see [Kirie vs. Snipping Tool](#kirie-vs-the-windows-snipping-tool)).
- **Familiar.** Same modes, shortcuts and flow as the built-in Windows 11 snipping experience,
  with a Fluent look (Mica, rounded corners, light/dark themes).
- **A bit more.** Your own global shortcuts, a shortcut that copies the text of an area,
  recordings copied as GIFs of any length or as a light MP4, and finer auto-save options.
- **Private.** Everything happens locally. No telemetry; it only goes online to check for updates.

## Install

Open **PowerShell** and run:

```powershell
irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1 | iex
```

The installer is per-user (no administrator rights), verifies the SHA-256 checksum of the
download, adds a Start menu shortcut and an *Apps & features* entry, and launches Kirie.
Run the same command again at any time: it detects the installed version and offers to update.

On its first start Kirie shows a card in the corner of the screen that offers to make it your
snipping tool: it then starts with Windows and answers <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd>
and <kbd>Print Screen</kbd> in place of the built-in tool. *Not now* changes nothing; the same
options are in Settings at any time.

<details>
<summary>More options (specific version, uninstall, start with Windows)</summary>

```powershell
# Install a specific version without prompts
$env:KIRIE_VERSION = '0.4.0'; $env:KIRIE_YES = '1'
irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1 | iex

# Uninstall (add -Purge to also remove settings)
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1))) -Uninstall

# Start Kirie with Windows
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1))) -Autostart
```

</details>

Prefer a manual install? Grab `kirie.exe` from the
[latest release](https://github.com/Joansitoh/kirie/releases/latest) and run it from anywhere.

## Features

| | |
|---|---|
| **Snipping modes** | Rectangle, window, element, full screen (all monitors) and freeform. *Element*, the one Kirie starts with, highlights the box under the pointer (a text field, a panel, a side bar…), or hold <kbd>Ctrl</kbd> for the small ones too (text, buttons, list rows): click to take it, turn the wheel (or press <kbd>↑</kbd> / <kbd>↓</kbd>) for the box around it or a smaller one, or drag to draw a rectangle. The rectangle can be locked to a proportion: 1:1, 4:3, 16:9, 4:5 or 9:16 |
| **Overlay** | Frozen, dimmed copy of every monitor; per-monitor DPI aware; floating toolbar with modes, delay (none / 3 / 5 / 10 s) and close; <kbd>Esc</kbd> cancels. Hold <kbd>Ctrl</kbd> for a magnifier (or keep it always on in Settings), <kbd>C</kbd> copies the colour under the pointer, <kbd>Shift</kbd> makes a square, <kbd>Space</kbd> moves the selection |
| **Repeat last area** | Captures the same rectangle again without selecting it: from the tray, with `--snip=last`, or with <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>A</kbd> once turned on in Settings |
| **Shortcuts** | Global <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> (intercepted when Windows owns it) and optional <kbd>Print Screen</kbd>; snip, record and text-capture shortcuts can be re-recorded in settings |
| **Text capture** | <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd>: select an area and its text (Windows OCR) lands on the clipboard instead of the image; a QR code in the area is decoded and its link offered |
| **After a snip** | Copied to the clipboard (bitmap + PNG with transparency), optionally auto-saved, preview notification that opens the editor |
| **Editor** | Ballpoint pen, highlighter, shapes (line, arrow, rectangle, ellipse), text, numbered steps, pixelate, eyedropper, stroke eraser, ruler and protractor, image crop, zoom, undo/redo, save as PNG / JPEG / GIF, copy, share, open with, print, drag & drop |
| **Text actions** | OCR of the snip with selectable text, copy all (code keeps its indentation), copy as a table for spreadsheets, and *quick redact* of e-mail addresses and phone numbers |
| **Pin to screen** | <kbd>Ctrl</kbd>+<kbd>T</kbd> floats the snip above every window; drag to move, wheel to zoom, <kbd>Ctrl</kbd>+wheel for opacity, right-click to copy, save or reopen it |
| **Screen recording** | <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>R</kbd>: pick a rectangle (free or locked to a proportion), a window, a part of one, a monitor or a freeform area (black around it); move, resize or change its proportion until you press *Start*, or <kbd>Esc</kbd> to close; 3-2-1 countdown, pause / resume, H.264 MP4 (no audio yet); opens in the built-in player when done |
| **Video and GIF editor** | Under the player: trim, split, delete parts, crop, hide areas under a mosaic, change the speed (0.25× to 4×), with undo. Works on recordings, other MP4 files and animated GIFs, and never touches the original: edits are applied when copying, saving or sharing |
| **Video formats** | **Copy** puts an animated GIF on the clipboard (pastes as a file in chats and browsers); the arrow next to it offers GIF, the original MP4, a light 720p MP4 or the current frame, and *Save as* GIF / light MP4. GIF quality: small (10 fps, 480 px), balanced (15 fps, 800 px) or high (24 fps, 1280 px) |
| **Auto-save** | Separate folders for snips and recordings (change, reset, open), file-name patterns (prefix + date, compact, with the app name), PNG or JPEG, monthly sub-folders, and saving later edits back into the auto-saved file |
| **Updates** | Kirie looks for a new release on GitHub a few seconds after it starts and every six hours, downloads `kirie.exe`, checks it against the release's `SHA256SUMS.txt` and installs it the next time it starts (or from *Restart to update* in the tray menu and in Settings). Can be turned off in Settings; *Check for updates* in the About section checks on demand. Needs the `curl.exe` that comes with Windows 10 1803 and later |
| **Settings** | Auto copy, ask to save, multiple windows, snip outline (color & thickness), mouse pointer in snips and in recordings (each on or off), notification, light / dark / system theme, Spanish / English, start with Windows, run as administrator |
| **Administrator windows** | Windows does not pass shortcuts to normal programs while an administrator's window is in front, and opens its own snipping tool instead. *Run as administrator* in Settings solves it; Kirie offers to turn it on when it happens |
| **Look** | Fluent design: Mica title bar, rounded corners, accent color, original icon set drawn in code |

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> | New snip (anywhere) |
| <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>R</kbd> | New screen recording |
| <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> | Capture text (OCR) to the clipboard |
| <kbd>Print Screen</kbd> | New snip (when enabled in settings) |
| <kbd>Esc</kbd> | Cancel the snip / crop, or a recording that has not started |
| <kbd>R</kbd> | While selecting an area: next proportion (free, 1:1, 4:3, 16:9, 4:5, 9:16) |
| <kbd>Ctrl</kbd>+<kbd>N</kbd> | New snip from the editor |
| <kbd>Ctrl</kbd>+<kbd>O</kbd> | Open an image or video |
| <kbd>Ctrl</kbd>+<kbd>S</kbd> | Save as |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> | Copy the snip (with annotations) — or the recording, as GIF by default |
| <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Ctrl</kbd>+<kbd>Y</kbd> | Undo / redo |
| <kbd>Ctrl</kbd>+<kbd>P</kbd> | Print |
| <kbd>Ctrl</kbd>+<kbd>R</kbd> | Show / hide the ruler |
| <kbd>Ctrl</kbd>+<kbd>T</kbd> | Pin the snip to the screen |
| <kbd>Ctrl</kbd>+<kbd>+</kbd> / <kbd>Ctrl</kbd>+<kbd>-</kbd> / <kbd>Ctrl</kbd>+<kbd>0</kbd> / <kbd>Ctrl</kbd>+<kbd>1</kbd> | Zoom in / out / fit / 100 % |
| <kbd>Ctrl</kbd>+mouse wheel | Zoom at the pointer |
| Mouse wheel over ruler / protractor | Rotate the ruler / resize the protractor |
| <kbd>P</kbd> <kbd>H</kbd> <kbd>E</kbd> <kbd>S</kbd> <kbd>T</kbd> <kbd>N</kbd> <kbd>B</kbd> | Editor: pen, highlighter, eraser, shapes, text, numbered steps, pixelate |
| <kbd>Space</kbd>, <kbd>←</kbd> / <kbd>→</kbd>, <kbd>Home</kbd> / <kbd>End</kbd> | Player: play / pause, seek ±5 s, start / end |
| <kbd>,</kbd> / <kbd>.</kbd> | Player: previous / next frame |
| <kbd>S</kbd>, <kbd>Del</kbd> | Player: split at the playhead, delete the part |
| <kbd>I</kbd> / <kbd>O</kbd> | Player: start / end the part at the playhead |

The global shortcuts can be changed (or turned off) in *Settings › Shortcuts*.

### Command line

```text
kirie.exe                 open the editor (and keep Kirie in the tray)
kirie.exe --snip[=mode]   start a snip: rect | window | element | full | freeform | last (same area again)
kirie.exe --background    start in the tray only (used by "Start with Windows")
kirie.exe --record        start a screen recording
kirie.exe --text          capture text from an area to the clipboard
kirie.exe --settings      open the settings window
kirie.exe <file>          open a PNG / JPEG / GIF in the editor, or an MP4 / animated GIF in the player
```

A second launch forwards its command to the running instance.

## Kirie vs. the Windows Snipping Tool

Kirie is not a fork or a wrapper: it is a from-scratch reimplementation of the same workflow.
Here is how the two compare on the same machine.

### Resource usage

| | Kirie 0.2 | Snipping Tool 11.2610 |
|---|---:|---:|
| Cold start to a visible window | **≈ 0.1 s** | ≈ 0.53 s |
| Editor open, empty — working set | **17.2 MB** | 138.6 MB |
| Editor open, empty — private memory | **4.0 MB** | 93.3 MB |
| Editor with a snip open — working set | **23.6 MB** | — |
| Waiting in the background for the shortcut | 11.1 MB (1.9 MB private) | 0 MB¹ |
| Processes | 1 | 1 |

¹ The Snipping Tool is launched on demand by Windows itself, so it has no process of its own
while closed. Kirie is a normal app, so it keeps a small tray process alive to own its shortcuts.

### Disk space

| | Kirie 0.3 | Snipping Tool 11.2610 |
|---|---:|---:|
| Application | **2.0 MB** (1 file) | 584.5 MB (338 files) |
| Required frameworks | none | ≈ 152 MB² |
| **Total** | **2.0 MB** | **≈ 736 MB** |

² Windows App Runtime (120.1 MB), WinUI 2.8 (16.0 MB) and the VC++ UWP runtimes (15.7 MB).
They are shared with other Store apps, so not all of it is the Snipping Tool's alone.

That is roughly **8× less memory** with the editor open and **~370× less disk**.

### Features

| Feature | Kirie | Snipping Tool |
|---|:---:|:---:|
| Rectangle, window, full-screen and freeform snips | ✅ | ✅ |
| Snip delay (3 / 5 / 10 s) | ✅ | ✅ |
| <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> and <kbd>Print Screen</kbd> | ✅ | ✅ |
| Pen, highlighter, eraser, ruler, protractor, crop | ✅ | ✅ |
| Shapes and arrows | ✅ | ✅ |
| Text actions (OCR) and quick redact | ✅ | ✅ |
| Copy text from an area without keeping the snip | ✅ | ✅ |
| QR code detection | ✅ | ✅ |
| Pin a snip on top of every window | ✅ | ✅ |
| Share, open with, print | ✅ | ✅ |
| Auto-save, with a folder of your choice | ✅ | ✅ |
| Screen recording (MP4) | ✅ | ✅ |
| Copy a recording to the clipboard | ✅ GIF or MP4, your choice | ✅ |
| Animated GIF from a recording | ✅ any length, 3 quality levels | ✅ first 30 s |
| Light 720p MP4 export, copy a single frame | ✅ | — |
| **Custom** global shortcuts, any key combination | ✅ | — |
| A global shortcut straight to text capture | ✅ | — |
| File-name patterns, JPEG auto-save, monthly folders | ✅ | — |
| Save later edits back into the auto-saved file | ✅ | — |
| Trim a video | ✅ | ✅ |
| Color picker | ✅ | ✅ |
| Copy a table from OCR | ✅ | ✅ |
| Record system audio and microphone | — | ✅ |
| Emoji stamps | — | ✅ |
| HDR color correction | — | ✅ |
| Edit in Paint / Clipchamp | — | ✅ |
| Portable single `.exe`, no Store needed | ✅ | — |

<details>
<summary>How these numbers were measured</summary>

Windows 11 (build 26200), same session, same PC. Snipping Tool 11.2610.23.0 from the Microsoft
Store; Kirie 0.2 release build from CI. Memory is `WorkingSet64` and `PrivateMemorySize64` from
`Get-Process` about 10 seconds after the window appeared, with nothing else done in the app. Start
time is from process launch until its main window is visible. Disk sizes are the sum of the files
in each package's install folder (`Get-AppxPackage`) and the size of `kirie.exe`. The feature list
for the Snipping Tool comes from its settings page and its resource strings in that version. Your numbers will vary
with hardware, display scaling and Windows version.

</details>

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
    end
    overlay["kirie-overlay<br/>selection overlay"]
    capture["kirie-capture<br/>monitors · windows · BitBlt"]
    record["kirie-record<br/>recording · player · GIF / MP4 export"]
    editor["kirie-editor<br/>ink · shapes · OCR · pin · player · settings"]
    core["kirie-core<br/>raster · text · icons · theme<br/>i18n · settings · clipboard · codecs"]

    hk --> host --> overlay --> capture
    host --> toast --> editor
    host --> editor
    host --> record --> editor
    editor --> record
    overlay & capture & editor & record & app --> core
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
  compile fast, add no runtime and keep the binary small. The `windows` crate is used only where
  Windows offers no plain C API: OCR (`Windows.Media.Ocr`), the share sheet and Media Foundation.
- **Media Foundation for video.** Recordings are H.264 MP4 encoded by the codec that ships with
  Windows, and the player and exporters decode them with the same API, so no FFmpeg is bundled.
  Frames are handed over as NV12, to the hardware encoder when there is one, and a screen that
  does not change is only encoded twice a second.
  GIFs store only the part of each frame that changed and merge identical frames, which keeps a
  typical screen recording in the tens of kilobytes per second.
- **OCR on enlarged text.** The Windows engine misreads interface text at its real size. Kirie
  enlarges captures with a Lanczos filter first and reads again, on their own, the lines the
  engine skipped.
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
| [`kirie-record`](crates/kirie-record) | Screen recording, H.264 encoder and decoder, player, GIF and light-MP4 export |
| [`kirie-editor`](crates/kirie-editor) | Editor window, document model with undo/redo, ink, shapes, crop, zoom, OCR and redact, QR, pin, video player, settings page |
| [`kirie-app`](crates/kirie-app) | `kirie.exe`: entry point, single instance, tray, global shortcuts, notification |

## Roadmap

- [x] Screen recording, player and GIF / MP4 export
- [x] Windows share sheet for the *Share* button
- [x] Text actions (OCR) and quick redact
- [x] Shapes and arrows
- [x] Custom shortcuts and a text-capture shortcut
- [x] Pin to screen, QR codes
- [x] Configurable auto-save
- [ ] Audio in recordings (system and microphone)
- [x] Video and GIF editor (trim, split, crop, speed, hide areas)
- [x] Text, numbered steps, pixelate, color picker, repeat last area
- [x] Keyboard-only selection in the overlay
- [ ] Emoji stamps
- [ ] HDR-aware capture
- [ ] Signed releases and a `winget` manifest

## Contributing

Issues and pull requests are welcome — please read [CONTRIBUTING.md](CONTRIBUTING.md) and the
[Code of Conduct](CODE_OF_CONDUCT.md) first.

## License

[MIT](LICENSE) © 2026 Joansitoh

Kirie is an independent project. It is not affiliated with, endorsed by or derived from
Microsoft; Windows is a trademark of Microsoft Corporation.

# Contributing to Kirie

Thanks for your interest in Kirie! Bug reports, ideas and pull requests are welcome.

## Ground rules

- Be kind — see the [Code of Conduct](CODE_OF_CONDUCT.md).
- Kirie is a **native, lightweight** tool. Changes that add heavy runtimes, web views or large
  dependencies will not be merged. Prefer the Win32 / `windows-sys` APIs and small pure-Rust crates.
- Never commit assets, icons, names or logos owned by third parties. All artwork is original and
  generated from code (`kirie_core::icons`) or by `tools/make_icon.py`.
- Never put real names, e-mails or other personal data in code, tests, fixtures or commit messages.
  Use invented examples.

## Development

Requirements: Windows 10 1809+ / Windows 11, stable Rust (MSVC toolchain).

```powershell
cargo build                 # debug build
cargo run -p kirie          # run the app (opens the editor window)
cargo test --workspace      # unit tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo build --release       # optimized, LTO, stripped binary in target/release/kirie.exe
```

CI runs `rustfmt --check`, `clippy -D warnings`, the tests and a release build on every push and
pull request; the resulting `kirie.exe` is attached to the run as an artifact.

## Project layout

| Crate | Purpose |
|-------|---------|
| `kirie-core` | Images, software rasterizer, text, icons, theme, i18n, settings, clipboard, codecs, Win32 helpers |
| `kirie-capture` | Monitor enumeration, window list, GDI screen capture |
| `kirie-overlay` | Full-screen selection overlay and its toolbar |
| `kirie-editor` | Annotation editor window |
| `kirie-app` (`kirie.exe`) | Entry point, tray, global shortcuts, notifications, settings window |

## Pull requests

1. Fork and create a topic branch from `main`.
2. Keep commits focused; describe *why* in the message.
3. Make sure `cargo fmt`, `cargo clippy` and `cargo test` pass.
4. Fill in the pull request template, including manual test notes (monitors, DPI, theme).

## Translations

User-facing strings live in `crates/kirie-core/src/i18n.rs`. To add a language, add a `Strings`
table, a `Lang` variant and a settings option.

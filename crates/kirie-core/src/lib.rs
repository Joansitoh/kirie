//! Shared building blocks for Kirie.
//!
//! * [`raster`]: anti-aliased software rasterizer over premultiplied BGRA pixels.
//! * [`text`]: GDI-backed glyph rendering into the rasterizer.
//! * [`icons`]: Kirie's own vector icon set and logo.
//! * [`theme`], [`i18n`], [`settings`]: look, language and persisted preferences.
//! * [`aspect`]: fixed proportions for selections.
//! * [`win`], [`clipboard`], [`encode`], [`output`], [`paths`], [`appname`]: Win32 plumbing.

pub mod appname;
pub mod aspect;
pub mod clipboard;
pub mod encode;
pub mod hotkey;
pub mod i18n;
pub mod icons;
pub mod image;
pub mod output;
pub mod paths;
pub mod raster;
pub mod scale;
pub mod settings;
pub mod text;
pub mod theme;
pub mod ui;
pub mod update;
pub mod win;

pub use aspect::Aspect;
pub use image::Image;
pub use raster::{Canvas, Color, Rect};
pub use settings::{Settings, SnipMode};

/// Version string of the workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

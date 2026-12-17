//! Strings for keyboard selection hints (Spanish and English), following the language
//! selected in `kirie_core::i18n`.

use kirie_core::i18n::{lang, Lang};

pub struct Strings {
    /// Shown while moving the crosshair before the first corner is set.
    pub kb_first: &'static str,
    /// Shown while resizing from the anchored corner.
    pub kb_resize: &'static str,
    /// Snip / recording switch.
    pub photo: &'static str,
    pub video: &'static str,
}

static ES: Strings = Strings {
    kb_first: "Enter: fijar esquina · Mayús: más rápido",
    kb_resize: "Flechas: ajustar · Enter: capturar",
    photo: "Recorte",
    video: "Grabación de pantalla",
};

static EN: Strings = Strings {
    kb_first: "Enter: set corner · Shift: faster",
    kb_resize: "Arrows: resize · Enter: capture",
    photo: "Snip",
    video: "Screen recording",
};

pub fn s() -> &'static Strings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

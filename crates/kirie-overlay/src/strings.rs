//! Strings for the keyboard selection hints and the magnifier (Spanish and English), following the language
//! selected in `kirie_core::i18n`.

use kirie_core::i18n::{lang, Lang};

pub struct Strings {
    /// Shown while moving the crosshair before the first corner is set.
    pub kb_first: &'static str,
    /// Shown while resizing from the anchored corner.
    pub kb_resize: &'static str,
    /// After the colour in the magnifier: the key that copies it.
    pub copy_color: &'static str,
    /// "{0}" is the colour just copied.
    pub color_copied: &'static str,
    /// Snip / recording switch.
    pub photo: &'static str,
    pub video: &'static str,
    /// Button that locks the proportion of the rectangle, with its key.
    pub aspect: &'static str,
    /// Tooltip of the element mode: it also says how to reach a bigger or smaller box.
    pub element: &'static str,
}

static ES: Strings = Strings {
    kb_first: "Enter: fijar esquina · Mayús: más rápido",
    kb_resize: "Flechas: ajustar · Enter: capturar",
    copy_color: "C: copiar",
    color_copied: "{0} copiado",
    photo: "Recorte",
    video: "Grabación de pantalla",
    aspect: "Proporción del rectángulo (R)",
    element: "Elemento · Ctrl: más detalle · Rueda: más grande o más pequeño · Arrastrar: rectángulo",
};

static EN: Strings = Strings {
    kb_first: "Enter: set corner · Shift: faster",
    kb_resize: "Arrows: resize · Enter: capture",
    copy_color: "C: copy",
    color_copied: "{0} copied",
    photo: "Snip",
    video: "Screen recording",
    aspect: "Rectangle proportion (R)",
    element: "Element · Ctrl: more detail · Wheel: bigger or smaller · Drag: rectangle",
};

pub fn s() -> &'static Strings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

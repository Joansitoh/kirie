//! UI strings for the editor's shape and text tools (Spanish and English).

use kirie_core::i18n::{lang, Lang};

pub struct EdStrings {
    pub shapes: &'static str,
    pub shape_line: &'static str,
    pub shape_arrow: &'static str,
    pub shape_rect: &'static str,
    pub shape_ellipse: &'static str,
    pub shape_hint: &'static str,
    pub fill: &'static str,
    pub outline: &'static str,
    pub colors: &'static str,
    pub text_actions: &'static str,
    pub copy_all_text: &'static str,
    pub copy_text: &'static str,
    pub select_all_text: &'static str,
    pub redact: &'static str,
    pub redact_auto: &'static str,
    pub redact_selection: &'static str,
    pub remove_redactions: &'static str,
    pub ocr_running: &'static str,
    pub ocr_no_text: &'static str,
    pub ocr_no_language: &'static str,
    pub ocr_failed: &'static str,
    pub text_copied: &'static str,
    pub redact_none: &'static str,
    pub redacted_n: &'static str,
}

static ES: EdStrings = EdStrings {
    shapes: "Formas",
    shape_line: "Línea",
    shape_arrow: "Flecha",
    shape_rect: "Rectángulo",
    shape_ellipse: "Elipse",
    shape_hint: "Mayús: 45° / cuadrado / círculo",
    fill: "Rellenar",
    outline: "Esquema",
    colors: "Colores",
    text_actions: "Acciones de texto",
    copy_all_text: "Copiar todo el texto",
    copy_text: "Copiar texto",
    select_all_text: "Seleccionar todo el texto",
    redact: "Ocultar",
    redact_auto: "Ocultar correos y teléfonos",
    redact_selection: "Ocultar el texto seleccionado",
    remove_redactions: "Quitar todas las ocultaciones",
    ocr_running: "Reconociendo texto…",
    ocr_no_text: "No se ha encontrado texto en la imagen",
    ocr_no_language: "No hay ningún idioma con reconocimiento de texto instalado. Añádelo en Configuración › Hora e idioma › Idioma y región.",
    ocr_failed: "No se ha podido reconocer el texto",
    text_copied: "Texto copiado",
    redact_none: "No se han encontrado correos ni teléfonos",
    redacted_n: "Elementos ocultados: {n}",
};

static EN: EdStrings = EdStrings {
    shapes: "Shapes",
    shape_line: "Line",
    shape_arrow: "Arrow",
    shape_rect: "Rectangle",
    shape_ellipse: "Ellipse",
    shape_hint: "Shift: 45° / square / circle",
    fill: "Fill",
    outline: "Outline",
    colors: "Colors",
    text_actions: "Text actions",
    copy_all_text: "Copy all text",
    copy_text: "Copy text",
    select_all_text: "Select all text",
    redact: "Redact",
    redact_auto: "Redact email addresses and phone numbers",
    redact_selection: "Redact selected text",
    remove_redactions: "Remove all redactions",
    ocr_running: "Recognizing text…",
    ocr_no_text: "No text was found in the image",
    ocr_no_language:
        "No text recognition language is installed. Add one in Settings › Time & language › Language & region.",
    ocr_failed: "Text recognition failed",
    text_copied: "Text copied",
    redact_none: "No email addresses or phone numbers found",
    redacted_n: "Items redacted: {n}",
};

/// Current string table.
pub fn s() -> &'static EdStrings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

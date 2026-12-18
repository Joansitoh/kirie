//! UI strings of the text capture shortcut (Spanish and English).

use kirie_core::i18n::{lang, Lang};

pub struct AppStrings {
    pub tray_text: &'static str,
    /// "{0}" is the version waiting to be installed.
    pub tray_update: &'static str,
    pub text_copied: &'static str,
    pub text_copied_body: &'static str,
    pub text_none: &'static str,
    pub text_none_body: &'static str,
    pub text_failed: &'static str,
    pub text_no_language: &'static str,
    pub open_in_editor: &'static str,
    pub qr_copied: &'static str,
    pub qr_copied_body: &'static str,
    pub open_link: &'static str,
}

static ES: AppStrings = AppStrings {
    tray_text: "Captura de texto",
    tray_update: "Reiniciar para actualizar a la versión {0}",
    text_copied: "Texto copiado en el portapapeles",
    text_copied_body: "Ya puede pegarlo donde quiera.",
    text_none: "No se ha encontrado texto",
    text_none_body: "Pruebe a seleccionar una zona con texto más grande o con más contraste.",
    text_failed: "No se ha podido reconocer el texto de la captura.",
    text_no_language: "No hay ningún idioma con reconocimiento de texto instalado. Añádalo en Configuración › Hora e idioma › Idioma y región.",
    open_in_editor: "Abrir en el editor",
    qr_copied: "Código QR copiado",
    qr_copied_body: "Su contenido está en el portapapeles.",
    open_link: "Abrir enlace",
};

static EN: AppStrings = AppStrings {
    tray_text: "Text capture",
    tray_update: "Restart to update to version {0}",
    text_copied: "Text copied to clipboard",
    text_copied_body: "It's ready to paste anywhere.",
    text_none: "No text found",
    text_none_body: "Try selecting an area with larger or higher-contrast text.",
    text_failed: "The text of the capture could not be recognized.",
    text_no_language:
        "No text recognition language is installed. Add one in Settings › Time & language › Language & region.",
    open_in_editor: "Open in editor",
    qr_copied: "QR code copied",
    qr_copied_body: "Its content is on the clipboard.",
    open_link: "Open link",
};

pub fn s() -> &'static AppStrings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

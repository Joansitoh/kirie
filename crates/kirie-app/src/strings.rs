//! UI strings of the host: tray, text capture and welcome card (Spanish and English).

use kirie_core::i18n::{lang, Lang};

pub struct AppStrings {
    pub tray_text: &'static str,
    pub tray_repeat: &'static str,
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
    pub welcome_title: &'static str,
    pub welcome_body: &'static str,
    pub welcome_yes: &'static str,
    pub welcome_no: &'static str,
    pub admin_title: &'static str,
    pub admin_body: &'static str,
    pub admin_yes: &'static str,
    /// Asked before a restart that would lose edits.
    pub restart_unsaved: &'static str,
}

static ES: AppStrings = AppStrings {
    tray_text: "Captura de texto",
    tray_repeat: "Repetir la última zona",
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
    welcome_title: "¿Usar Kirie como herramienta de recortes?",
    welcome_body: "Kirie se iniciará con Windows y responderá a Win + Mayús + S y a la tecla Impr Pant en lugar de la herramienta de Windows. Puede cambiarlo en Configuración.",
    welcome_yes: "Usar Kirie",
    welcome_no: "Ahora no",
    admin_title: "Esa ventana es de administrador",
    admin_body: "Para sacar capturas en ventanas de administrador, Kirie debe elevar sus permisos. Se reiniciará y Windows le pedirá confirmación.",
    admin_yes: "Elevar permisos",
    restart_unsaved: "Kirie tiene que reiniciarse y hay cambios sin guardar en el editor, que se perderán. ¿Continuar?",
};

static EN: AppStrings = AppStrings {
    tray_text: "Text capture",
    tray_repeat: "Repeat last area",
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
    welcome_title: "Use Kirie as your snipping tool?",
    welcome_body: "Kirie will start with Windows and answer Win + Shift + S and the Print Screen key instead of the built-in tool. You can change this in Settings.",
    welcome_yes: "Use Kirie",
    welcome_no: "Not now",
    admin_title: "That window runs as administrator",
    admin_body: "To take snips in administrator windows, Kirie needs administrator permissions. It will restart and Windows will ask you to confirm.",
    admin_yes: "Allow",
    restart_unsaved: "Kirie has to restart, and the editor has unsaved changes that will be lost. Continue?",
};

pub fn s() -> &'static AppStrings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

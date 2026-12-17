//! User-facing strings of the recording feature (Spanish and English). The table follows the
//! language selected in `kirie_core::i18n`.

use kirie_core::i18n::{lang, Lang};

pub struct Strings {
    /// Tray menu entry.
    pub tray_record: &'static str,
    /// Shortcut shown next to the tray entry.
    pub tray_record_keys: &'static str,
    /// Settings toggle.
    pub hk_record: &'static str,
    pub hk_record_desc: &'static str,
    // Control bar.
    pub start: &'static str,
    pub pause: &'static str,
    pub resume: &'static str,
    pub stop: &'static str,
    pub discard: &'static str,
    pub bar_title: &'static str,
    /// File name prefix (`<prefix> 2026-01-31 235959.mp4`).
    pub file_prefix: &'static str,
    // Notification.
    pub toast_title: &'static str,
    pub toast_body: &'static str,
    pub toast_reveal: &'static str,
    pub failed: &'static str,
    /// Folder inside `Videos`.
    pub folder: &'static str,
    // Settings section.
    pub sec_record: &'static str,
    pub auto_save: &'static str,
    pub saved_in: &'static str,
    pub open_folder: &'static str,
    // Save dialog (when auto-save is off).
    pub mp4_files: &'static str,
}

static ES: Strings = Strings {
    tray_record: "Nueva grabación",
    tray_record_keys: "Win+Mayús+R",
    hk_record: "Usar Windows + Mayús + R para grabar la pantalla",
    hk_record_desc: "Si Windows ya usa este atajo, Kirie lo intercepta",
    start: "Iniciar",
    pause: "Pausar",
    resume: "Reanudar",
    stop: "Detener",
    discard: "Descartar",
    bar_title: "Grabación de pantalla - Kirie",
    file_prefix: "Grabación",
    toast_title: "Grabación de pantalla guardada",
    toast_body: "Selecciona aquí para reproducir el vídeo",
    toast_reveal: "Mostrar en la carpeta",
    failed: "No se pudo grabar la pantalla.",
    folder: "Grabaciones de pantalla",
    sec_record: "Grabación de pantalla",
    auto_save: "Guardar automáticamente las grabaciones de pantalla originales",
    saved_in: "Las grabaciones de pantalla se guardan en",
    open_folder: "Abrir carpeta",
    mp4_files: "Vídeo MP4",
};

static EN: Strings = Strings {
    tray_record: "New recording",
    tray_record_keys: "Win+Shift+R",
    hk_record: "Use Windows + Shift + R to record the screen",
    hk_record_desc: "If Windows already uses this shortcut, Kirie intercepts it",
    start: "Start",
    pause: "Pause",
    resume: "Resume",
    stop: "Stop",
    discard: "Discard",
    bar_title: "Screen recording - Kirie",
    file_prefix: "Recording",
    toast_title: "Screen recording saved",
    toast_body: "Select here to play the video",
    toast_reveal: "Show in folder",
    failed: "The screen could not be recorded.",
    folder: "Screen Recordings",
    sec_record: "Screen recording",
    auto_save: "Automatically save original screen recordings",
    saved_in: "Screen recordings are saved to",
    open_folder: "Open folder",
    mp4_files: "MP4 video",
};

/// Current string table.
pub fn s() -> &'static Strings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

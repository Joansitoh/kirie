//! Texts of the video player and editor, in Spanish and English.

use kirie_core::i18n::{lang, Lang};
use kirie_core::settings::{GifQuality, VideoCopy};

pub struct VStrings {
    pub copy_gif: &'static str,
    pub copy_mp4: &'static str,
    pub copy_small: &'static str,
    pub copy_frame: &'static str,
    pub save_gif: &'static str,
    pub save_small: &'static str,
    pub more_formats: &'static str,
    pub making_gif: &'static str,
    pub making_mp4: &'static str,
    pub making_small: &'static str,
    pub cancel: &'static str,
    pub gif_copied: &'static str,
    pub mp4_copied: &'static str,
    pub frame_copied: &'static str,
    pub saved: &'static str,
    pub export_failed: &'static str,
    pub cant_play: &'static str,
    pub mp4_files: &'static str,
    pub gif_files: &'static str,
    pub small_files: &'static str,
    /// Exporting over the file being edited.
    pub same_file: &'static str,
    /// Added to the suggested file name of an edited recording.
    pub edited: &'static str,
    /// Prompt when closing with edits that were not exported: title and question.
    pub unsaved_edits: &'static str,
    pub discard_edits: &'static str,
    /// Editing commands.
    pub play: &'static str,
    pub pause: &'static str,
    pub split: &'static str,
    pub delete_part: &'static str,
    pub set_start: &'static str,
    pub set_end: &'static str,
    pub crop: &'static str,
    pub hide_area: &'static str,
    pub remove_area: &'static str,
    pub speed: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
    pub reset: &'static str,
    pub apply: &'static str,
    pub done: &'static str,
    pub hide_hint: &'static str,
    pub cut_out: &'static str,
    pub cant_split: &'static str,
    pub cant_delete: &'static str,
    /// Settings page.
    pub copy_setting: &'static str,
    pub copy_setting_desc: &'static str,
    pub copy_as_gif: &'static str,
    pub copy_as_mp4: &'static str,
    pub quality_setting: &'static str,
    pub quality_setting_desc: &'static str,
    pub quality_small: &'static str,
    pub quality_balanced: &'static str,
    pub quality_high: &'static str,
}

static ES: VStrings = VStrings {
    copy_gif: "Copiar como GIF",
    copy_mp4: "Copiar como vídeo MP4",
    copy_small: "Copiar como MP4 ligero (720p)",
    copy_frame: "Copiar fotograma actual",
    save_gif: "Guardar como GIF…",
    save_small: "Guardar como MP4 ligero…",
    more_formats: "Más formatos",
    making_gif: "Creando GIF…",
    making_mp4: "Creando vídeo…",
    making_small: "Comprimiendo vídeo…",
    cancel: "Cancelar",
    gif_copied: "GIF copiado en el portapapeles",
    mp4_copied: "Vídeo copiado en el portapapeles",
    frame_copied: "Fotograma copiado en el portapapeles",
    saved: "Guardado",
    export_failed: "No se pudo convertir el vídeo",
    cant_play: "No se puede reproducir este vídeo",
    mp4_files: "Vídeo MP4",
    gif_files: "GIF animado",
    small_files: "MP4 ligero, 720p",
    same_file: "Elige otro nombre: el archivo original no se modifica",
    edited: "editado",
    unsaved_edits: "Hay cambios sin exportar",
    discard_edits: "La grabación original no se ha modificado. ¿Cerrar y descartar los cambios?",
    play: "Reproducir",
    pause: "Pausar",
    split: "Dividir",
    delete_part: "Eliminar parte",
    set_start: "Empezar aquí",
    set_end: "Terminar aquí",
    crop: "Recortar encuadre",
    hide_area: "Ocultar zonas",
    remove_area: "Quitar zona",
    speed: "Velocidad",
    undo: "Deshacer",
    redo: "Rehacer",
    reset: "Descartar todos los cambios",
    apply: "Aplicar",
    done: "Listo",
    hide_hint: "Arrastra sobre el vídeo para ocultar una zona",
    cut_out: "Eliminado",
    cant_split: "Aquí no se puede dividir",
    cant_delete: "Divide antes el vídeo para poder eliminar una parte",
    copy_setting: "Al copiar una grabación",
    copy_setting_desc: "Lo que se pega después de pulsar Copiar o Ctrl+C",
    copy_as_gif: "GIF animado",
    copy_as_mp4: "Vídeo MP4",
    quality_setting: "Calidad de los GIF",
    quality_setting_desc: "Más fluidez y nitidez, o archivos más ligeros para chats",
    quality_small: "Ligera (10 fps, 480 px)",
    quality_balanced: "Equilibrada (15 fps, 800 px)",
    quality_high: "Alta (24 fps, 1280 px)",
};

static EN: VStrings = VStrings {
    copy_gif: "Copy as GIF",
    copy_mp4: "Copy as MP4 video",
    copy_small: "Copy as light MP4 (720p)",
    copy_frame: "Copy current frame",
    save_gif: "Save as GIF…",
    save_small: "Save as light MP4…",
    more_formats: "More formats",
    making_gif: "Making GIF…",
    making_mp4: "Making video…",
    making_small: "Compressing video…",
    cancel: "Cancel",
    gif_copied: "GIF copied to the clipboard",
    mp4_copied: "Video copied to the clipboard",
    frame_copied: "Frame copied to the clipboard",
    saved: "Saved",
    export_failed: "Couldn't convert the video",
    cant_play: "This video can't be played",
    mp4_files: "MP4 video",
    gif_files: "Animated GIF",
    small_files: "Light MP4, 720p",
    same_file: "Choose another name: the original file is never changed",
    edited: "edited",
    unsaved_edits: "Some edits were not exported",
    discard_edits: "The original recording has not changed. Close and discard the edits?",
    play: "Play",
    pause: "Pause",
    split: "Split",
    delete_part: "Delete part",
    set_start: "Start here",
    set_end: "End here",
    crop: "Crop the frame",
    hide_area: "Hide areas",
    remove_area: "Remove area",
    speed: "Speed",
    undo: "Undo",
    redo: "Redo",
    reset: "Discard all edits",
    apply: "Apply",
    done: "Done",
    hide_hint: "Drag over the video to hide an area",
    cut_out: "Removed",
    cant_split: "The video can't be split here",
    cant_delete: "Split the video first to delete a part",
    copy_setting: "When copying a recording",
    copy_setting_desc: "What pastes after Copy or Ctrl+C",
    copy_as_gif: "Animated GIF",
    copy_as_mp4: "MP4 video",
    quality_setting: "GIF quality",
    quality_setting_desc: "Smoother and sharper, or lighter files for chats",
    quality_small: "Light (10 fps, 480 px)",
    quality_balanced: "Balanced (15 fps, 800 px)",
    quality_high: "High (24 fps, 1280 px)",
};

pub fn vs() -> &'static VStrings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

pub fn quality_label(q: GifQuality) -> &'static str {
    let s = vs();
    match q {
        GifQuality::Small => s.quality_small,
        GifQuality::Balanced => s.quality_balanced,
        GifQuality::High => s.quality_high,
    }
}

pub fn copy_label(c: VideoCopy) -> &'static str {
    match c {
        VideoCopy::Gif => vs().copy_as_gif,
        VideoCopy::Mp4 => vs().copy_as_mp4,
    }
}

/// "0.5×" ("0,5×" in Spanish) for a speed in percent.
pub fn speed_label(percent: u32) -> String {
    let (whole, cents) = (percent / 100, percent % 100);
    let mut s = whole.to_string();
    if cents > 0 {
        s.push(if lang() == Lang::Es { ',' } else { '.' });
        s.push_str(format!("{cents:02}").trim_end_matches('0'));
    }
    s.push('\u{d7}');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_labels() {
        let dot = |p| speed_label(p).replace(',', ".");
        assert_eq!(dot(100), "1\u{d7}");
        assert_eq!(dot(25), "0.25\u{d7}");
        assert_eq!(dot(150), "1.5\u{d7}");
        assert_eq!(dot(105), "1.05\u{d7}");
    }
}

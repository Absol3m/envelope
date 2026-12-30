//! Pièces jointes que l'interface peut afficher elle-même (aperçu et affichage dans le fil).

/// Types d'image rendus par `<img>` (un SVG ainsi chargé n'exécute aucun script).
const PREVIEW_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
    "image/svg+xml",
];

/// PDF : rendu par le lecteur natif de la webview (aperçu seulement, pas dans le fil).
const PDF_TYPE: &str = "application/pdf";

/// Image rendue par `<img>` (affichable dans le fil comme dans l'aperçu).
pub fn is_image(mime: &str) -> bool {
    PREVIEW_TYPES.iter().any(|t| t.eq_ignore_ascii_case(mime))
}

pub fn is_pdf(mime: &str) -> bool {
    mime.eq_ignore_ascii_case(PDF_TYPE)
}

/// Au-delà, le fichier s'ouvre dans l'application du système.
const PREVIEW_MAX: u64 = 15 * 1024 * 1024;

/// Faut-il afficher cette pièce jointe dans l'application (une seule règle, pour l'interface et pour le protocole
/// `attachment://` qui sert les octets) ?
pub fn previewable(mime: &str, size: u64) -> bool {
    size <= PREVIEW_MAX && (is_image(mime) || is_pdf(mime))
}

/// Taille maximale d'un objet iCalendar lu (une invitation fait quelques Ko ; au-delà, ce n'en est pas une).
pub const CALENDAR_MAX: u64 = 1024 * 1024;

/// Objet iCalendar (invitation, réponse, annulation) : une seule règle, pour l'interface (carte d'invitation) et pour
/// le moteur qui le lit.
pub fn is_calendar(mime: &str, filename: Option<&str>, size: u64) -> bool {
    let typed = ["text/calendar", "application/ics"]
        .iter()
        .any(|t| t.eq_ignore_ascii_case(mime));
    let named = filename.is_some_and(|f| f.to_ascii_lowercase().ends_with(".ics"));
    size <= CALENDAR_MAX && (typed || named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_et_taille() {
        assert!(previewable("image/png", 1));
        assert!(previewable("IMAGE/JPEG", PREVIEW_MAX));
        assert!(previewable("image/svg+xml", 10));
        assert!(!previewable("image/png", PREVIEW_MAX + 1));
        assert!(previewable("application/PDF", 10));
        assert!(!previewable("application/pdf", PREVIEW_MAX + 1));
        assert!(is_image("image/png") && !is_image("application/pdf"));
        assert!(!previewable("image/tiff", 10));
        assert!(!previewable("text/html", 10));
        assert!(is_calendar("Text/Calendar", None, 2_000));
        assert!(is_calendar(
            "application/octet-stream",
            Some("Invite.ICS"),
            2_000
        ));
        assert!(!is_calendar("text/plain", Some("notes.txt"), 2_000));
        assert!(!is_calendar("text/calendar", None, CALENDAR_MAX + 1));
    }
}

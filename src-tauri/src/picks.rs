//! Chemins choisis par l'utilisateur dans un sélecteur natif **ouvert par l'application**.
//!
//! L'interface (la webview) n'a jamais à fournir un chemin pour importer ou exporter : elle reçoit un
//! jeton opaque et le rend. Ainsi, même une page compromise ne peut pas faire lire ou écrire un chemin
//! que l'utilisateur n'a pas désigné lui-même. Les jetons sont à usage limité : peu nombreux, oubliés
//! après usage, les plus anciens écartés.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_PICKS: usize = 8;

#[derive(Default)]
pub struct Picks(Mutex<VecDeque<(String, PathBuf)>>);

impl Picks {
    /// Mémorise un chemin choisi et renvoie son jeton.
    pub fn remember(&self, path: PathBuf) -> String {
        let token = uuid::Uuid::new_v4().to_string();
        let mut picks = self.0.lock().unwrap_or_else(|e| e.into_inner());
        picks.push_back((token.clone(), path));
        while picks.len() > MAX_PICKS {
            picks.pop_front();
        }
        token
    }

    /// Le chemin désigné par ce jeton, s'il existe encore.
    pub fn get(&self, token: &str) -> Option<PathBuf> {
        let picks = self.0.lock().unwrap_or_else(|e| e.into_inner());
        picks
            .iter()
            .find(|(t, _)| t == token)
            .map(|(_, p)| p.clone())
    }

    pub fn forget(&self, token: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(t, _)| t != token);
    }
}

/// Chemin désigné dans un sélecteur natif.
pub fn dialog_path(p: tauri_plugin_dialog::FilePath) -> crate::error::Result<PathBuf> {
    p.into_path()
        .map_err(|e| crate::error::AppError::Invalid((e.to_string()).into()))
}

/// Lit un fichier choisi, après avoir vérifié sa taille (borne contre un fichier énorme) : `too_large` sinon.
pub async fn read_capped(
    path: &std::path::Path,
    max: u64,
    too_large: impl FnOnce() -> crate::error::AppError,
) -> crate::error::Result<Vec<u8>> {
    if tokio::fs::metadata(path).await?.len() > max {
        return Err(too_large());
    }
    Ok(tokio::fs::read(path).await?)
}

/// Sélecteur natif d'un fichier texte (carnet `.vcf`, agenda `.ics`…), lu borné ; `None` si l'utilisateur annule. Les
/// vieux exports (Outlook, téléphones) ne sont pas toujours en UTF-8 : remplacement plutôt que refus.
pub async fn pick_text(
    app: &tauri::AppHandle,
    title: &str,
    filter: &str,
    extensions: &[&str],
    max: u64,
    too_large: impl FnOnce() -> crate::error::AppError,
) -> crate::error::Result<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let Some(picked) = app
        .dialog()
        .file()
        .set_title(title)
        .add_filter(filter, extensions)
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let bytes = read_capped(&dialog_path(picked)?, max, too_large).await?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// « Enregistrer sous » (nom proposé d'après `name`, extension `ext`) ; `None` si l'utilisateur annule.
pub fn save_path(
    app: &tauri::AppHandle,
    name: &str,
    filter: &str,
    ext: &str,
) -> crate::error::Result<Option<PathBuf>> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog()
        .file()
        .set_file_name(format!("{}.{ext}", crate::mail::export::slug(name)))
        .add_filter(filter, &[ext])
        .blocking_save_file()
        .map(dialog_path)
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jetons_opaques_limites_et_oublies() {
        let picks = Picks::default();
        let a = picks.remember(PathBuf::from("/a"));
        assert_eq!(picks.get(&a), Some(PathBuf::from("/a")));
        assert_eq!(
            picks.get("/etc/passwd"),
            None,
            "un chemin n'est pas un jeton"
        );
        picks.forget(&a);
        assert_eq!(picks.get(&a), None);
        // Au-delà de la limite, les plus anciens sont écartés.
        let tokens: Vec<String> = (0..MAX_PICKS + 3)
            .map(|i| picks.remember(PathBuf::from(format!("/p{i}"))))
            .collect();
        assert_eq!(picks.get(&tokens[0]), None);
        assert_eq!(
            picks.get(&tokens[MAX_PICKS + 2]),
            Some(PathBuf::from(format!("/p{}", MAX_PICKS + 2)))
        );
    }
}

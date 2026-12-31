//! Commandes du carnet de contacts. Les fichiers (import, export, photo) sont choisis dans le sélecteur natif ouvert
//! ici : l'interface ne fournit jamais de chemin.

use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use super::vcard::{PHOTO_MAX, PHOTO_TYPES};
use super::{
    AddressBook, Contact, ContactDraft, ContactSummary, GroupSuggestion, VcardImport,
    IMPORT_MAX_BYTES,
};
use crate::error::{AppError, Result};
use crate::{picks, AppState};

#[tauri::command]
pub async fn address_books(state: State<'_, AppState>) -> Result<Vec<AddressBook>> {
    super::books(&state.db).await
}

#[tauri::command]
pub async fn create_address_book(state: State<'_, AppState>, name: String) -> Result<i64> {
    super::create_book(&state.db, &name).await
}

#[tauri::command]
pub async fn rename_address_book(state: State<'_, AppState>, id: i64, name: String) -> Result<()> {
    super::rename_book(&state.db, id, &name).await
}

#[tauri::command]
pub async fn delete_address_book(state: State<'_, AppState>, id: i64) -> Result<()> {
    super::delete_book(&state.db, id).await
}

#[tauri::command]
pub async fn list_contacts(
    state: State<'_, AppState>,
    book_id: Option<i64>,
    group_id: Option<i64>,
    query: String,
) -> Result<Vec<ContactSummary>> {
    super::list(&state.db, book_id, group_id, &query).await
}

#[tauri::command]
pub async fn contact_groups(state: State<'_, AppState>) -> Result<Vec<ContactSummary>> {
    super::groups(&state.db).await
}

#[tauri::command]
pub async fn get_contact(state: State<'_, AppState>, id: i64) -> Result<Contact> {
    super::get(&state.db, id).await
}

#[tauri::command]
pub async fn contact_by_email(
    state: State<'_, AppState>,
    email: String,
) -> Result<Option<ContactSummary>> {
    super::by_email(&state.db, &email).await
}

#[tauri::command]
pub async fn save_contact(state: State<'_, AppState>, draft: ContactDraft) -> Result<Contact> {
    super::save(&state.db, draft).await
}

#[tauri::command]
pub async fn delete_contacts(state: State<'_, AppState>, ids: Vec<i64>) -> Result<()> {
    super::delete(&state.db, &ids).await
}

#[tauri::command]
pub async fn merge_contacts(state: State<'_, AppState>, ids: Vec<i64>) -> Result<Contact> {
    super::merge(&state.db, &ids).await
}

#[tauri::command]
pub async fn duplicate_contacts(state: State<'_, AppState>) -> Result<Vec<Vec<ContactSummary>>> {
    super::duplicates(&state.db).await
}

#[tauri::command]
pub async fn suggest_groups(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<GroupSuggestion>> {
    super::suggest_groups(&state.db, &query, 5).await
}

/// Choisit un fichier `.vcf` et l'importe dans le carnet. `None` si l'utilisateur annule.
#[tauri::command]
pub async fn import_vcards(
    app: AppHandle,
    state: State<'_, AppState>,
    book_id: i64,
) -> Result<Option<VcardImport>> {
    let texts = crate::native_text::get();
    let Some(picked) = app
        .dialog()
        .file()
        .set_title(&texts.vcard_pick_title)
        .add_filter(&texts.vcard_filter, &["vcf", "vcard"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let path = picks::dialog_path(picked)?;
    let bytes = picks::read_capped(&path, IMPORT_MAX_BYTES, || {
        AppError::Invalid(msg!(
            "contacts.file_too_large",
            "this contacts file is too large (64 MB at most)"
        ))
    })
    .await?;
    // Les vieux exports (Outlook, téléphones) ne sont pas toujours en UTF-8 : remplacement plutôt que refus.
    let text = String::from_utf8_lossy(&bytes);
    super::import(&state.db, book_id, &text).await.map(Some)
}

/// Enregistre les fiches choisies (tout le carnet si `ids` est vide) dans un fichier `.vcf`. Renvoie le nombre de
/// fiches écrites, `None` si l'utilisateur annule.
#[tauri::command]
pub async fn export_vcards(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<i64>,
    book_id: Option<i64>,
    default_name: String,
) -> Result<Option<usize>> {
    let texts = crate::native_text::get();
    let Some(picked) = app
        .dialog()
        .file()
        .set_file_name(crate::mail::export::slug(&default_name) + ".vcf")
        .add_filter(&texts.vcard_filter, &["vcf"])
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let path = picks::dialog_path(picked)?;
    let (text, count) = super::export(&state.db, &ids, book_id).await?;
    tokio::fs::write(&path, text).await?;
    Ok(Some(count))
}

/// Choisit une image et en fait la photo de la fiche. `None` si l'utilisateur annule.
#[tauri::command]
pub async fn pick_contact_photo(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
) -> Result<Option<Contact>> {
    let texts = crate::native_text::get();
    let extensions: Vec<&str> = PHOTO_TYPES
        .iter()
        .flat_map(|(_, e)| e.iter().copied())
        .collect();
    let Some(picked) = app
        .dialog()
        .file()
        .set_title(&texts.photo_pick_title)
        .add_filter(&texts.photo_filter, &extensions)
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let path = picks::dialog_path(picked)?;
    let bytes = picks::read_capped(&path, PHOTO_MAX as u64, || {
        AppError::Invalid(msg!(
            "contacts.photo_too_large",
            "this photo is too large (2 MB at most)"
        ))
    })
    .await?;
    let mime = super::image_type(&bytes).ok_or_else(|| {
        AppError::Invalid(msg!(
            "contacts.photo_format",
            "choose a JPEG, PNG, GIF or WebP image"
        ))
    })?;
    super::set_photo(&state.db, id, Some((mime.to_string(), bytes)))
        .await
        .map(Some)
}

#[tauri::command]
pub async fn remove_contact_photo(state: State<'_, AppState>, id: i64) -> Result<Contact> {
    super::set_photo(&state.db, id, None).await
}

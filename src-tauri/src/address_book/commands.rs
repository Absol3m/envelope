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
use crate::sync_accounts::{self, Kind, SyncAccount};
use crate::{picks, AppState};

/// Écriture réussie : ce qui a changé dans un carnet distant part au serveur.
fn then_push<T>(app: &AppHandle, r: Result<T>) -> Result<T> {
    if r.is_ok() {
        super::sync::push_pending(app);
    }
    r
}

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
pub async fn save_contact(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: ContactDraft,
) -> Result<Contact> {
    then_push(&app, super::save(&state.db, draft).await)
}

#[tauri::command]
pub async fn delete_contacts(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<i64>,
) -> Result<()> {
    then_push(&app, super::delete(&state.db, &ids).await)
}

#[tauri::command]
pub async fn merge_contacts(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<i64>,
) -> Result<Contact> {
    then_push(&app, super::merge(&state.db, &ids).await)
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
    then_push(&app, super::import(&state.db, book_id, &text).await).map(Some)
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
    then_push(
        &app,
        super::set_photo(&state.db, id, Some((mime.to_string(), bytes))).await,
    )
    .map(Some)
}

#[tauri::command]
pub async fn remove_contact_photo(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
) -> Result<Contact> {
    then_push(&app, super::set_photo(&state.db, id, None).await)
}

// ---------------------------------------------------------------------------------------------------------------
// Comptes de synchronisation

#[tauri::command]
pub async fn sync_accounts(state: State<'_, AppState>) -> Result<Vec<SyncAccount>> {
    sync_accounts::list(&state.db).await
}

/// Serveur CardDAV avec identifiant et mot de passe : les carnets sont découverts avant l'enregistrement (adresse ou
/// identifiants faux : rien n'est gardé). Le mot de passe va au trousseau du système, ou celui d'un compte de courrier
/// est repris (`mail_account_id` : même hébergeur, mêmes identifiants).
#[tauri::command]
pub async fn add_dav_account(
    state: State<'_, AppState>,
    url: String,
    username: String,
    password: Option<String>,
    mail_account_id: Option<String>,
) -> Result<SyncAccount> {
    let url = normalize_url(&url)?;
    let username = username.trim().to_string();
    let mut a = sync_accounts::new(Kind::Dav, String::new());
    a.username = Some(username.clone());
    // Mot de passe saisi (gardé dans le trousseau), ou repris du compte de courrier (rien de copié).
    let (auth, secret) = match (password, mail_account_id) {
        (Some(password), _) => (
            crate::dav::Auth::Basic {
                user: username.clone(),
                password: password.clone(),
            },
            Some(crate::mail::secrets::Secret::Password(password)),
        ),
        (None, Some(mail)) => {
            a.mail_account_id = Some(mail);
            (sync_accounts::auth(&state.db, &a).await?, None)
        }
        (None, None) => {
            return Err(AppError::Invalid(msg!(
                "sync.password",
                "a password is required"
            )));
        }
    };
    let (client, _) = super::sync::carddav::discover(&url, &auth).await?;
    let host = client.base_url.host().unwrap_or_default().to_string();
    a.label = format!("{username} ({host})");
    a.url = Some(client.base_url.to_string());
    sync_accounts::insert(&state.db, &a, secret).await?;
    Ok(a)
}

/// Contacts d'un compte de courrier JMAP (RFC 9610), avec ses identifiants.
#[tauri::command]
pub async fn add_jmap_sync_account(
    state: State<'_, AppState>,
    mail_account_id: String,
) -> Result<SyncAccount> {
    let (mail, client) =
        crate::mail::jmap::Client::open_account(&state.db, &mail_account_id).await?;
    if !client.has_contacts() {
        return Err(AppError::Invalid(msg!(
            "jmap.no_contacts",
            "this JMAP server offers no contacts"
        )));
    }
    let mut a = sync_accounts::new(Kind::Jmap, mail.email.clone());
    a.url = mail.jmap_url.clone();
    a.mail_account_id = Some(mail_account_id);
    sync_accounts::insert(&state.db, &a, None).await?;
    Ok(a)
}

/// Adresse saisie : `https://` ajouté si absent ; HTTPS exigé (HTTP seulement vers la machine locale).
fn normalize_url(input: &str) -> Result<String> {
    let t = input.trim();
    let full = if t.contains("://") {
        t.to_string()
    } else {
        format!("https://{t}")
    };
    crate::tls::secure_url(&full)
        .map(|u| u.to_string())
        .ok_or_else(|| crate::dav::insecure(t))
}

/// Google ou Microsoft : autorisation dans le navigateur, jetons propres aux contacts et à l'agenda.
#[tauri::command]
pub async fn add_oauth_sync_account(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: Kind,
) -> Result<SyncAccount> {
    let (a, secret) = sync_accounts::authorize(kind, crate::commands::browser(&app)).await?;
    sync_accounts::insert(&state.db, &a, Some(secret)).await?;
    Ok(a)
}

#[tauri::command]
pub async fn remove_sync_account(state: State<'_, AppState>, id: String) -> Result<()> {
    sync_accounts::remove(&state.db, &id).await
}

/// Synchronise maintenant ce compte (tous si `id` est absent) ; rend à la fin (le résultat est noté sur le compte).
#[tauri::command]
pub async fn sync_contacts(app: AppHandle, id: Option<String>) -> Result<()> {
    super::sync::sync_now(&app, id).await
}

//! Commandes des comptes de synchronisation, communes aux carnets et aux agendas.

use tauri::{AppHandle, State};

use super::{Kind, Service, SyncAccount};
use crate::address_book::sync::carddav;
use crate::calendar::sync::{webcal, Events};
use crate::dav::Auth;
use crate::error::{AppError, Result};
use crate::mail::secrets::Secret;
use crate::AppState;

#[tauri::command]
pub async fn sync_accounts(state: State<'_, AppState>) -> Result<Vec<SyncAccount>> {
    super::list(&state.db).await
}

/// Hôte d'une adresse (nom du compte).
fn host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

/// Serveur CardDAV / CalDAV avec identifiant et mot de passe : carnets et agendas sont découverts avant
/// l'enregistrement (adresse ou identifiants faux : rien n'est gardé), et le compte garde les services que le
/// serveur offre. `calendar_url` : adresse CalDAV quand elle diffère (iCloud, Fastmail). Le mot de passe va au
/// trousseau du système, ou celui d'un compte de courrier est repris (`mail_account_id` : mêmes identifiants).
#[tauri::command]
pub async fn add_dav_account(
    state: State<'_, AppState>,
    url: String,
    calendar_url: Option<String>,
    username: String,
    password: Option<String>,
    mail_account_id: Option<String>,
) -> Result<SyncAccount> {
    let url = super::normalize_url(&url)?;
    let calendar_start = match calendar_url.as_deref().map(str::trim) {
        Some(c) if !c.is_empty() => super::normalize_url(c)?,
        _ => url.clone(),
    };
    let username = username.trim().to_string();
    let mut a = super::new(Kind::Dav, String::new());
    a.username = Some(username.clone());
    // Mot de passe saisi (gardé dans le trousseau), ou repris du compte de courrier (rien de copié).
    let (auth, secret) = match (password, mail_account_id) {
        (Some(password), _) => (
            Auth::Basic {
                user: username.clone(),
                password: password.clone(),
            },
            Some(Secret::Password(password)),
        ),
        (None, Some(mail)) => {
            a.mail_account_id = Some(mail);
            (super::auth(&state.db, &a).await?, None)
        }
        (None, None) => {
            return Err(AppError::Invalid(msg!(
                "sync.password",
                "a password is required"
            )));
        }
    };
    let (cards, cals) = tokio::join!(
        carddav::discover(&url, &auth),
        crate::sync_accounts::dav::discover::<Events>(&calendar_start, &auth)
    );
    let context = |f: super::dav::Found| f.client.base_url.to_string();
    match (cards, cals) {
        // Une vraie erreur (identifiants, réseau) passe avant « rien trouvé ».
        (Err(e1), Err(e2)) => {
            return Err(if !super::absent(&e1) {
                e1
            } else if !super::absent(&e2) {
                e2
            } else {
                AppError::Invalid(msg!(
                    "dav.nothing_found",
                    "no address book or calendar was found on this server"
                ))
            });
        }
        (c, k) => {
            a.contacts = c.is_ok();
            a.calendars = k.is_ok();
            let cards_url = c.ok().map(context);
            let cals_url = k.ok().map(context);
            a.calendar_url = cals_url
                .clone()
                .filter(|k| cards_url.is_some() && cards_url.as_ref() != Some(k));
            a.url = cards_url.or(cals_url);
        }
    }
    let host = host(a.url.as_deref().unwrap_or_default());
    a.label = format!("{username} ({host})");
    super::insert(&state.db, &a, secret).await?;
    Ok(a)
}

/// Contacts et agendas d'un compte de courrier JMAP, avec ses identifiants.
#[tauri::command]
pub async fn add_jmap_sync_account(
    state: State<'_, AppState>,
    mail_account_id: String,
) -> Result<SyncAccount> {
    let (mail, client) =
        crate::mail::jmap::Client::open_account(&state.db, &mail_account_id).await?;
    if !client.has_contacts() && !client.has_calendars() {
        return Err(AppError::Invalid(msg!(
            "jmap.no_contacts",
            "this JMAP server offers no contacts"
        )));
    }
    let mut a = super::new(Kind::Jmap, mail.email.clone());
    a.url = mail.jmap_url.clone();
    a.mail_account_id = Some(mail_account_id);
    a.contacts = client.has_contacts();
    a.calendars = client.has_calendars();
    super::insert(&state.db, &a, None).await?;
    Ok(a)
}

/// Google ou Microsoft : autorisation dans le navigateur, jetons propres aux contacts et à l'agenda.
#[tauri::command]
pub async fn add_oauth_sync_account(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: Kind,
) -> Result<SyncAccount> {
    let (a, secret) = super::authorize(kind, crate::commands::browser(&app)).await?;
    super::insert(&state.db, &a, Some(secret)).await?;
    Ok(a)
}

/// Abonnement à un agenda publié : lu une première fois avant d'être gardé (adresse fausse : rien n'est gardé).
#[tauri::command]
pub async fn add_webcal_account(state: State<'_, AppState>, url: String) -> Result<SyncAccount> {
    let url = webcal::normalize(&url)?;
    let mut a = super::new(Kind::Webcal, host(&url));
    a.url = Some(url);
    super::insert(&state.db, &a, None).await?;
    if let Err(e) = super::sync_account(&state.db, &a.id).await {
        super::remove(&state.db, &a.id).await?;
        return Err(e);
    }
    // Le nom vient du fichier publié, s'il en donne un.
    let named: Option<String> =
        sqlx::query_scalar("SELECT name FROM calendars WHERE sync_account_id = ?")
            .bind(&a.id)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    if let Some(name) = named {
        sqlx::query("UPDATE sync_accounts SET label = ? WHERE id = ?")
            .bind(&name)
            .bind(&a.id)
            .execute(&state.db)
            .await?;
    }
    super::get(&state.db, &a.id).await
}

#[tauri::command]
pub async fn remove_sync_account(state: State<'_, AppState>, id: String) -> Result<()> {
    super::remove(&state.db, &id).await
}

/// Active ou retire les carnets ou les agendas d'un compte (l'interface lance ensuite la synchro).
#[tauri::command]
pub async fn set_sync_service(
    state: State<'_, AppState>,
    id: String,
    service: Service,
    on: bool,
) -> Result<()> {
    super::set_service(&state.db, &id, service, on).await
}

/// Synchronise maintenant ce compte (tous si `id` est absent) ; rend à la fin (le résultat est noté sur le compte).
#[tauri::command]
pub async fn sync_accounts_now(app: AppHandle, id: Option<String>) -> Result<()> {
    super::sync_now(&app, id).await
}

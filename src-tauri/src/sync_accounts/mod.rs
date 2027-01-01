//! Comptes de synchronisation des contacts et des agendas (#14, C2 et A3) : un serveur CardDAV / CalDAV (mot de
//! passe), Google (OAuth), JMAP (identifiants du compte de courrier), Microsoft Graph (OAuth), un agenda publié
//! (abonnement webcal). Un compte sert les carnets, les agendas ou les deux (`contacts`, `calendars`).
//!
//! Un compte de courrier peut prêter ses identifiants (JMAP, ou même mot de passe pour un serveur CardDAV du même
//! hébergeur) ; sinon le secret propre au compte est dans le trousseau du système (`sync-<id>`), jamais en base.

pub mod commands;
pub mod dav;
pub mod graph;
pub mod jmap;
pub mod store;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};
use ts_rs::TS;

use crate::dav::Auth;
use crate::error::{AppError, Result};
use crate::mail::account;
use crate::mail::oauth::{self, OAuthProvider};
use crate::mail::secrets::{self, Secret};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, TS)]
#[ts(export, rename = "SyncKind")]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum Kind {
    /// CardDAV (et CalDAV) avec identifiant et mot de passe.
    Dav,
    /// CardDAV de Google, autorisation OAuth.
    Google,
    /// JMAP Contacts (RFC 9610), avec les identifiants du compte de courrier JMAP.
    Jmap,
    /// Microsoft Graph (contacts et agendas d'Outlook.com et de Microsoft 365), autorisation OAuth.
    Graph,
    /// Agenda publié (`webcal://`, `.ics` lu périodiquement), en lecture seule.
    Webcal,
}

impl Kind {
    /// Fournisseur et autorisations demandées, pour un compte autorisé par OAuth.
    fn oauth(self) -> Option<(OAuthProvider, &'static str)> {
        match self {
            Kind::Google => Some((OAuthProvider::Google, GOOGLE_SCOPE)),
            Kind::Graph => Some((OAuthProvider::Microsoft, GRAPH_SCOPE)),
            Kind::Dav | Kind::Jmap | Kind::Webcal => None,
        }
    }
}

/// Autorisations demandées : contacts et agendas, pour ne pas redemander quand l'agenda se synchronisera.
const GOOGLE_SCOPE: &str =
    "https://www.googleapis.com/auth/carddav https://www.googleapis.com/auth/calendar openid email";
const GRAPH_SCOPE: &str = "https://graph.microsoft.com/Contacts.ReadWrite https://graph.microsoft.com/Calendars.ReadWrite offline_access openid email";
/// Point d'entrée CardDAV de Google (redirige vers le carnet de l'utilisateur).
pub const GOOGLE_CARDDAV: &str = "https://www.googleapis.com/.well-known/carddav";

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SyncAccount {
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub url: Option<String>,
    pub username: Option<String>,
    pub mail_account_id: Option<String>,
    pub last_sync_at: Option<String>,
    /// Dernière erreur, codée (`describeStored` côté interface).
    pub sync_error: Option<String>,
    /// Synchronise les carnets.
    pub contacts: bool,
    /// Synchronise les agendas.
    pub calendars: bool,
    /// Adresse de départ CalDAV, si elle diffère de `url`.
    pub calendar_url: Option<String>,
}

fn secret_id(id: &str) -> String {
    format!("sync-{id}")
}

const COLUMNS: &str =
    "id, kind, label, url, username, mail_account_id, last_sync_at, sync_error, contacts, \
     calendars, calendar_url FROM sync_accounts";

pub async fn list(db: &SqlitePool) -> Result<Vec<SyncAccount>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} ORDER BY created_at"
    )))
    .fetch_all(db)
    .await?)
}

pub async fn get(db: &SqlitePool, id: &str) -> Result<SyncAccount> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound(msg!("sync.not_found", "sync account not found")))
}

/// Enregistre un compte (et son secret propre, s'il en a un). Un même serveur avec le même identifiant n'est
/// enregistré qu'une fois.
pub async fn insert(db: &SqlitePool, a: &SyncAccount, secret: Option<Secret>) -> Result<()> {
    let twin: Option<String> = sqlx::query_scalar(
        "SELECT id FROM sync_accounts WHERE kind = ? AND label = ? AND url IS ? AND username IS ?",
    )
    .bind(a.kind)
    .bind(&a.label)
    .bind(&a.url)
    .bind(&a.username)
    .fetch_optional(db)
    .await?;
    if twin.is_some() {
        return Err(AppError::Invalid(msg!(
            "sync.duplicate",
            "this account is already synchronized"
        )));
    }
    if let Some(secret) = secret {
        secrets::store(&secret_id(&a.id), secret).await?;
    }
    sqlx::query(
        "INSERT INTO sync_accounts (id, kind, label, url, username, mail_account_id, contacts, calendars, \
         calendar_url) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&a.id)
    .bind(a.kind)
    .bind(&a.label)
    .bind(&a.url)
    .bind(&a.username)
    .bind(&a.mail_account_id)
    .bind(a.contacts)
    .bind(a.calendars)
    .bind(&a.calendar_url)
    .execute(db)
    .await?;
    Ok(())
}

pub fn new(kind: Kind, label: String) -> SyncAccount {
    SyncAccount {
        id: uuid::Uuid::new_v4().to_string(),
        kind,
        label,
        url: None,
        username: None,
        mail_account_id: None,
        last_sync_at: None,
        sync_error: None,
        contacts: kind != Kind::Webcal,
        calendars: true,
        calendar_url: None,
    }
}

/// Retire le compte, ses carnets (et leurs fiches, par cascade) et son secret propre.
pub async fn remove(db: &SqlitePool, id: &str) -> Result<()> {
    sqlx::query("DELETE FROM sync_accounts WHERE id = ?")
        .bind(id)
        .execute(db)
        .await?;
    secrets::delete(&secret_id(id)).await
}

/// Note le résultat d'une synchro : l'heure si elle a réussi, l'erreur sinon.
pub async fn set_status(db: &SqlitePool, id: &str, error: Option<&AppError>) -> Result<()> {
    let q = match error {
        None => sqlx::query(
            "UPDATE sync_accounts SET sync_error = NULL, \
             last_sync_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?",
        ),
        Some(e) => {
            sqlx::query("UPDATE sync_accounts SET sync_error = ? WHERE id = ?").bind(e.to_wire())
        }
    };
    q.bind(id).execute(db).await?;
    Ok(())
}

/// Identifiants à présenter au serveur (jeton OAuth rafraîchi si besoin), y compris ceux prêtés par un compte de
/// courrier.
pub async fn auth(db: &SqlitePool, a: &SyncAccount) -> Result<Auth> {
    if let Some((provider, _)) = a.kind.oauth() {
        return Ok(Auth::Bearer(
            oauth::fresh_access_token(provider, &secret_id(&a.id)).await?,
        ));
    }
    match &a.mail_account_id {
        Some(mail) => {
            let mail = account::get(db, mail).await?;
            let cred = account::resolve_credential(&mail).await?;
            Ok(Auth::from_mail(&mail, cred, a.username.as_deref()))
        }
        None => Ok(Auth::Basic {
            user: a.username.clone().unwrap_or_default(),
            password: secrets::password(&secret_id(&a.id)).await?,
        }),
    }
}

/// Autorisation OAuth (Google ou Microsoft) pour les contacts et l'agenda : jetons propres, distincts de ceux du
/// courrier. Rend le compte prêt à enregistrer, avec son secret.
pub async fn authorize(
    kind: Kind,
    open_browser: impl FnOnce(&str) -> Result<()>,
) -> Result<(SyncAccount, Secret)> {
    let (provider, scope) = kind
        .oauth()
        .ok_or_else(|| AppError::Invalid(msg!("sync.kind", "unsupported account kind")))?;
    let auth = oauth::authorize_scoped(provider, scope, open_browser).await?;
    let label = auth
        .email
        .clone()
        .unwrap_or_else(|| provider.label().to_string());
    let mut a = new(kind, label);
    if kind == Kind::Google {
        a.url = Some(GOOGLE_CARDDAV.to_string());
    }
    Ok((a, Secret::OAuth(auth.tokens)))
}

// ---------------------------------------------------------------------------------------------------------------
// Synchro des comptes

/// Point d'entrée CalDAV de Google (redirige vers les agendas de l'utilisateur).
pub const GOOGLE_CALDAV: &str = "https://www.googleapis.com/.well-known/caldav";
/// Synchro périodique de tous les comptes.
const PERIOD: Duration = Duration::from_secs(15 * 60);
/// Premier passage après le démarrage (laisse la synchro du courrier partir d'abord).
const FIRST: Duration = Duration::from_secs(20);
/// Délai qui regroupe les modifications rapprochées en un seul envoi.
const PUSH_DELAY: Duration = Duration::from_secs(2);

fn no_url() -> AppError {
    AppError::Invalid(msg!("sync.no_url", "this account has no server address"))
}

/// Adresse de départ du compte (carnets ; agendas sans adresse propre).
pub fn url(a: &SyncAccount) -> Result<&str> {
    a.url.as_deref().ok_or_else(no_url)
}

/// Adresse de départ CalDAV du compte.
pub fn calendar_url(a: &SyncAccount) -> Result<&str> {
    match a.kind {
        Kind::Google => Ok(GOOGLE_CALDAV),
        _ => a.calendar_url.as_deref().map_or_else(|| url(a), Ok),
    }
}

/// Identifiants exigés par ce protocole (JMAP et webcal public n'en prennent pas ici).
pub fn required(auth: Option<&Auth>) -> Result<&Auth> {
    auth.ok_or_else(|| AppError::Invalid(msg!("sync.kind", "unsupported account kind")))
}

/// Codes des erreurs « ce serveur n'offre pas ce service » : le compte cesse de le synchroniser, sans erreur.
const ABSENT: &[&str] = &[
    "dav.no_address_book",
    "dav.no_calendar",
    "jmap.no_contacts",
    "jmap.no_calendars",
];

fn absent(e: &AppError) -> bool {
    matches!(e, AppError::Invalid(m) if ABSENT.contains(&m.code))
}

/// Ce qu'un compte synchronise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
#[ts(export, rename = "SyncService")]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Contacts,
    Calendars,
}

/// Active ou non un service du compte ; le retirer efface ses collections sur cet appareil (elles restent sur le
/// serveur).
pub async fn set_service(db: &SqlitePool, id: &str, service: Service, on: bool) -> Result<()> {
    let (set, drop) = match service {
        Service::Contacts => (
            "UPDATE sync_accounts SET contacts = ? WHERE id = ?",
            "DELETE FROM address_books WHERE sync_account_id = ?",
        ),
        Service::Calendars => (
            "UPDATE sync_accounts SET calendars = ? WHERE id = ?",
            "DELETE FROM calendars WHERE sync_account_id = ?",
        ),
    };
    let mut tx = db.begin().await?;
    sqlx::query(set).bind(on).bind(id).execute(&mut *tx).await?;
    if !on {
        sqlx::query(drop).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Une synchro à la fois par compte (synchro périodique, après une modification, à la demande).
fn account_lock(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Mutex::default);
    LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(id.to_string())
        .or_default()
        .clone()
}

/// Synchronise un compte (carnets puis agendas) et note le résultat (heure ou erreur).
pub async fn sync_account(db: &SqlitePool, id: &str) -> Result<()> {
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    let a = get(db, id).await?;
    let result = run_account(db, &a).await;
    set_status(db, id, result.as_ref().err()).await?;
    result
}

async fn run_account(db: &SqlitePool, a: &SyncAccount) -> Result<()> {
    let auth = match a.kind {
        Kind::Jmap => None,
        Kind::Webcal if a.username.is_none() => None,
        _ => Some(auth(db, a).await?),
    };
    // Un service en échec n'empêche pas l'autre ; un service que le serveur n'offre pas est arrêté sans erreur.
    let mut errors = store::FirstError::default();
    let mut outcome = async |service, r: Result<()>| -> Result<()> {
        match r {
            Err(e) if absent(&e) => {
                tracing::info!(account = %a.id, ?service, "service not offered by the server");
                set_service(db, &a.id, service, false).await
            }
            Err(e) => {
                errors.keep(e);
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    };
    if a.contacts {
        let r = crate::address_book::sync::sync(db, a, auth.as_ref()).await;
        outcome(Service::Contacts, r).await?;
    }
    if a.calendars {
        let r = crate::calendar::sync::sync(db, a, auth.as_ref()).await;
        outcome(Service::Calendars, r).await?;
    }
    errors.finish()
}

/// Comptes à synchroniser.
enum Which {
    One(String),
    All,
    /// Ceux qui ont des changements de cet appareil à envoyer.
    Pending,
}

async fn account_ids(db: &SqlitePool, which: Which) -> Result<Vec<String>> {
    use store::Domain;
    let q = match which {
        Which::One(id) => return Ok(vec![id]),
        Which::All => "SELECT id FROM sync_accounts".to_string(),
        Which::Pending => format!(
            "{} UNION {}",
            store::pending_sql(&crate::address_book::sync::Cards::TABLES),
            store::pending_sql(&crate::calendar::sync::Events::TABLES)
        ),
    };
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(q))
        .fetch_all(db)
        .await?)
}

/// Synchronise ces comptes ; l'erreur de l'un n'arrête pas les autres (elle est notée sur le compte). Prévient
/// l'interface s'il y en avait.
async fn sync_some(app: &AppHandle, which: Which) -> Result<()> {
    let db = app.state::<crate::AppState>().db.clone();
    let ids = account_ids(&db, which).await?;
    for id in &ids {
        if let Err(e) = sync_account(&db, id).await {
            tracing::warn!(account = %id, error = %e, "account sync failed");
        }
    }
    if !ids.is_empty() {
        let _ = app.emit(crate::address_book::sync::CHANGED_EVENT, ());
        let _ = app.emit(crate::calendar::sync::CHANGED_EVENT, ());
    }
    Ok(())
}

/// Écriture réussie : ce qui a changé dans un carnet ou un agenda distant part au serveur.
pub fn then_push<T>(app: &AppHandle, r: Result<T>) -> Result<T> {
    if r.is_ok() {
        push_pending(app);
    }
    r
}

/// Après une modification sur cet appareil : envoie bientôt les changements (comptes concernés seulement). Les
/// modifications faites pendant l'attente partent avec le même envoi.
pub fn push_pending(app: &AppHandle) {
    static WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if WAITING.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(PUSH_DELAY).await;
        WAITING.store(false, Ordering::Release);
        if let Err(e) = sync_some(&app, Which::Pending).await {
            tracing::warn!(error = %e, "push of local changes failed");
        }
    });
}

/// Synchronise maintenant ce compte (tous sans `id`) ; rend quand c'est fini.
pub async fn sync_now(app: &AppHandle, id: Option<String>) -> Result<()> {
    sync_some(app, id.map_or(Which::All, Which::One)).await
}

/// Synchro périodique de tous les comptes, tant que l'application tourne.
pub async fn run(app: AppHandle) {
    tokio::time::sleep(FIRST).await;
    loop {
        if let Err(e) = sync_now(&app, None).await {
            tracing::warn!(error = %e, "accounts sync failed");
        }
        tokio::time::sleep(PERIOD).await;
    }
}

/// Adresse saisie : `https://` ajouté si absent ; HTTPS exigé (HTTP seulement vers la machine locale).
pub(crate) fn normalize_url(input: &str) -> Result<String> {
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

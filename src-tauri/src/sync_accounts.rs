//! Comptes de synchronisation des contacts (#14, C2) et, ensuite, de l'agenda : un serveur CardDAV (mot de passe),
//! Google (CardDAV, OAuth), JMAP (identifiants du compte de courrier), Microsoft Graph (OAuth).
//!
//! Un compte de courrier peut prêter ses identifiants (JMAP, ou même mot de passe pour un serveur CardDAV du même
//! hébergeur) ; sinon le secret propre au compte est dans le trousseau du système (`sync-<id>`), jamais en base.

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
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
    /// Microsoft Graph (contacts d'Outlook.com et de Microsoft 365), autorisation OAuth.
    Graph,
}

impl Kind {
    /// Fournisseur et autorisations demandées, pour un compte autorisé par OAuth.
    fn oauth(self) -> Option<(OAuthProvider, &'static str)> {
        match self {
            Kind::Google => Some((OAuthProvider::Google, GOOGLE_SCOPE)),
            Kind::Graph => Some((OAuthProvider::Microsoft, GRAPH_SCOPE)),
            Kind::Dav | Kind::Jmap => None,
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
}

fn secret_id(id: &str) -> String {
    format!("sync-{id}")
}

const COLUMNS: &str =
    "id, kind, label, url, username, mail_account_id, last_sync_at, sync_error FROM sync_accounts";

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
        "INSERT INTO sync_accounts (id, kind, label, url, username, mail_account_id) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&a.id)
    .bind(a.kind)
    .bind(&a.label)
    .bind(&a.url)
    .bind(&a.username)
    .bind(&a.mail_account_id)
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

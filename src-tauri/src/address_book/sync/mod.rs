//! Synchronisation des carnets distants (#14, C2) : CardDAV (dont Google), JMAP Contacts, Microsoft Graph.
//!
//! Chaque synchro d'un compte : 1. aligne la liste des carnets sur celle du serveur ; 2. par carnet, rejoue d'abord
//! les changements faits sur cet appareil (fiches `dirty`, suppressions de `card_tombstones`), puis lit ceux du
//! serveur. Conflit (la fiche a changé des deux côtés) : le serveur l'emporte, comme chez Apple et Google.

pub mod carddav;
pub mod graph;
pub mod jmap;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use sqlx::{Acquire, Sqlite, SqlitePool};
use tauri::{AppHandle, Emitter, Manager};

use super::{json, store, vcard};
use crate::error::Result;
use crate::sync_accounts::{self, Kind, SyncAccount};
use crate::AppState;

/// Émis quand une synchro a pu changer des fiches : l'interface relit le carnet.
pub const CHANGED_EVENT: &str = "contacts:changed";
/// Synchro périodique de tous les comptes.
const PERIOD: Duration = Duration::from_secs(15 * 60);
/// Premier passage après le démarrage (laisse la synchro du courrier partir d'abord).
const FIRST: Duration = Duration::from_secs(20);

/// Carnet tel que le serveur le décrit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBook {
    /// Adresse de la collection (CardDAV), identifiant (JMAP, Graph).
    pub remote: String,
    pub name: Option<String>,
    pub read_only: bool,
}

/// Carnet local d'un compte.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LocalBook {
    pub id: i64,
    #[sqlx(rename = "remote_url")]
    pub remote: String,
    pub sync_token: Option<String>,
    pub read_only: bool,
}

/// Fiche à envoyer au serveur.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Dirty {
    pub id: i64,
    pub uid: String,
    pub href: Option<String>,
    pub etag: Option<String>,
    pub vcard: String,
}

/// Aligne les carnets locaux du compte sur ceux du serveur (ajout, nom, lecture seule, retrait).
pub async fn reconcile_books(
    db: &SqlitePool,
    account_id: &str,
    remote: &[RemoteBook],
) -> Result<Vec<LocalBook>> {
    let mut tx = db.begin().await?;
    let known: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, remote_url FROM address_books WHERE sync_account_id = ? AND remote_url IS NOT NULL",
    )
    .bind(account_id)
    .fetch_all(&mut *tx)
    .await?;
    let wanted: HashSet<&str> = remote.iter().map(|b| b.remote.as_str()).collect();
    for (id, url) in &known {
        if !wanted.contains(url.as_str()) {
            sqlx::query("DELETE FROM address_books WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    }
    for b in remote {
        let name = b.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        match known.iter().find(|(_, url)| url == &b.remote) {
            Some((id, _)) => {
                sqlx::query(
                    "UPDATE address_books SET name = ?1, read_only = ?2 \
                     WHERE id = ?3 AND (name IS NOT ?1 OR read_only != ?2)",
                )
                .bind(name)
                .bind(b.read_only)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO address_books (name, remote_url, sync_account_id, read_only) VALUES (?, ?, ?, ?)",
                )
                .bind(name)
                .bind(&b.remote)
                .bind(account_id)
                .bind(b.read_only)
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    let books = sqlx::query_as(
        "SELECT id, remote_url, sync_token, read_only FROM address_books \
         WHERE sync_account_id = ? AND remote_url IS NOT NULL ORDER BY id",
    )
    .bind(account_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(books)
}

pub async fn set_token(db: &SqlitePool, book_id: i64, token: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE address_books SET sync_token = ? WHERE id = ?")
        .bind(token)
        .bind(book_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Même jeton pour tous les carnets du compte (JMAP : un état pour toutes les fiches).
pub async fn set_account_token(db: &SqlitePool, account_id: &str, token: &str) -> Result<()> {
    sqlx::query("UPDATE address_books SET sync_token = ? WHERE sync_account_id = ?")
        .bind(token)
        .bind(account_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Le serveur refuse les écritures dans ce carnet : il passe en lecture seule, ses fiches reprennent la version du
/// serveur à la prochaine lecture.
pub async fn mark_read_only(db: &SqlitePool, book_id: i64) -> Result<()> {
    let mut tx = db.begin().await?;
    for q in [
        "UPDATE address_books SET read_only = 1 WHERE id = ?",
        "UPDATE cards SET dirty = 0, etag = NULL WHERE book_id = ?",
        "DELETE FROM card_tombstones WHERE book_id = ?",
    ] {
        sqlx::query(q).bind(book_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn dirty(db: &SqlitePool, book_id: i64) -> Result<Vec<Dirty>> {
    Ok(sqlx::query_as(
        "SELECT id, uid, href, etag, vcard FROM cards WHERE book_id = ? AND dirty = 1 ORDER BY id",
    )
    .bind(book_id)
    .fetch_all(db)
    .await?)
}

pub async fn tombstones(db: &SqlitePool, book_id: i64) -> Result<Vec<(String, Option<String>)>> {
    Ok(
        sqlx::query_as("SELECT href, etag FROM card_tombstones WHERE book_id = ?")
            .bind(book_id)
            .fetch_all(db)
            .await?,
    )
}

pub async fn forget_tombstone(db: &SqlitePool, book_id: i64, href: &str) -> Result<()> {
    sqlx::query("DELETE FROM card_tombstones WHERE book_id = ? AND href = ?")
        .bind(book_id)
        .bind(href)
        .execute(db)
        .await?;
    Ok(())
}

/// La fiche envoyée est sur le serveur. Modifiée entre-temps sur cet appareil, elle reste à envoyer.
pub async fn pushed(db: &SqlitePool, d: &Dirty, href: &str, etag: Option<&str>) -> Result<()> {
    sqlx::query(
        "UPDATE cards SET href = ?, etag = ?, dirty = CASE WHEN vcard = ? THEN 0 ELSE 1 END WHERE id = ?",
    )
    .bind(href)
    .bind(etag)
    .bind(&d.vcard)
    .bind(d.id)
    .execute(db)
    .await?;
    Ok(())
}

/// Conflit : la fiche a changé sur le serveur depuis la dernière lecture. Elle n'est plus envoyée ; la lecture qui
/// suit reprend la version du serveur (étiquette oubliée : elle diffère forcément).
pub async fn conflict(db: &SqlitePool, card_id: i64) -> Result<()> {
    sqlx::query("UPDATE cards SET dirty = 0, etag = NULL WHERE id = ?")
        .bind(card_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Étiquettes des fiches connues du carnet (adresse → étiquette).
pub async fn known(db: &SqlitePool, book_id: i64) -> Result<HashMap<String, Option<String>>> {
    Ok(sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT href, etag FROM cards WHERE book_id = ? AND href IS NOT NULL",
    )
    .bind(book_id)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

/// Enregistre la version du serveur d'une fiche. Rend `false` si la vCard est illisible (ignorée). Une fiche
/// modifiée sur cet appareil depuis l'envoi garde sa version (elle partira à la prochaine synchro). Les appelants
/// regroupent un lot de fiches dans une transaction.
pub async fn store_remote<'c>(
    conn: impl Acquire<'c, Database = Sqlite>,
    book_id: i64,
    href: &str,
    etag: Option<&str>,
    text: &str,
) -> Result<bool> {
    let Some(mut card) = vcard::parse_all(text, 1).pop() else {
        return Ok(false);
    };
    let uid = match card.uid().map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => u.to_string(),
        None => {
            // Pas d'UID (permis en vCard 3) : l'adresse de la ressource en tient lieu sur cet appareil.
            card.entries.push(
                calcard::vcard::VCardEntry::new(calcard::vcard::VCardProperty::Uid)
                    .with_value(href.to_string()),
            );
            href.to_string()
        }
    };
    let mut tx = conn.begin().await?;
    let existing: Option<(i64, bool, String)> = sqlx::query_as(
        "SELECT id, dirty, vcard FROM cards WHERE book_id = ?1 AND (href = ?2 OR uid = ?3) \
         ORDER BY href = ?2 DESC LIMIT 1",
    )
    .bind(book_id)
    .bind(href)
    .bind(&uid)
    .fetch_optional(&mut *tx)
    .await?;
    let id = match existing {
        Some((_, true, _)) => return Ok(true),
        // Inchangée (relecture complète) : rien à réécrire (photo, index, date de mise à jour).
        Some((id, false, stored)) if stored == card.to_string() => id,
        _ => store(&mut tx, book_id, existing.map(|(id, ..)| id), &card).await?,
    };
    sqlx::query("UPDATE cards SET href = ?, etag = ?, dirty = 0 WHERE id = ?")
        .bind(href)
        .bind(etag)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Fiches supprimées sur le serveur (celles modifiées depuis sur cet appareil restent, et y seront recréées).
pub async fn drop_remote<'c>(
    conn: impl Acquire<'c, Database = Sqlite>,
    book_id: i64,
    hrefs: &[String],
) -> Result<()> {
    if hrefs.is_empty() {
        return Ok(());
    }
    forget_remote(conn, book_id, hrefs, "IN").await
}

/// Relecture complète : les fiches du carnet que le serveur n'a plus (`present` : toutes celles qu'il a).
pub async fn drop_missing(db: &SqlitePool, book_id: i64, present: &[&str]) -> Result<()> {
    forget_remote(db, book_id, present, "NOT IN").await
}

async fn forget_remote<'c>(
    conn: impl Acquire<'c, Database = Sqlite>,
    book_id: i64,
    hrefs: &[impl serde::Serialize],
    op: &'static str,
) -> Result<()> {
    let mut tx = conn.begin().await?;
    let list = json(hrefs);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM cards WHERE book_id = ? AND dirty = 0 AND href {op} (SELECT value FROM json_each(?))"
    )))
    .bind(book_id)
    .bind(&list)
    .execute(&mut *tx)
    .await?;
    // Une fiche gardée parce que modifiée ici n'existe plus là-bas : elle y sera créée, pas mise à jour.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE cards SET href = NULL, etag = NULL WHERE book_id = ? AND href {op} (SELECT value FROM json_each(?))"
    )))
    .bind(book_id)
    .bind(&list)
    .execute(&mut *tx)
    .await?;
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

/// Synchronise un compte et note le résultat (heure ou erreur).
pub async fn sync_account(db: &SqlitePool, id: &str) -> Result<()> {
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    let account = sync_accounts::get(db, id).await?;
    let result = run_account(db, &account).await;
    sync_accounts::set_status(db, id, result.as_ref().err()).await?;
    result
}

async fn run_account(db: &SqlitePool, a: &SyncAccount) -> Result<()> {
    match a.kind {
        Kind::Dav | Kind::Google => carddav::sync(db, a, &sync_accounts::auth(db, a).await?).await,
        Kind::Jmap => jmap::sync(db, a).await,
        Kind::Graph => graph::sync(db, a, &sync_accounts::auth(db, a).await?).await,
    }
}

/// Comptes à synchroniser.
enum Which {
    One(String),
    All,
    /// Ceux qui ont des changements de cet appareil à envoyer.
    Pending,
}

async fn account_ids(db: &SqlitePool, which: Which) -> Result<Vec<String>> {
    let q = match which {
        Which::One(id) => return Ok(vec![id]),
        Which::All => "SELECT id FROM sync_accounts",
        Which::Pending => {
            "SELECT DISTINCT b.sync_account_id FROM address_books b WHERE b.sync_account_id IS NOT NULL AND \
             (EXISTS (SELECT 1 FROM cards c WHERE c.book_id = b.id AND c.dirty = 1) \
              OR EXISTS (SELECT 1 FROM card_tombstones t WHERE t.book_id = b.id))"
        }
    };
    Ok(sqlx::query_scalar(q).fetch_all(db).await?)
}

/// Synchronise ces comptes ; l'erreur de l'un n'arrête pas les autres (elle est notée sur le compte). Prévient
/// l'interface s'il y en avait.
async fn sync_some(app: &AppHandle, which: Which) -> Result<()> {
    let db = app.state::<AppState>().db.clone();
    let ids = account_ids(&db, which).await?;
    for id in &ids {
        if let Err(e) = sync_account(&db, id).await {
            tracing::warn!(account = %id, error = %e, "contacts sync failed");
        }
    }
    if !ids.is_empty() {
        let _ = app.emit(CHANGED_EVENT, ());
    }
    Ok(())
}

/// Délai qui regroupe les modifications rapprochées en un seul envoi.
const PUSH_DELAY: Duration = Duration::from_secs(2);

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
            tracing::warn!(error = %e, "contacts push failed");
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
            tracing::warn!(error = %e, "contacts sync failed");
        }
        tokio::time::sleep(PERIOD).await;
    }
}

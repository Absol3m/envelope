//! Daemon de synchronisation : une tâche tokio par compte.
//!
//! Tronc commun ici (démarrage, arrêt, reprise après erreur avec délai croissant, état affiché, règles et
//! notifications après chaque passe, rangement d'un message reçu) ; le dialogue avec le serveur a une boucle par
//! protocole : `imap` (UID, IDLE, CONDSTORE), les protocoles suivis par état (`state` : JMAP et son `Email/changes`, API
//! Gmail et son historique) et `graph` (changements par dossier). Chacune commence ses passes par la file des actions
//! faites hors ligne (`mail::pending`).

#[cfg(test)]
mod gmail_tests;
mod graph;
#[cfg(test)]
mod graph_tests;
mod imap;
mod jmap;
pub mod state;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use envelope_core::kinds::{Protocol, SyncStatus};
use envelope_core::role::FolderRole;
use serde::Serialize;
use sqlx::SqlitePool;
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;

use crate::error::{AppError, Result};
use crate::mail::remote::{Msg, Place, Remote};
use crate::mail::{account, ingest, rawstore};

/// Premier passage dans un dossier : les derniers messages seulement, l'historique vient ensuite par lots.
const INITIAL_WINDOW: i64 = 200;
/// Au-delà, un message n'est pas téléchargé à la synchro : on garde l'en-tête et le contenu vient à la demande
/// (`download_message`). Évite de charger un message de plusieurs centaines de Mio en mémoire à chaque synchro.
pub const OVERSIZE_BYTES: u32 = 50 * 1024 * 1024;
/// Lot de l'historique rapatrié (messages par requête) et durée maximale d'une série de lots avant de rendre la main à
/// la synchro courante (nouveaux messages, demandes manuelles).
const BACKFILL_BATCH: i64 = 100;
const BACKFILL_BUDGET: Duration = Duration::from_secs(15);
/// Comptes suivis par état (JMAP, API Gmail, Graph) : entre deux passes sans nouvelles du serveur, 60 s, ou une demande.
const POLL: Duration = Duration::from_secs(60);
const FULL_SYNC_EVERY: Duration = Duration::from_secs(10 * 60);
const MIN_BACKOFF_SECS: u64 = 5;
const MAX_BACKOFF_SECS: u64 = 300;

/// Où ranger ce que la synchro d'un compte reçoit : base, pièces jointes, messages bruts.
#[derive(Clone)]
struct Store {
    pool: SqlitePool,
    attachments_dir: PathBuf,
    raw_dir: PathBuf,
    account_id: String,
}

/// Tâche de synchro d'un compte : son rangement (`Store`, accessible directement : `ctx.pool`), l'application (état,
/// événements) et le signal des demandes manuelles.
#[derive(Clone)]
struct Ctx {
    store: Store,
    app: AppHandle,
    notify: Arc<Notify>,
}

impl std::ops::Deref for Ctx {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

struct Task {
    join: JoinHandle<()>,
    notify: Arc<Notify>,
}

pub struct SyncManager {
    pool: SqlitePool,
    app: AppHandle,
    attachments_dir: PathBuf,
    raw_dir: PathBuf,
    tasks: Mutex<HashMap<String, Task>>,
}

#[derive(Serialize, Clone, ts_rs::TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
struct SyncedPayload {
    account_id: String,
    new_messages: usize,
    /// Nouveaux messages non lus de la boîte de réception (de quoi notifier), plafonnés.
    fresh: Vec<FreshMail>,
    /// Nombre total de ces messages (au-delà du plafond de `fresh`).
    fresh_total: usize,
    /// Parmi eux, ceux de la catégorie « Prioritaires » (zone de focus : seuls ceux-là notifient).
    fresh_priority: usize,
}

/// Aperçu d'un nouveau message pour la notification. Contenu de l'expéditeur : non fiable, affiché en texte brut.
#[derive(Serialize, Clone, ts_rs::TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
struct FreshMail {
    from: String,
    subject: String,
    /// Catégorie « Prioritaires » (ni lettre d'information ni notification automatique).
    priority: bool,
    /// Conversation du message (non transmise à l'interface) : sert aux règles.
    #[serde(skip)]
    thread_id: i64,
}

/// Nombre maximal d'aperçus joints à un événement de synchro.
const MAX_FRESH: usize = 3;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct StatusEvent {
    account_id: String,
    status: SyncStatus,
    error: Option<String>,
}

impl SyncManager {
    pub fn new(
        pool: SqlitePool,
        app: AppHandle,
        attachments_dir: PathBuf,
        raw_dir: PathBuf,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            app,
            attachments_dir,
            raw_dir,
            tasks: Mutex::new(HashMap::new()),
        })
    }

    pub async fn start_all(self: &Arc<Self>) -> Result<()> {
        for a in account::list(&self.pool).await? {
            self.start(a.id);
        }
        Ok(())
    }

    /// Démarre (ou redémarre) la synchro d'un compte.
    pub fn start(self: &Arc<Self>, account_id: String) {
        self.stop(&account_id);
        let notify = Arc::new(Notify::new());
        let ctx = Ctx {
            store: Store {
                pool: self.pool.clone(),
                attachments_dir: self.attachments_dir.clone(),
                raw_dir: self.raw_dir.clone(),
                account_id: account_id.clone(),
            },
            app: self.app.clone(),
            notify: notify.clone(),
        };
        let join = tauri::async_runtime::spawn(run_account(ctx));
        self.tasks
            .lock()
            .unwrap()
            .insert(account_id, Task { join, notify });
    }

    pub fn stop(&self, account_id: &str) {
        if let Some(t) = self.tasks.lock().unwrap().remove(account_id) {
            t.join.abort();
        }
    }

    /// Demande une synchro complète immédiate (interrompt l'attente ou le délai de reprise en cours).
    pub fn trigger(&self, account_id: &str) {
        if let Some(t) = self.tasks.lock().unwrap().get(account_id) {
            t.notify.notify_one();
        }
    }
}

impl Ctx {
    /// Début d'une passe, quel que soit le protocole : état « en cours », puis actions faites hors ligne rejouées
    /// avant de relire le serveur.
    async fn begin_pass(&self) {
        self.set_status(SyncStatus::Syncing, None).await;
        crate::mail::pending::drain(&self.app, &self.pool, &self.account_id).await;
    }

    async fn set_status(&self, status: SyncStatus, error: Option<String>) {
        let _ =
            account::set_sync_state(&self.pool, &self.account_id, status, error.as_deref()).await;
        let _ = self.app.emit(
            "mail:status",
            StatusEvent {
                account_id: self.account_id.clone(),
                status,
                error,
            },
        );
    }

    /// Fin d'une passe : conversations recalculées, règles locales sur les nouveaux messages (ceux qu'une règle a
    /// traités ne sont pas notifiés), état « à jour » et événement pour l'interface.
    async fn finish_pass(
        &self,
        touched: &HashSet<i64>,
        mut fresh: Vec<FreshMail>,
        new_messages: usize,
    ) -> Result<()> {
        ingest::refresh_threads(&self.pool, touched).await?;
        if !fresh.is_empty() {
            let ids: Vec<i64> = fresh
                .iter()
                .map(|f| f.thread_id)
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            let state = self.app.state::<crate::AppState>();
            match crate::rules::apply(&self.pool, &state.actions, &self.account_id, &ids).await {
                Ok(handled) => fresh.retain(|f| !handled.contains(&f.thread_id)),
                Err(e) => tracing::warn!("rules: {e}"),
            }
            // Les prioritaires d'abord : ils doivent tenir dans les `MAX_FRESH` aperçus quand seuls eux notifient.
            fresh.sort_by_key(|f| !f.priority);
        }
        if new_messages > 0 {
            self.file_invites();
        }
        self.set_status(SyncStatus::Idle, None).await;
        // Application verrouillée : ni expéditeur ni objet dans l'événement (le nombre suffit à une notification).
        let locked = self
            .app
            .try_state::<crate::lock::Lock>()
            .is_none_or(|l| l.is_locked());
        let _ = self.app.emit(
            "mail:synced",
            SyncedPayload {
                account_id: self.account_id.clone(),
                new_messages,
                fresh_total: fresh.len(),
                fresh_priority: fresh.iter().filter(|f| f.priority).count(),
                fresh: if locked {
                    Vec::new()
                } else {
                    fresh.into_iter().take(MAX_FRESH).collect()
                },
            },
        );
        Ok(())
    }

    /// Invitations arrivées rangées dans l'agenda sans attendre leur lecture, comme le font Calendrier d'Apple ou
    /// Outlook ; une réponse reportée dans un agenda synchronisé part au serveur.
    /// (En tâche de fond : la fin de passe et ses notifications n'attendent pas.)
    fn file_invites(&self) {
        let (app, account_id) = (self.app.clone(), self.account_id.clone());
        tauri::async_runtime::spawn(async move {
            let state = app.state::<crate::AppState>();
            match crate::invite::file_new(&crate::invite::Store::of(&state), &account_id).await {
                Ok(0) => {}
                Ok(_) => {
                    let _ = app.emit(crate::calendar::sync::CHANGED_EVENT, ());
                    crate::sync_accounts::push_pending(&app);
                }
                Err(e) => tracing::warn!("invitations: {e}"),
            }
        });
    }

    /// Non lus de ces dossiers recalculés.
    async fn refresh_unread(&self, folders: &[FolderRec]) -> Result<()> {
        for f in folders {
            ingest::refresh_folder_unread(&self.pool, f.id).await?;
        }
        Ok(())
    }

    /// Fin d'une série de lots d'historique : conversations et non lus recalculés, avancement pour l'interface.
    async fn end_backfill(
        &self,
        touched: &HashSet<i64>,
        folders: &[FolderRec],
        more: bool,
    ) -> Result<()> {
        ingest::refresh_threads(&self.pool, touched).await?;
        self.refresh_unread(folders).await?;
        self.report_backfill(more).await
    }

    /// Avancement de l'historique rapatrié, pour l'interface (`more` : il en reste).
    async fn report_backfill(&self, more: bool) -> Result<()> {
        let (remaining, total): (i64, i64) = sqlx::query_as(
            "SELECT COALESCE(SUM(MAX(f.total_count - (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id), 0)), 0), \
                    COALESCE(SUM(f.total_count), 0) \
             FROM folders f WHERE f.account_id = ? AND COALESCE(f.role, '') <> ?",
        )
        .bind(&self.account_id)
        .bind(FolderRole::All)
        .fetch_one(&self.pool)
        .await?;
        let _ = self.app.emit(
            "mail:backfill",
            BackfillEvent {
                account_id: self.account_id.clone(),
                remaining: if more { remaining.max(1) } else { 0 },
                total,
            },
        );
        Ok(())
    }

    /// Une demande manuelle est-elle arrivée pendant le travail ? Elle reste due : la boucle la traitera.
    fn pending_request(&self) -> bool {
        use futures::FutureExt;
        let asked = self.notify.notified().now_or_never().is_some();
        if asked {
            self.notify.notify_one();
        }
        asked
    }

    /// Attente entre deux passes sans notification du serveur : `true` si une passe complète est demandée.
    async fn wait(&self, every: Duration) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(every) => false,
            _ = self.notify.notified() => true,
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct BackfillEvent {
    account_id: String,
    /// Messages du serveur pas encore rapatriés (0 : historique complet).
    remaining: i64,
    total: i64,
}

async fn run_account(ctx: Ctx) {
    let mut failures = 0u32; // passes interrompues depuis la dernière connexion réussie
    loop {
        let result = match account::get(&ctx.pool, &ctx.account_id).await {
            Ok(acct) => match acct.protocol {
                Protocol::Imap => imap::session_loop(&ctx, acct, &mut failures).await,
                Protocol::Jmap => jmap::session_loop(&ctx, acct, &mut failures).await,
                Protocol::Gmail => gmail_loop(&ctx, acct, &mut failures).await,
                Protocol::Graph => graph::session_loop(&ctx, acct, &mut failures).await,
            },
            Err(e) => Err(e),
        };
        match result {
            Err(AppError::NotFound(_)) => return, // compte supprimé
            Err(e) => {
                tracing::warn!(account = %ctx.account_id, "sync interrupted: {e}");
                ctx.set_status(SyncStatus::Error, Some(e.to_wire())).await; // codé : le front le traduit à l'affichage
            }
            Ok(()) => {}
        }
        let wait = crate::backoff::delay(MIN_BACKOFF_SECS, MAX_BACKOFF_SECS, failures);
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = ctx.notify.notified() => {}
        }
        failures = failures.saturating_add(1);
    }
}

/// Synchro par l'API Gmail : la synchro suivie par état (`state`), avec `users.history.list`.
async fn gmail_loop(ctx: &Ctx, acct: account::Account, failures: &mut u32) -> Result<()> {
    ctx.set_status(SyncStatus::Syncing, None).await;
    let cred = account::resolve_credential(&acct).await?;
    let client = crate::mail::gmail::Client::new(&acct, &cred)?;
    client.check().await?;
    state::run(&client, ctx, failures).await
}

/// Décode l'UTF-7 modifié des noms de dossiers IMAP (RFC 3501 §5.1.3) : `Envoy&AOk-s` → `Envoyés`.
/// (Données du serveur, donc non fiables : on s'appuie sur une bibliothèque dédiée.)
pub fn decode_mutf7(s: &str) -> String {
    utf7_imap::decode_utf7_imap(s.to_string())
}

/// Enregistre (ou met à jour) un dossier IMAP ; son nom affiché est le dernier segment décodé. Retourne son id.
pub(crate) async fn upsert_folder(
    pool: &SqlitePool,
    account_id: &str,
    path: &str,
    role: Option<FolderRole>,
    delimiter: Option<&str>,
) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO folders (account_id, path, name, role, delimiter) VALUES (?,?,?,?,?) \
         ON CONFLICT(account_id, path) DO UPDATE SET name = excluded.name, role = excluded.role, delimiter = excluded.delimiter \
         RETURNING id",
    )
    .bind(account_id)
    .bind(path)
    .bind(decode_mutf7(crate::mail::imap::leaf(path, delimiter)))
    .bind(role)
    .bind(delimiter)
    .fetch_one(pool)
    .await?)
}

/// Dossier synchronisé.
#[derive(Debug, sqlx::FromRow)]
struct FolderRec {
    id: i64,
    path: String,
    role: Option<FolderRole>,
    uid_validity: Option<i64>,
    remote_id: Option<String>,
}

/// Dossiers à synchroniser : tous sauf « Tous les messages » (Gmail), qui dupliquerait tout ; la boîte de réception
/// d'abord.
async fn synced_folders(ctx: &Store) -> Result<Vec<FolderRec>> {
    Ok(sqlx::query_as(
        "SELECT id, path, role, uid_validity, remote_id FROM folders WHERE account_id = ? AND COALESCE(role,'') <> ? \
         ORDER BY (role = ?) DESC, path",
    )
    .bind(&ctx.account_id)
    .bind(FolderRole::All)
    .bind(FolderRole::Inbox)
    .fetch_all(&ctx.pool)
    .await?)
}

/// Ce que la synchro retient d'un message qu'elle vient de ranger.
struct Stored {
    thread_id: i64,
    seen: bool,
    from: String,
    subject: String,
    /// Catégorie « Prioritaires » (zone de focus).
    priority: bool,
}

/// Message reçu du serveur, à ranger.
struct Incoming<'a> {
    uid: i64,
    remote_id: Option<&'a str>,
    /// Message entier, ou son en-tête seul si `oversize`.
    raw: &'a [u8],
    /// Date de réception selon le serveur (secondes Unix).
    received: Option<i64>,
    seen: bool,
    flagged: bool,
    size: Option<i64>,
    lazy_attachments: bool,
    oversize: bool,
}

/// Range un message reçu : le brut d'abord (source de vérité), puis l'index. `lazy_attachments` : voir
/// `ingest::StoreOpts`. `None` si le message est illisible.
async fn store_incoming(
    ctx: &Store,
    folder: &FolderRec,
    m: Incoming<'_>,
) -> Result<Option<Stored>> {
    let Some(parsed) = ingest::parse_with(m.raw, m.received, !m.lazy_attachments) else {
        tracing::warn!(folder = %folder.path, uid = m.uid, "unreadable message skipped");
        return Ok(None);
    };
    let from = parsed
        .from_name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| parsed.from_addr.clone());
    let subject = parsed.subject.clone();
    let priority = parsed.category == envelope_core::category::Category::Priority;
    // Un en-tête seul n'est pas un brut : pas de hachage (« '' » = rien à rapatrier), le contenu se télécharge à la demande.
    let raw_hash = if m.oversize {
        String::new()
    } else {
        rawstore::put(&ctx.raw_dir, m.raw).await?
    };
    let thread_id = ingest::store_with(
        &ctx.pool,
        &ctx.attachments_dir,
        ingest::MessageLoc {
            account_id: &ctx.account_id,
            folder_id: folder.id,
            uid: m.uid,
            size: m.size,
        },
        ingest::Flags {
            seen: m.seen,
            flagged: m.flagged,
        },
        parsed,
        ingest::StoreOpts {
            raw_hash: Some(&raw_hash),
            remote_id: m.remote_id,
            lazy_attachments: m.lazy_attachments,
            oversize: m.oversize,
        },
    )
    .await?;
    Ok(Some(Stored {
        thread_id,
        seen: m.seen,
        from,
        subject,
        priority,
    }))
}

/// Télécharge le contenu d'un message « volumineux » (en-tête seul jusque-là) : corps, pièces jointes, brut. Le message
/// est chargé une fois en mémoire, à la demande de l'utilisateur.
pub async fn download_message(
    pool: &SqlitePool,
    attachments_dir: &std::path::Path,
    raw_dir: &std::path::Path,
    message_id: i64,
) -> Result<()> {
    #[derive(sqlx::FromRow)]
    struct Oversized {
        account_id: String,
        thread_id: i64,
        path: String,
        folder_remote: Option<String>,
        uid: i64,
        remote_id: Option<String>,
    }
    let row: Option<Oversized> = sqlx::query_as(
        "SELECT m.account_id, m.thread_id, f.path, f.remote_id AS folder_remote, m.uid, m.remote_id \
         FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ? AND m.oversize = 1",
    )
    .bind(message_id)
    .fetch_optional(pool)
    .await?;
    let Some(Oversized {
        account_id,
        thread_id,
        path,
        folder_remote,
        uid,
        remote_id,
    }) = row
    else {
        return Ok(()); // déjà téléchargé
    };
    let place = Place {
        path,
        remote_id: folder_remote,
    };
    let msg = Msg { uid, remote_id };
    let mut remote = Remote::open(pool, &account_id).await?;
    let raw = remote
        .fetch_raw(&place, std::slice::from_ref(&msg))
        .await?
        .remove(&uid);
    remote.release();
    let found = match raw {
        Some(raw) => ingest::parse_with(&raw, None, false).map(|p| (p, raw)),
        None => None,
    };
    let Some((parsed, raw)) = found else {
        return Err(AppError::NotFound(msg!(
            "not_found.server_message",
            "message {uid} not found on the server",
            uid = uid
        )));
    };
    let hash = rawstore::put(raw_dir, &raw).await?;
    ingest::complete_oversize(pool, attachments_dir, message_id, parsed, &hash).await?;
    ingest::refresh_threads(pool, &HashSet::from([thread_id])).await
}

#[cfg(test)]
mod tests {
    use super::decode_mutf7;

    #[test]
    fn mutf7() {
        assert_eq!(decode_mutf7("INBOX"), "INBOX");
        assert_eq!(decode_mutf7("Envoy&AOk-s"), "Envoyés");
        assert_eq!(decode_mutf7("A &- B"), "A & B");
        assert_eq!(decode_mutf7("&2D3eAA-"), "\u{1F600}"); // paire de substitution UTF-16
    }
}

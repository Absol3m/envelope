//! Synchronisation IMAP d'un compte.
//!
//! Cycle : connexion → LIST des dossiers → passe complète (tous les dossiers) → IDLE sur INBOX.
//! À chaque réveil (nouveau message, timeout 10 min, ou `trigger`) on resynchronise INBOX ;
//! une passe complète est refaite si la dernière date de > 10 min ou sur demande manuelle.
//!
//! Par dossier : UIDVALIDITY (purge si changé) ; réconciliation flags/suppressions sur la fenêtre
//! locale ; fetch incrémental des UID > max local (fenêtre initiale : 200 derniers messages).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use async_imap::extensions::idle::IdleResponse;
use async_imap::types::{Fetch, Flag, NameAttribute};
use envelope_core::kinds::SyncStatus;
use envelope_core::role::FolderRole;
use futures::TryStreamExt;
use sqlx::{QueryBuilder, Sqlite};
use tokio::sync::Notify;

use super::{
    store_incoming, synced_folders, upsert_folder, Ctx, FolderRec, FreshMail, Incoming, Stored,
    BACKFILL_BATCH, BACKFILL_BUDGET, FULL_SYNC_EVERY, INITIAL_WINDOW, OVERSIZE_BYTES,
};
use crate::error::Result;
use crate::mail::account::Account;
use crate::mail::imap::{self, ImapSession};
use crate::mail::{account, ingest, rawstore, sentcopy};

const FETCH_FULL: &str = "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[])";
const FETCH_HEADER: &str = "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])";
/// Hors passe complète, nombre de messages récents par dossier dont on réaligne les drapeaux.
const RECONCILE_RECENT: i64 = 2000;
const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub(super) async fn session_loop(ctx: &Ctx, acct: Account, failures: &mut u32) -> Result<()> {
    ctx.set_status(SyncStatus::Syncing, None).await;
    let cred = account::resolve_credential(&acct).await?;
    // Session longue (IDLE), propre à la synchro : pas celle, courte et partagée, de `sessions`.
    let mut session = imap::connect(&acct, &cred).await?;
    *failures = 0; // connexion OK
    let caps = session.capabilities().await?;
    let idle_supported = caps.has_str("IDLE");
    let condstore = caps.has_str("CONDSTORE");

    let mut full = true;
    let mut last_full = Instant::now();
    let mut folders = Vec::new();
    loop {
        ctx.begin_pass().await;
        // Copies d'envoyés en attente : avant la synchro des dossiers, pour que la passe relise un serveur à jour.
        sentcopy::drain(
            &ctx.app,
            &ctx.pool,
            (&ctx.attachments_dir, &ctx.raw_dir),
            &acct,
            &mut session,
        )
        .await;
        // LIST + upsert des dossiers : seulement sur passe complète (un réveil IDLE ne change pas l'arbre).
        if full || folders.is_empty() {
            folders = sync_folder_list(&mut session, ctx).await?;
        }
        let mut touched = HashSet::new();
        let mut new_messages = 0;
        let mut fresh = Vec::new();
        for f in folders
            .iter()
            .filter(|f| full || f.role == Some(FolderRole::Inbox))
        {
            new_messages += sync_folder(
                &mut session,
                ctx,
                f,
                &mut touched,
                &mut fresh,
                full,
                condstore,
            )
            .await?;
        }
        if full {
            last_full = Instant::now();
        }
        ctx.finish_pass(&touched, fresh, new_messages).await?;

        // Historique : un ou plusieurs lots, puis on repasse par la synchro courante (pas d'attente).
        if backfill(&mut session, ctx, &folders).await? {
            full = ctx.pending_request() || last_full.elapsed() >= FULL_SYNC_EVERY;
            continue;
        }

        let inbox = folders
            .iter()
            .find(|f| f.role == Some(FolderRole::Inbox))
            .map(|f| f.path.clone())
            .unwrap_or_else(|| "INBOX".into());
        let forced;
        (session, forced) = if idle_supported {
            idle_wait(session, &inbox, &ctx.notify).await?
        } else {
            polling_wait(session, ctx).await?
        };
        full = forced || last_full.elapsed() >= FULL_SYNC_EVERY;
    }
}

/// Retourne `true` si une passe complète est nécessaire (timeout ou demande manuelle).
async fn idle_wait(
    mut session: ImapSession,
    inbox: &str,
    notify: &Notify,
) -> Result<(ImapSession, bool)> {
    session.select(inbox).await?;
    let mut handle = session.idle();
    handle.init().await?;
    let forced = {
        let (fut, stop) = handle.wait_with_timeout(IDLE_TIMEOUT);
        let mut fut = Box::pin(fut);
        tokio::select! {
            r = &mut fut => !matches!(r?, IdleResponse::NewData(_)),
            _ = notify.notified() => {
                drop(stop); // interrompt l'IDLE proprement
                let _ = fut.await;
                true
            }
        }
    };
    Ok((handle.done().await?, forced))
}

/// Serveurs sans IDLE : NOOP toutes les 60 s.
async fn polling_wait(mut session: ImapSession, ctx: &Ctx) -> Result<(ImapSession, bool)> {
    let forced = ctx.wait(Duration::from_secs(60)).await;
    session.noop().await?;
    Ok((session, forced))
}

/// Etat d'un dossier tel que le serveur l'annonce à la sélection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
struct Marks {
    uid_validity: Option<i64>,
    uid_next: Option<i64>,
    highest_modseq: Option<i64>,
    #[sqlx(rename = "count")]
    exists: i64,
}

/// Etat du dossier à sa dernière réconciliation **complète** des drapeaux (et quand elle a eu lieu).
#[derive(Debug, sqlx::FromRow)]
struct Reconciled {
    #[sqlx(flatten)]
    marks: Marks,
    done_at: Option<i64>,
}

/// Lecture de l'état de dernière réconciliation complète d'un dossier (`count` : -1 = jamais).
const RECONCILED_SQL: &str =
    "SELECT uid_validity, reconciled_uid_next AS uid_next, reconciled_modseq AS highest_modseq, \
     COALESCE(reconciled_count, -1) AS count, reconciled_at AS done_at FROM folders WHERE id = ?";

/// Même inchangé, un dossier est réconcilié au moins une fois par jour : filet contre un serveur qui tiendrait mal
/// ses compteurs (proxy, bogue), au prix d'une lecture des drapeaux par dossier et par jour.
const RECONCILE_MAX_AGE_SECS: i64 = 24 * 3600;

impl Marks {
    /// Le dossier est identique à celui de la dernière réconciliation complète : même `UIDVALIDITY`, même `UIDNEXT`
    /// (aucune arrivée), même nombre de messages (aucune suppression) et même `HIGHESTMODSEQ` (CONDSTORE : aucun
    /// changement de drapeau), et celle-ci date de moins d'un jour. Sans `HIGHESTMODSEQ` (serveur sans CONDSTORE) on
    /// ne peut rien affirmer : jamais « inchangé ».
    fn unchanged_since(self, saved: &Reconciled, now: i64) -> bool {
        self.highest_modseq.is_some()
            && self.uid_validity.is_some()
            && self.uid_next.is_some()
            && self == saved.marks
            && saved
                .done_at
                .is_some_and(|t| (0..RECONCILE_MAX_AGE_SECS).contains(&(now - t)))
    }
}

async fn sync_folder_list(session: &mut ImapSession, ctx: &Ctx) -> Result<Vec<FolderRec>> {
    let names: Vec<_> = session
        .list(Some(""), Some("*"))
        .await?
        .try_collect()
        .await?;
    let mut paths = Vec::new();
    for n in &names {
        if n.attributes()
            .iter()
            .any(|a| matches!(a, NameAttribute::NoSelect))
        {
            continue; // conteneur de hiérarchie (ex. « [Gmail] »)
        }
        let path = n.name().to_string();
        let role = imap::folder_role(&path, n.delimiter(), n.attributes());
        upsert_folder(&ctx.pool, &ctx.account_id, &path, role, n.delimiter()).await?;
        paths.push(path);
    }
    if !paths.is_empty() {
        // Dossiers supprimés côté serveur (les messages partent en cascade) : on relève avant les conversations
        // qui en perdent, pour recalculer leurs agrégats (compteurs, résumé de la liste) une fois les messages partis.
        let gone = |mut qb: QueryBuilder<Sqlite>| {
            qb.push_bind(&ctx.account_id).push(" AND path NOT IN (");
            let mut sep = qb.separated(", ");
            for p in &paths {
                sep.push_bind(p);
            }
            qb.push(")");
            qb
        };
        let threads: HashSet<i64> = gone(QueryBuilder::new(
            "SELECT DISTINCT thread_id FROM messages WHERE thread_id IS NOT NULL AND folder_id IN \
             (SELECT id FROM folders WHERE account_id = ",
        ))
        .push(")")
        .build_query_scalar::<i64>()
        .fetch_all(&ctx.pool)
        .await?
        .into_iter()
        .collect();
        gone(QueryBuilder::new("DELETE FROM folders WHERE account_id = "))
            .build()
            .execute(&ctx.pool)
            .await?;
        ingest::refresh_threads(&ctx.pool, &threads).await?;
    }
    synced_folders(ctx).await
}

/// Synchronise un dossier ; retourne le nombre de nouveaux messages.
/// Lignes provisoires de « Envoyés » (voir `sentcopy`) : seul ce dossier peut en contenir, inutile d'écrire ailleurs.
async fn sweep_provisional(ctx: &Ctx, f: &FolderRec, touched: &mut HashSet<i64>) -> Result<()> {
    if f.role == Some(FolderRole::Sent) {
        touched.extend(sentcopy::sweep(&ctx.pool, f.id).await?);
    }
    Ok(())
}

async fn sync_folder(
    session: &mut ImapSession,
    ctx: &Ctx,
    f: &FolderRec,
    touched: &mut HashSet<i64>,
    fresh: &mut Vec<FreshMail>,
    full: bool,
    condstore: bool,
) -> Result<usize> {
    // Etat à la dernière réconciliation complète, lu avant toute mise à jour de ce dossier.
    let saved: Reconciled = sqlx::query_as(RECONCILED_SQL)
        .bind(f.id)
        .fetch_one(&ctx.pool)
        .await?;
    // CONDSTORE activé à la sélection (certains serveurs ne donnent HIGHESTMODSEQ qu'ainsi) quand il est annoncé.
    let mbox = if condstore {
        session.select_condstore(&f.path).await?
    } else {
        session.select(&f.path).await?
    };
    let uid_validity = mbox.uid_validity.map(i64::from);
    let uid_next = mbox.uid_next.map(i64::from);

    if f.uid_validity.is_some() && f.uid_validity != uid_validity {
        tracing::info!(folder = %f.path, "UIDVALIDITY changed: clearing the local cache");
        let tids: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT thread_id FROM messages WHERE folder_id = ? AND thread_id IS NOT NULL",
        )
        .bind(f.id)
        .fetch_all(&ctx.pool)
        .await?;
        touched.extend(tids);
        sqlx::query("DELETE FROM messages WHERE folder_id = ?")
            .bind(f.id)
            .execute(&ctx.pool)
            .await?;
        // Les UID ont changé : l'historique est à rapatrier depuis le début.
        sqlx::query("UPDATE folders SET backfill_next = NULL WHERE id = ?")
            .bind(f.id)
            .execute(&ctx.pool)
            .await?;
    }
    let marks = Marks {
        uid_validity,
        uid_next,
        highest_modseq: mbox.highest_modseq.map(|m| m as i64),
        exists: mbox.exists as i64,
    };
    sqlx::query("UPDATE folders SET uid_validity = ?, uid_next = ?, highest_modseq = ?, total_count = ? WHERE id = ?")
        .bind(marks.uid_validity)
        .bind(marks.uid_next)
        .bind(marks.highest_modseq)
        .bind(marks.exists)
        .bind(f.id)
        .execute(&ctx.pool)
        .await?;

    // Rien n'a bougé depuis la dernière réconciliation complète : ni arrivée, ni suppression, ni changement de
    // drapeau. Pas de requête, pas de relecture des drapeaux, rien à récupérer.
    let now = chrono::Utc::now().timestamp();
    if marks.unchanged_since(&saved, now) {
        tracing::debug!(folder = %f.path, "folder unchanged: nothing to do");
        sweep_provisional(ctx, f, touched).await?;
        return Ok(0);
    }
    reconcile(session, ctx, f.id, touched, full).await?;

    // Nouveaux messages.
    let last_uid: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(uid), 0) FROM messages WHERE folder_id = ?")
            .bind(f.id)
            .fetch_one(&ctx.pool)
            .await?;
    let start = if last_uid > 0 {
        last_uid + 1
    } else {
        uid_next.map(|n| (n - INITIAL_WINDOW).max(1)).unwrap_or(1)
    };
    let mut count = 0;
    if uid_next.map_or(mbox.exists > 0, |n| start < n) {
        for stored in
            fetch_ingest(session, ctx, f, &format!("{start}:*"), Some(start), false).await?
        {
            // Notifier seulement l'arrivée d'un nouveau message dans la boîte de réception : pas la
            // première synchro (last_uid = 0), qui rapatrie l'historique.
            if last_uid > 0 && f.role == Some(FolderRole::Inbox) && !stored.seen {
                fresh.push(FreshMail {
                    from: stored.from,
                    subject: stored.subject,
                    priority: stored.priority,
                    thread_id: stored.thread_id,
                });
            }
            touched.insert(stored.thread_id);
            count += 1;
        }
    }

    // Lignes provisoires de « Envoyés » dont la copie est déposée : la vraie vient d'être rapatriée.
    sweep_provisional(ctx, f, touched).await?;
    ingest::refresh_folder_unread(&ctx.pool, f.id).await?;
    // État « entièrement réconcilié » : seulement après une passe COMPLÈTE menée à bien. Une passe partielle ne relit
    // que les messages récents : l'enregistrer ferait croire que l'historique est à jour.
    if full {
        sqlx::query("UPDATE folders SET reconciled_uid_next = ?, reconciled_modseq = ?, reconciled_count = ?, reconciled_at = ? WHERE id = ?")
            .bind(marks.uid_next)
            .bind(marks.highest_modseq)
            .bind(marks.exists)
            .bind(now)
            .bind(f.id)
            .execute(&ctx.pool)
            .await?;
    }
    Ok(count)
}

/// UID du lot `set` plus gros que `limit` octets, par une recherche serveur (réponse minuscule, aucun corps).
async fn oversize_uids(session: &mut ImapSession, set: &str, limit: u32) -> Result<Vec<i64>> {
    let mut big: Vec<i64> = session
        .uid_search(format!("UID {set} LARGER {limit}"))
        .await?
        .into_iter()
        .map(i64::from)
        .collect();
    big.sort_unstable();
    Ok(big)
}

/// Récupère et range les messages de `set` : en entier, sauf ceux de plus de `OVERSIZE_BYTES` dont on ne prend que
/// l'en-tête. Cas courant (aucun volumineux) : une recherche légère puis le même fetch qu'avant. Les corps arrivent
/// en flux, un message à la fois en mémoire. `min_uid` : « n:* » renvoie toujours le dernier message, même plus ancien.
async fn fetch_ingest(
    session: &mut ImapSession,
    ctx: &Ctx,
    f: &FolderRec,
    set: &str,
    min_uid: Option<i64>,
    lazy_attachments: bool,
) -> Result<Vec<Stored>> {
    let big = oversize_uids(session, set, OVERSIZE_BYTES).await?;
    let mut jobs = vec![(set.to_string(), FETCH_FULL, false)];
    if !big.is_empty() {
        let small: Vec<i64> = session
            .uid_search(format!("UID {set} NOT LARGER {OVERSIZE_BYTES}"))
            .await?
            .into_iter()
            .map(i64::from)
            .collect();
        jobs = vec![
            (imap::uid_set(&small), FETCH_FULL, false),
            (imap::uid_set(&big), FETCH_HEADER, true),
        ];
        jobs.retain(|(s, ..)| !s.is_empty());
    }
    let mut stored = Vec::new();
    for (uids, query, oversize) in jobs {
        let mut stream = session.uid_fetch(uids, query).await?;
        while let Some(item) = stream.try_next().await? {
            if min_uid.is_some_and(|m| !item.uid.is_some_and(|u| i64::from(u) >= m)) {
                continue;
            }
            if let Some(s) = ingest_item(ctx, f, &item, lazy_attachments, oversize).await? {
                stored.push(s);
            }
        }
    }
    Ok(stored)
}

/// Range un message récupéré (`UID FETCH`) : en entier, ou son en-tête seul s'il est volumineux (voir `fetch_ingest`).
/// `None` si l'élément n'a ni UID ni contenu, ou si le message est illisible.
async fn ingest_item(
    ctx: &Ctx,
    f: &FolderRec,
    item: &Fetch,
    lazy_attachments: bool,
    oversize: bool,
) -> Result<Option<Stored>> {
    let (Some(uid), Some(raw)) = (
        item.uid.map(i64::from),
        if oversize { item.header() } else { item.body() },
    ) else {
        return Ok(None);
    };
    store_incoming(
        ctx,
        f,
        Incoming {
            uid,
            remote_id: None,
            raw,
            received: item.internal_date().map(|d| d.timestamp()),
            seen: item.flags().any(|fl| matches!(fl, Flag::Seen)),
            flagged: item.flags().any(|fl| matches!(fl, Flag::Flagged)),
            size: item.size.map(i64::from),
            lazy_attachments,
            oversize,
        },
    )
    .await
}

/// Rapatrie l'historique : d'abord les messages sans brut (d'avant le magasin), puis les lots de
/// plus en plus anciens de chaque dossier. Au moins un lot par appel, au plus `BACKFILL_BUDGET`.
/// Retourne `true` s'il reste du travail.
async fn backfill(session: &mut ImapSession, ctx: &Ctx, folders: &[FolderRec]) -> Result<bool> {
    let started = Instant::now();
    let mut touched = HashSet::new();
    let mut ran = false;
    let more = loop {
        let more = rehydrate(session, ctx, folders).await?
            || backfill_batch(session, ctx, folders, &mut touched).await?;
        ran |= more;
        if !more || started.elapsed() >= BACKFILL_BUDGET {
            break more;
        }
        // Une demande manuelle ou un réveil : on la rend à la boucle principale, qui la traitera.
        if ctx.pending_request() {
            break true;
        }
    };
    if !ran {
        return Ok(false); // rien à rapatrier (cas courant) : ni requête ni événement
    }
    if !touched.is_empty() {
        ingest::refresh_threads(&ctx.pool, &touched).await?;
    }
    ctx.report_backfill(more).await?;
    Ok(more)
}

/// Récupère le message brut des messages qui n'en ont pas (synchronisés avant le magasin brut) et
/// relit leurs en-têtes de désabonnement. Un lot par appel ; `true` s'il a travaillé.
async fn rehydrate(session: &mut ImapSession, ctx: &Ctx, folders: &[FolderRec]) -> Result<bool> {
    let Some(folder_id) = sqlx::query_scalar::<_, i64>(
        "SELECT folder_id FROM messages WHERE account_id = ? AND raw_hash IS NULL LIMIT 1",
    )
    .bind(&ctx.account_id)
    .fetch_optional(&ctx.pool)
    .await?
    else {
        return Ok(false);
    };
    let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT uid, size FROM messages WHERE folder_id = ? AND raw_hash IS NULL ORDER BY uid DESC LIMIT ?",
    )
    .bind(folder_id)
    .bind(BACKFILL_BATCH)
    .fetch_all(&ctx.pool)
    .await?;
    let uids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    // Les messages volumineux ne sont pas rapatriés ici : ils sont marqués « sans brut » plus bas, comme les absents.
    let fetchable: Vec<i64> = rows
        .iter()
        .filter(|r| !r.1.is_some_and(|s| s > i64::from(OVERSIZE_BYTES)))
        .map(|r| r.0)
        .collect();
    let Some(folder) = folders.iter().find(|f| f.id == folder_id) else {
        // Dossier non synchronisé : rien à récupérer, on ne réessaie pas.
        sqlx::query("UPDATE messages SET raw_hash = '' WHERE folder_id = ? AND raw_hash IS NULL")
            .bind(folder_id)
            .execute(&ctx.pool)
            .await?;
        return Ok(true);
    };
    session.select(&folder.path).await?;
    let mut stream = session
        .uid_fetch(imap::uid_set(&fetchable), "(UID BODY.PEEK[])")
        .await?;
    while let Some(item) = stream.try_next().await? {
        let (Some(uid), Some(raw)) = (item.uid, item.body()) else {
            continue;
        };
        let hash = rawstore::put(&ctx.raw_dir, raw).await?;
        let unsub = ingest::parse(raw, None).and_then(|m| m.unsubscribe);
        sqlx::query(
            "UPDATE messages SET raw_hash = ?, unsub_url = ?, unsub_mailto = ?, unsub_one_click = ? \
             WHERE folder_id = ? AND uid = ?",
        )
        .bind(hash)
        .bind(unsub.as_ref().and_then(|u| u.url.as_deref()))
        .bind(unsub.as_ref().and_then(|u| u.mailto.as_deref()))
        .bind(unsub.as_ref().is_some_and(|u| u.one_click))
        .bind(folder_id)
        .bind(i64::from(uid))
        .execute(&ctx.pool)
        .await?;
    }
    drop(stream);
    // Absents du serveur (supprimés depuis) : on ne les redemande pas.
    sqlx::query("UPDATE messages SET raw_hash = '' WHERE folder_id = ? AND raw_hash IS NULL AND uid IN (SELECT value FROM json_each(?))")
        .bind(folder_id)
        .bind(serde_json::to_string(&uids)?)
        .execute(&ctx.pool)
        .await?;
    Ok(true)
}

/// Un lot de l'historique du premier dossier incomplet. `true` s'il y a eu (ou s'il reste) du travail.
async fn backfill_batch(
    session: &mut ImapSession,
    ctx: &Ctx,
    folders: &[FolderRec],
    touched: &mut HashSet<i64>,
) -> Result<bool> {
    for f in folders {
        let stored: Option<i64> =
            sqlx::query_scalar("SELECT backfill_next FROM folders WHERE id = ?")
                .bind(f.id)
                .fetch_one(&ctx.pool)
                .await?;
        let cursor = match stored {
            Some(c) => c,
            None => {
                let min: Option<i64> = sqlx::query_scalar(concat!(
                    "SELECT MIN(uid) FROM messages WHERE folder_id = ? AND ",
                    server_row!()
                ))
                .bind(f.id)
                .fetch_one(&ctx.pool)
                .await?;
                match min {
                    Some(m) => m,
                    None => continue, // dossier vide en local : rien avant
                }
            }
        };
        if cursor <= 1 {
            continue;
        }
        let lo = (cursor - BACKFILL_BATCH).max(1);
        session.select(&f.path).await?;
        for stored in
            fetch_ingest(session, ctx, f, &format!("{lo}:{}", cursor - 1), None, true).await?
        {
            touched.insert(stored.thread_id);
        }
        sqlx::query("UPDATE folders SET backfill_next = ? WHERE id = ?")
            .bind(lo)
            .bind(f.id)
            .execute(&ctx.pool)
            .await?;
        ingest::refresh_folder_unread(&ctx.pool, f.id).await?;
        return Ok(true);
    }
    Ok(false)
}

/// Aligne flags (lu/suivi) et suppressions sur la fenêtre de messages déjà en cache.
async fn reconcile(
    session: &mut ImapSession,
    ctx: &Ctx,
    folder_id: i64,
    touched: &mut HashSet<i64>,
    full: bool,
) -> Result<()> {
    let min_uid: Option<i64> = sqlx::query_scalar(concat!(
        "SELECT MIN(uid) FROM messages WHERE folder_id = ? AND ",
        server_row!()
    ))
    .bind(folder_id)
    .fetch_one(&ctx.pool)
    .await?;
    let Some(min_uid) = min_uid else {
        return Ok(());
    };
    // Hors passe complète, on ne réaligne que les messages récents : avec l'historique rapatrié,
    // relire les drapeaux de dizaines de milliers de messages à chaque réveil serait du gâchis.
    let min_uid = if full {
        min_uid
    } else {
        sqlx::query_scalar::<_, i64>(concat!(
            "SELECT uid FROM messages WHERE folder_id = ? AND ",
            server_row!(),
            " ORDER BY uid DESC LIMIT 1 OFFSET ?"
        ))
        .bind(folder_id)
        .bind(RECONCILE_RECENT)
        .fetch_optional(&ctx.pool)
        .await?
        .unwrap_or(min_uid)
    };

    let mut server: HashMap<i64, (bool, bool)> = HashMap::new();
    {
        let mut stream = session
            .uid_fetch(format!("{min_uid}:*"), "(UID FLAGS)")
            .await?;
        while let Some(item) = stream.try_next().await? {
            if let Some(uid) = item.uid {
                server.insert(
                    uid as i64,
                    (
                        item.flags().any(|f| matches!(f, Flag::Seen)),
                        item.flags().any(|f| matches!(f, Flag::Flagged)),
                    ),
                );
            }
        }
    }
    let local: Vec<(i64, i64, bool, bool, Option<i64>)> = sqlx::query_as(
        "SELECT id, uid, is_read, is_starred, thread_id FROM messages WHERE folder_id = ? AND uid >= ?",
    )
    .bind(folder_id)
    .bind(min_uid)
    .fetch_all(&ctx.pool)
    .await?;
    let mut tx = ctx.pool.begin().await?;
    for (id, uid, read, starred, thread) in local {
        match server.get(&uid) {
            None => {
                sqlx::query("DELETE FROM messages WHERE id = ?")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                touched.extend(thread);
            }
            Some(&(r, s)) if r != read || s != starred => {
                sqlx::query("UPDATE messages SET is_read = ?, is_starred = ? WHERE id = ?")
                    .bind(r)
                    .bind(s)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                touched.extend(thread);
            }
            _ => {}
        }
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        oversize_uids, Marks, Reconciled, FETCH_HEADER, RECONCILED_SQL, RECONCILE_MAX_AGE_SECS,
    };
    use crate::mail::imap;
    use futures::TryStreamExt;

    const NOW: i64 = 1_000_000;
    fn marks() -> Marks {
        Marks {
            uid_validity: Some(7),
            uid_next: Some(101),
            highest_modseq: Some(900),
            exists: 40,
        }
    }
    fn saved(done_at: Option<i64>) -> Reconciled {
        Reconciled {
            marks: marks(),
            done_at,
        }
    }

    #[test]
    fn inchange_seulement_si_tout_est_identique_et_recent() {
        assert!(marks().unchanged_since(&saved(Some(NOW - 60)), NOW));
        // Un champ diffère : drapeau (MODSEQ), arrivée (UIDNEXT), suppression (nombre), dossier recréé (UIDVALIDITY).
        for changed in [
            Marks {
                highest_modseq: Some(901),
                ..marks()
            },
            Marks {
                uid_next: Some(102),
                ..marks()
            },
            Marks {
                exists: 39,
                ..marks()
            },
            Marks {
                uid_validity: Some(8),
                ..marks()
            },
        ] {
            assert!(
                !changed.unchanged_since(&saved(Some(NOW - 60)), NOW),
                "{changed:?}"
            );
        }
    }

    #[test]
    fn jamais_inchange_sans_condstore_sans_reconciliation_ou_si_trop_ancienne() {
        // Le serveur ne donne pas HIGHESTMODSEQ : on ne peut rien affirmer sur les drapeaux.
        let no_modseq = Marks {
            highest_modseq: None,
            ..marks()
        };
        let same = Reconciled {
            marks: no_modseq,
            done_at: Some(NOW),
        };
        assert!(!no_modseq.unchanged_since(&same, NOW));
        // Jamais réconcilié (enregistrement NULL) : on réconcilie.
        assert!(!marks().unchanged_since(&saved(None), NOW));
        // Réconciliation de plus d'un jour : forcée, même si tout est identique (filet de sécurité).
        assert!(!marks().unchanged_since(&saved(Some(NOW - RECONCILE_MAX_AGE_SECS)), NOW));
        assert!(marks().unchanged_since(&saved(Some(NOW - RECONCILE_MAX_AGE_SECS + 1)), NOW));
        // Horloge qui recule : pas de confiance aveugle.
        assert!(!marks().unchanged_since(&saved(Some(NOW + 10)), NOW));
    }

    #[tokio::test]
    async fn etat_de_reconciliation_relu_depuis_la_base() {
        let pool = crate::db::init_memory().await.unwrap();
        sqlx::query("INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('a','me@x.fr','a','i','s')").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO folders (id, account_id, path, name, uid_validity) VALUES (900,'a','INBOX','INBOX',7)").execute(&pool).await.unwrap();
        // Jamais réconcilié : rien ne doit pouvoir passer pour « inchangé ».
        let never: Reconciled = sqlx::query_as(RECONCILED_SQL)
            .bind(900)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((never.marks.exists, never.done_at), (-1, None));
        assert!(!marks().unchanged_since(&never, NOW));
        // Après une réconciliation complète enregistrée.
        sqlx::query("UPDATE folders SET reconciled_uid_next = 101, reconciled_modseq = 900, reconciled_count = 40, reconciled_at = ? WHERE id = 900").bind(NOW - 5).execute(&pool).await.unwrap();
        let done: Reconciled = sqlx::query_as(RECONCILED_SQL)
            .bind(900)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(done.marks, marks());
        assert!(marks().unchanged_since(&done, NOW));
    }

    /// Dialogue IMAP réel (Dovecot, quota de 40 Ko) : le tri par taille annoncée, puis l'en-tête seul d'un message
    /// « volumineux » (`BODY.PEEK[HEADER]`). Lancer : `scripts/imap-test-server.sh start` puis
    /// `ENVELOPE_TEST_IMAP=127.0.0.1:3143 cargo test -p envelope tri_par_taille -- --ignored`.
    #[tokio::test]
    #[ignore = "demande un serveur IMAP : ENVELOPE_TEST_IMAP=hôte:port (scripts/imap-test-server.sh)"]
    async fn tri_par_taille_et_en_tete_seul_sur_serveur_reel() {
        let mut session = imap::test_session().await;
        let head = "From: a@x.fr\r\nTo: b@x.fr\r\nSubject: Test\r\nMessage-ID: <t@x>\r\n\r\n";
        for body in ["court".to_string(), "x".repeat(20_000)] {
            session
                .append("INBOX", None, None, format!("{head}{body}").as_bytes())
                .await
                .unwrap();
        }
        session.select("INBOX").await.unwrap();
        let big = oversize_uids(&mut session, "1:*", 10_000).await.unwrap();
        assert_eq!(big, vec![2]);
        let mut stream = session
            .uid_fetch(imap::uid_set(&big), FETCH_HEADER)
            .await
            .unwrap();
        let item = stream.try_next().await.unwrap().unwrap();
        assert!(item.body().is_none(), "le corps n'est pas téléchargé");
        let header = item.header().expect("en-tête");
        assert!(header.len() < 200 && header.starts_with(b"From: a@x.fr"));
        assert_eq!(item.size, Some(u32::try_from(head.len() + 20_000).unwrap()));
    }
}

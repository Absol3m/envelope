//! Synchronisation des comptes suivis par état (JMAP, API Gmail) : le serveur donne un état de la boîte aux lettres et,
//! à partir de lui, la liste des messages créés, modifiés et détruits (`Email/changes`, `users.history.list`).
//!
//! Boîtes (boîtes JMAP, libellés Gmail) : relues à chaque passe, reconnues par leur identifiant (un renommage ne change
//! pas le dossier). Messages : la première fois, les `INITIAL_WINDOW` plus récents de chaque boîte, puis l'historique par
//! lots ; ensuite les changements depuis l'état gardé (`sync_state`). Un message dans plusieurs boîtes (un message Gmail
//! à plusieurs libellés) a une ligne par boîte (même `remote_id`) ; son brut n'est téléchargé qu'une fois.
//! Ce qui diffère d'un protocole à l'autre passe par `Source`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use envelope_core::role::FolderRole;
use sqlx::SqlitePool;

use super::{
    store_incoming, synced_folders, Ctx, FolderRec, FreshMail, Incoming, Store, BACKFILL_BATCH,
    BACKFILL_BUDGET, INITIAL_WINDOW, OVERSIZE_BYTES, POLL,
};
use crate::error::Result;
use crate::mail::{ingest, rawstore};

/// Séparateur des niveaux dans le chemin d'un dossier (JMAP, Graph : noms échappés ; Gmail : celui des libellés
/// imbriqués).
pub use crate::mail::jmap::DELIMITER;

/// Boîte du serveur, telle que la synchro la range.
#[derive(Debug, Clone)]
pub struct RemoteBox {
    pub id: String,
    /// Chemin complet (niveaux séparés par `DELIMITER`), unique dans le compte.
    pub path: String,
    /// Nom affiché (dernier niveau).
    pub name: String,
    pub role: Option<FolderRole>,
    /// Messages de la boîte selon le serveur (avancement de l'historique).
    pub total: i64,
}

/// Ce que la synchro lit d'un message.
#[derive(Debug, Clone)]
pub struct Meta {
    pub id: String,
    /// Boîtes où se trouve le message.
    pub mailboxes: Vec<String>,
    pub seen: bool,
    pub flagged: bool,
    pub size: i64,
    /// Date de réception selon le serveur (secondes Unix).
    pub received: Option<i64>,
    /// Désignation du contenu à télécharger, si elle diffère de l'identifiant (JMAP : `blobId`).
    pub blob: Option<String>,
}

/// Changements depuis un état.
#[derive(Debug, Default)]
pub struct Changes {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub destroyed: Vec<String>,
    pub new_state: String,
    /// Il en reste au-delà de `new_state`.
    pub more: bool,
}

/// Page de la liste d'une boîte, du plus récent au plus ancien.
#[derive(Debug, Default)]
pub struct Page {
    pub ids: Vec<String>,
    /// Page suivante, quand le serveur la désigne lui-même (Gmail : `pageToken`) plutôt que par position.
    pub token: Option<String>,
    /// Plus rien après cette page.
    pub done: bool,
}

/// Téléchargement du contenu d'un message (tout protocole hors IMAP).
pub trait Fetch {
    /// Message brut ; `None` s'il est trop gros pour être gardé en mémoire (taille inconnue d'avance : Graph) : l'en-tête
    /// seul est alors rangé à la place.
    async fn raw(&self, meta: &Meta) -> Result<Option<Vec<u8>>>;
    /// En-tête seul d'un message volumineux (le contenu vient à la demande : `download_message`).
    async fn header(&self, id: &str) -> Result<Vec<u8>>;
}

/// Ce qu'un protocole suivi par état donne à la synchro.
pub trait Source: Fetch {
    async fn boxes(&self) -> Result<Vec<RemoteBox>>;
    /// État courant (point de départ des changements).
    async fn state(&self) -> Result<String>;
    /// Messages d'une boîte, du plus récent au plus ancien, à partir de `position` (ou de la page `token`).
    async fn page(
        &self,
        mailbox: &str,
        position: i64,
        token: Option<&str>,
        limit: usize,
    ) -> Result<Page>;
    /// Changements depuis `since` ; `None` si l'état est trop ancien pour le serveur : tout relire.
    async fn changes(&self, since: &str) -> Result<Option<Changes>>;
    /// Métadonnées de ces messages ; un message disparu manque simplement à la réponse.
    async fn metas(&self, ids: &[String]) -> Result<Vec<Meta>>;
}

/// Boucle de synchro d'un compte dont le serveur répond (`failures` remis à zéro) : une passe, puis l'attente.
pub(super) async fn run<S: Source>(client: &S, ctx: &Ctx, failures: &mut u32) -> Result<()> {
    *failures = 0; // connexion OK
    loop {
        if !pass(client, ctx).await? {
            ctx.wait(POLL).await;
        } // sinon historique : un lot de plus, puis on repasse par les nouveautés
    }
}

/// Passe complète : boîtes, messages, non lus, fin de passe, puis un peu d'historique. `true` s'il reste de
/// l'historique (la boucle repasse aussitôt, sans attendre).
async fn pass<S: Source>(client: &S, ctx: &Ctx) -> Result<bool> {
    ctx.begin_pass().await;
    let folders = sync_mailboxes(ctx, client.boxes().await?).await?;
    let mut touched = HashSet::new();
    let mut fresh = Vec::new();
    let new_messages = sync_emails(client, ctx, &folders, &mut touched, &mut fresh).await?;
    ctx.refresh_unread(&folders).await?;
    ctx.finish_pass(&touched, fresh, new_messages).await?;
    backfill(client, ctx, &folders).await
}

/// Range les boîtes lues sur le serveur : les disparues partent (avec leurs messages), les autres sont créées ou mises
/// à jour. Rend les dossiers à synchroniser.
pub(super) async fn sync_mailboxes(ctx: &Store, boxes: Vec<RemoteBox>) -> Result<Vec<FolderRec>> {
    let ids: Vec<&str> = boxes.iter().map(|b| b.id.as_str()).collect();
    let ids_json = serde_json::to_string(&ids)?;
    // Conversations qui perdent des messages avec une boîte supprimée : recalculées une fois les messages partis.
    let gone: HashSet<i64> = sqlx::query_scalar(
        "SELECT DISTINCT m.thread_id FROM messages m JOIN folders f ON f.id = m.folder_id \
         WHERE f.account_id = ? AND f.remote_id NOT IN (SELECT value FROM json_each(?)) AND m.thread_id IS NOT NULL",
    )
    .bind(&ctx.account_id)
    .bind(&ids_json)
    .fetch_all(&ctx.pool)
    .await?
    .into_iter()
    .collect();
    let mut tx = ctx.pool.begin().await?;
    sqlx::query(
        "DELETE FROM folders WHERE account_id = ? AND remote_id NOT IN (SELECT value FROM json_each(?))",
    )
    .bind(&ctx.account_id)
    .bind(&ids_json)
    .execute(&mut *tx)
    .await?;
    // Chemins d'abord écartés : deux boîtes qui échangent leurs noms ne heurtent pas l'unicité (compte, chemin).
    sqlx::query("UPDATE folders SET path = char(1) || remote_id WHERE account_id = ? AND remote_id IS NOT NULL")
        .bind(&ctx.account_id)
        .execute(&mut *tx)
        .await?;
    for b in &boxes {
        let updated = sqlx::query(
            "UPDATE folders SET path = ?, name = ?, role = ?, delimiter = ?, total_count = ? \
             WHERE account_id = ? AND remote_id = ?",
        )
        .bind(&b.path)
        .bind(&b.name)
        .bind(b.role)
        .bind(DELIMITER)
        .bind(b.total)
        .bind(&ctx.account_id)
        .bind(&b.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            sqlx::query(
                "INSERT INTO folders (account_id, path, name, role, delimiter, remote_id, total_count) \
                 VALUES (?,?,?,?,?,?,?)",
            )
            .bind(&ctx.account_id)
            .bind(&b.path)
            .bind(&b.name)
            .bind(b.role)
            .bind(DELIMITER)
            .bind(&b.id)
            .bind(b.total)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    ingest::refresh_threads(&ctx.pool, &gone).await?;
    synced_folders(ctx).await
}

pub(super) async fn load_state(pool: &SqlitePool, account_id: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT state FROM sync_state WHERE account_id = ? AND kind = 'Email'")
            .bind(account_id)
            .fetch_optional(pool)
            .await?,
    )
}

async fn save_state(pool: &SqlitePool, account_id: &str, state: &str) -> Result<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO sync_state (account_id, kind, state) VALUES (?, 'Email', ?)",
    )
    .bind(account_id)
    .bind(state)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ce qu'une passe range : dossiers synchronisés par boîte, conversations touchées.
pub(super) struct Pass<'a, S> {
    client: &'a S,
    ctx: &'a Store,
    by_box: HashMap<&'a str, &'a FolderRec>,
    pub touched: &'a mut HashSet<i64>,
    /// Bruts déjà rangés avant une resynchro complète, par identifiant du serveur : pas retéléchargés.
    reuse: HashMap<String, String>,
}

/// Messages : premier passage, ou changements depuis l'état gardé. Rend le nombre de nouveaux messages.
pub(super) async fn sync_emails<S: Source>(
    client: &S,
    ctx: &Store,
    folders: &[FolderRec],
    touched: &mut HashSet<i64>,
    fresh: &mut Vec<FreshMail>,
) -> Result<usize> {
    let mut pass = Pass::new(client, ctx, folders, touched);
    let Some(since) = load_state(&ctx.pool, &ctx.account_id).await? else {
        return pass.initial(folders).await;
    };
    if let Some(count) = pass.changes(since, fresh).await? {
        return Ok(count);
    }
    // État trop ancien pour le serveur : on repart de zéro (le brut déjà rangé n'est pas retéléchargé).
    tracing::info!(account = %ctx.account_id, "sync state too old: full resync");
    let kept: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT remote_id, raw_hash FROM messages WHERE account_id = ? AND remote_id IS NOT NULL",
    )
    .bind(&ctx.account_id)
    .fetch_all(&ctx.pool)
    .await?;
    pass.reuse = kept
        .into_iter()
        .filter_map(|(id, hash)| Some((id, rawstore::usable(hash.as_deref())?.to_string())))
        .collect();
    let threads: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT thread_id FROM messages WHERE account_id = ? AND thread_id IS NOT NULL",
    )
    .bind(&ctx.account_id)
    .fetch_all(&ctx.pool)
    .await?;
    pass.touched.extend(threads);
    sqlx::query("DELETE FROM messages WHERE account_id = ?")
        .bind(&ctx.account_id)
        .execute(&ctx.pool)
        .await?;
    sqlx::query(
        "UPDATE folders SET backfill_next = NULL, backfill_token = NULL WHERE account_id = ?",
    )
    .bind(&ctx.account_id)
    .execute(&ctx.pool)
    .await?;
    pass.initial(folders).await
}

/// Ligne d'un message en base.
#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    folder_id: i64,
    is_read: bool,
    is_starred: bool,
    thread_id: Option<i64>,
    raw_hash: Option<String>,
}

impl<'a, S: Fetch> Pass<'a, S> {
    pub fn new(
        client: &'a S,
        ctx: &'a Store,
        folders: &'a [FolderRec],
        touched: &'a mut HashSet<i64>,
    ) -> Self {
        let by_box = folders
            .iter()
            .filter_map(|f| f.remote_id.as_deref().map(|id| (id, f)))
            .collect();
        Pass {
            client,
            ctx,
            by_box,
            touched,
            reuse: HashMap::new(),
        }
    }

    /// Aligne les lignes d'un message sur ce que dit le serveur : une par boîte synchronisée où il se trouve, avec ses
    /// drapeaux. `fresh` : s'il est nouveau et non lu dans la boîte de réception, il y est noté. Rend le nombre de lignes
    /// créées.
    pub async fn apply(
        &mut self,
        meta: &Meta,
        lazy: bool,
        mut fresh: Option<&mut Vec<FreshMail>>,
    ) -> Result<usize> {
        let pool = &self.ctx.pool;
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, folder_id, is_read, is_starred, thread_id, raw_hash FROM messages \
             WHERE account_id = ? AND remote_id = ?",
        )
        .bind(&self.ctx.account_id)
        .bind(&meta.id)
        .fetch_all(pool)
        .await?;
        let wanted: Vec<&FolderRec> = meta
            .mailboxes
            .iter()
            .filter_map(|b| self.by_box.get(b.as_str()).copied())
            .collect();
        let (seen, flagged) = (meta.seen, meta.flagged);
        for r in &rows {
            let keep = wanted.iter().any(|f| f.id == r.folder_id);
            if !keep {
                sqlx::query("DELETE FROM messages WHERE id = ?")
                    .bind(r.id)
                    .execute(pool)
                    .await?;
            } else if (r.is_read, r.is_starred) != (seen, flagged) {
                sqlx::query("UPDATE messages SET is_read = ?, is_starred = ? WHERE id = ?")
                    .bind(seen)
                    .bind(flagged)
                    .bind(r.id)
                    .execute(pool)
                    .await?;
            } else {
                continue;
            }
            self.touched.extend(r.thread_id);
        }
        let missing: Vec<&FolderRec> = wanted
            .into_iter()
            .filter(|f| !rows.iter().any(|r| r.folder_id == f.id))
            .collect();
        if missing.is_empty() {
            return Ok(0);
        }
        // Brut déjà rangé pour une autre boîte : pas de second téléchargement.
        let known = rows
            .iter()
            .find_map(|r| rawstore::usable(r.raw_hash.as_deref()).map(str::to_string))
            .or_else(|| self.reuse.get(&meta.id).cloned());
        let raw = match &known {
            Some(hash) => Some(rawstore::get(&self.ctx.raw_dir, hash).await?),
            None if meta.size > i64::from(OVERSIZE_BYTES) => None,
            None => self.client.raw(meta).await?,
        };
        // Trop gros (annoncé ou constaté) : l'en-tête seul.
        let oversize = raw.is_none();
        let raw = match raw {
            Some(raw) => raw,
            None => self.client.header(&meta.id).await?,
        };
        let size = match meta.size {
            0 if !oversize => raw.len() as i64, // taille que le serveur ne donne pas : celle du brut
            n => n,
        };
        let mut created = 0;
        for f in missing {
            let uid = ingest::next_uid(pool, f.id).await?;
            let stored = store_incoming(
                self.ctx,
                f,
                Incoming {
                    uid,
                    remote_id: Some(&meta.id),
                    raw: &raw,
                    received: meta.received,
                    seen,
                    flagged,
                    size: Some(size),
                    lazy_attachments: lazy,
                    oversize,
                },
            )
            .await?;
            let Some(stored) = stored else { continue };
            if !stored.seen && f.role == Some(FolderRole::Inbox) {
                if let Some(list) = fresh.as_deref_mut() {
                    list.push(FreshMail {
                        from: stored.from,
                        subject: stored.subject,
                        priority: stored.priority,
                        thread_id: stored.thread_id,
                    });
                }
            }
            self.touched.insert(stored.thread_id);
            created += 1;
        }
        Ok(created)
    }
}

impl<S: Source> Pass<'_, S> {
    /// Premier passage : l'état d'abord (ce qui change pendant la lecture reviendra par les changements), puis les
    /// messages récents de chaque boîte. Rien n'est notifié : c'est l'historique.
    async fn initial(&mut self, folders: &[FolderRec]) -> Result<usize> {
        let state = self.client.state().await?;
        let mut count = 0;
        for f in folders {
            let Some(mailbox) = f.remote_id.as_deref() else {
                continue;
            };
            let page = self
                .client
                .page(mailbox, 0, None, INITIAL_WINDOW as usize)
                .await?;
            count += self.apply_new(&page.ids, false).await?;
            self.save_backfill(f.id, &page, 0).await?;
        }
        save_state(&self.ctx.pool, &self.ctx.account_id, &state).await?;
        Ok(count)
    }

    /// Changements depuis `since`, par lots, l'état enregistré après chacun ; `None` si l'état est trop ancien.
    async fn changes(
        &mut self,
        mut since: String,
        fresh: &mut Vec<FreshMail>,
    ) -> Result<Option<usize>> {
        let mut count = 0;
        loop {
            let Some(ch) = self.client.changes(&since).await? else {
                return Ok(None);
            };
            for id in &ch.destroyed {
                let threads: Vec<Option<i64>> = sqlx::query_scalar(
                    "DELETE FROM messages WHERE account_id = ? AND remote_id = ? RETURNING thread_id",
                )
                .bind(&self.ctx.account_id)
                .bind(id)
                .fetch_all(&self.ctx.pool)
                .await?;
                self.touched.extend(threads.into_iter().flatten());
            }
            let created: HashSet<&str> = ch.created.iter().map(String::as_str).collect();
            let mut seen = HashSet::new();
            let ids: Vec<String> = ch
                .created
                .iter()
                .chain(&ch.updated)
                .filter(|id| seen.insert(id.as_str()))
                .cloned()
                .collect();
            count += self
                .apply_ids(&ids, false, Some((&created, &mut *fresh)))
                .await?;
            save_state(&self.ctx.pool, &self.ctx.account_id, &ch.new_state).await?;
            since = ch.new_state;
            if !ch.more {
                return Ok(Some(count));
            }
        }
    }

    /// Lit et range ceux de ces messages qui n'ont pas encore de ligne (une page de boîte : un message à plusieurs
    /// libellés, déjà rangé depuis une autre boîte, n'est pas relu).
    async fn apply_new(&mut self, ids: &[String], lazy: bool) -> Result<usize> {
        let stored: HashSet<String> = sqlx::query_scalar(
            "SELECT DISTINCT remote_id FROM messages WHERE account_id = ? \
             AND remote_id IN (SELECT value FROM json_each(?))",
        )
        .bind(&self.ctx.account_id)
        .bind(serde_json::to_string(ids)?)
        .fetch_all(&self.ctx.pool)
        .await?
        .into_iter()
        .collect();
        let ids: Vec<String> = ids
            .iter()
            .filter(|id| !stored.contains(*id))
            .cloned()
            .collect();
        self.apply_ids(&ids, lazy, None).await
    }

    /// Lit et range ces messages. `fresh` : les nouveaux (`created`) non lus de la boîte de réception y sont notés.
    async fn apply_ids(
        &mut self,
        ids: &[String],
        lazy: bool,
        mut fresh: Option<(&HashSet<&str>, &mut Vec<FreshMail>)>,
    ) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut count = 0;
        for meta in self.client.metas(ids).await? {
            let notify = fresh
                .as_mut()
                .filter(|(created, _)| created.contains(meta.id.as_str()))
                .map(|(_, list)| &mut **list);
            count += self.apply(&meta, lazy, notify).await?;
        }
        Ok(count)
    }

    /// Avancement de l'historique d'une boîte après une page lue à `position`.
    async fn save_backfill(&self, folder: i64, page: &Page, position: i64) -> Result<()> {
        let reached = position + page.ids.len() as i64;
        sqlx::query(
            // Fini : l'avancement rejoint le total (qui a pu changer depuis), plus de page à demander.
            "UPDATE folders SET backfill_next = CASE WHEN ? THEN MAX(?, total_count) ELSE ? END, \
             backfill_token = ? WHERE id = ?",
        )
        .bind(page.done)
        .bind(reached)
        .bind(reached)
        .bind(&page.token)
        .bind(folder)
        .execute(&self.ctx.pool)
        .await?;
        Ok(())
    }

    /// Un lot de la première boîte incomplète (position dans la liste du plus récent au plus ancien). Des messages
    /// arrivés entre-temps décalent la liste vers le bas : au pire un message déjà là est relu, jamais sauté.
    async fn backfill_batch(&mut self, folders: &[FolderRec]) -> Result<bool> {
        for f in folders {
            let Some(mailbox) = f.remote_id.as_deref() else {
                continue;
            };
            let (next, token, total): (Option<i64>, Option<String>, i64) = sqlx::query_as(
                "SELECT backfill_next, backfill_token, total_count FROM folders WHERE id = ?",
            )
            .bind(f.id)
            .fetch_one(&self.ctx.pool)
            .await?;
            let position = next.unwrap_or(0);
            if position >= total {
                continue;
            }
            // Sans la page attendue (perdue) ou au début, la liste repart du début : rien n'est sauté.
            let token = token.as_deref().filter(|_| position > 0);
            let mut page = self
                .client
                .page(mailbox, position, token, BACKFILL_BATCH as usize)
                .await?;
            page.done |= page.ids.is_empty(); // plus rien à cette position : l'historique est complet
            self.apply_new(&page.ids, true).await?;
            self.save_backfill(f.id, &page, position).await?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Rapatrie l'historique, un lot de boîte à la fois, au plus `BACKFILL_BUDGET` ; `true` s'il en reste.
async fn backfill<S: Source>(client: &S, ctx: &Ctx, folders: &[FolderRec]) -> Result<bool> {
    let started = Instant::now();
    let mut touched = HashSet::new();
    let mut ran = false;
    let mut pass = Pass::new(client, &ctx.store, folders, &mut touched);
    let more = loop {
        let more = pass.backfill_batch(folders).await?;
        ran |= more;
        if !more || started.elapsed() >= BACKFILL_BUDGET || ctx.pending_request() {
            break more;
        }
    };
    drop(pass);
    if !ran {
        return Ok(false); // rien à rapatrier (cas courant) : ni requête ni événement
    }
    ctx.end_backfill(&touched, folders, more).await?;
    Ok(more)
}

/// Champ d'en-tête tel que le donne une API (JMAP, Gmail, Graph).
#[derive(Debug, serde::Deserialize)]
pub struct HeaderField {
    pub name: String,
    pub value: String,
}

/// En-tête brut reconstitué de ses champs, suivi de la ligne vide. `sep` suit les deux-points : vide si la valeur est
/// brute (JMAP : elle commence par l'espace), `" "` si le serveur l'a retiré (Gmail, Graph).
pub fn header_block(fields: &[HeaderField], sep: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for f in fields {
        out.extend_from_slice(f.name.as_bytes());
        out.push(b':');
        out.extend_from_slice(sep.as_bytes());
        out.extend_from_slice(f.value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

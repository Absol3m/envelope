//! Synchronisation JMAP d'un compte (RFC 8620 §5, RFC 8621).
//!
//! Boîtes : relues à chaque passe (`Mailbox/get`, quelques dizaines d'objets), reconnues par leur identifiant (un
//! renommage ne change pas le dossier). Messages : la première fois, les `INITIAL_WINDOW` plus récents de chaque boîte,
//! puis l'historique par lots ; ensuite `Email/changes` depuis l'état gardé (`jmap_state`) : créés, modifiés (boîtes,
//! mots-clés), détruits. Un message dans plusieurs boîtes a une ligne par boîte (même `remote_id`) ; son brut n'est
//! téléchargé qu'une fois. Entre deux passes : 60 s d'attente, ou une demande (notifications poussées : à venir).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use envelope_core::kinds::SyncStatus;
use envelope_core::role::FolderRole;
use serde::Deserialize;
#[cfg(test)]
use serde_json::Value;
use sqlx::SqlitePool;

use super::{
    store_incoming, synced_folders, Ctx, FolderRec, FreshMail, Incoming, Store, BACKFILL_BATCH,
    BACKFILL_BUDGET, INITIAL_WINDOW, OVERSIZE_BYTES,
};
use crate::error::Result;
use crate::mail::account::{self, Account};
use crate::mail::jmap::{self, Client, EmailMeta, CANNOT_CALCULATE_CHANGES, META};
use crate::mail::{ingest, rawstore};

const POLL: Duration = Duration::from_secs(60);

pub(super) async fn session_loop(ctx: &Ctx, acct: Account, failures: &mut u32) -> Result<()> {
    ctx.set_status(SyncStatus::Syncing, None).await;
    let cred = account::resolve_credential(&acct).await?;
    let client = Client::open_fresh(&acct, &cred).await?;
    *failures = 0; // connexion OK
    loop {
        ctx.begin_pass().await;
        let folders = sync_mailboxes(&client, ctx).await?;
        let mut touched = HashSet::new();
        let mut fresh = Vec::new();
        let new_messages = sync_emails(&client, ctx, &folders, &mut touched, &mut fresh).await?;
        for f in &folders {
            ingest::refresh_folder_unread(&ctx.pool, f.id).await?;
        }
        ctx.finish_pass(&touched, fresh, new_messages).await?;
        if backfill(&client, ctx, &folders).await? {
            continue; // historique : un lot de plus, puis on repasse par les nouveautés
        }
        ctx.wait(POLL).await;
    }
}

/// Relit les boîtes : les disparues partent (avec leurs messages), les autres sont créées ou mises à jour.
async fn sync_mailboxes(client: &Client, ctx: &Store) -> Result<Vec<FolderRec>> {
    let boxes = client.mailboxes().await?;
    let paths = jmap::paths(&boxes);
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
        let path = &paths[&b.id];
        let updated = sqlx::query(
            "UPDATE folders SET path = ?, name = ?, role = ?, delimiter = ?, total_count = ? \
             WHERE account_id = ? AND remote_id = ?",
        )
        .bind(path)
        .bind(&b.name)
        .bind(b.folder_role())
        .bind(jmap::DELIMITER)
        .bind(b.total_emails)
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
            .bind(path)
            .bind(&b.name)
            .bind(b.folder_role())
            .bind(jmap::DELIMITER)
            .bind(&b.id)
            .bind(b.total_emails)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    ingest::refresh_threads(&ctx.pool, &gone).await?;
    synced_folders(ctx).await
}

async fn load_state(pool: &SqlitePool, account_id: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT state FROM jmap_state WHERE account_id = ? AND kind = 'Email'")
            .bind(account_id)
            .fetch_optional(pool)
            .await?,
    )
}

async fn save_state(pool: &SqlitePool, account_id: &str, state: &str) -> Result<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO jmap_state (account_id, kind, state) VALUES (?, 'Email', ?)",
    )
    .bind(account_id)
    .bind(state)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ce qu'une passe range : dossiers synchronisés par boîte, conversations touchées.
struct Pass<'a> {
    client: &'a Client,
    ctx: &'a Store,
    by_box: HashMap<&'a str, &'a FolderRec>,
    touched: &'a mut HashSet<i64>,
}

/// Messages : premier passage, ou changements depuis l'état gardé. Rend le nombre de nouveaux messages.
async fn sync_emails(
    client: &Client,
    ctx: &Store,
    folders: &[FolderRec],
    touched: &mut HashSet<i64>,
    fresh: &mut Vec<FreshMail>,
) -> Result<usize> {
    let mut pass = Pass::new(client, ctx, folders, touched);
    let Some(since) = load_state(&ctx.pool, &ctx.account_id).await? else {
        return pass.initial(folders).await;
    };
    match pass.changes(since, fresh).await {
        Err(crate::error::AppError::Invalid(m)) if m.code == CANNOT_CALCULATE_CHANGES => {
            // État trop ancien pour le serveur : on repart de zéro (le brut déjà rangé n'est pas retéléchargé).
            tracing::info!(account = %ctx.account_id, "JMAP state too old: full resync");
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
            sqlx::query("UPDATE folders SET backfill_next = NULL WHERE account_id = ?")
                .bind(&ctx.account_id)
                .execute(&ctx.pool)
                .await?;
            pass.initial(folders).await
        }
        other => other,
    }
}

/// Ligne d'un message JMAP en base.
#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    folder_id: i64,
    is_read: bool,
    is_starred: bool,
    thread_id: Option<i64>,
    raw_hash: Option<String>,
}

impl Pass<'_> {
    /// Premier passage : l'état d'abord (ce qui change pendant la lecture reviendra par `Email/changes`), puis les
    /// messages récents de chaque boîte. Rien n'est notifié : c'est l'historique.
    async fn initial(&mut self, folders: &[FolderRec]) -> Result<usize> {
        let state = self.client.email_state().await?;
        let mut count = 0;
        for f in folders {
            let Some(mailbox) = f.remote_id.as_deref() else {
                continue;
            };
            let page = self
                .client
                .query(mailbox, 0, INITIAL_WINDOW as usize)
                .await?;
            count += self.apply_ids(&page.ids, false, None).await?;
            sqlx::query("UPDATE folders SET backfill_next = ? WHERE id = ?")
                .bind(page.ids.len() as i64)
                .bind(f.id)
                .execute(&self.ctx.pool)
                .await?;
        }
        save_state(&self.ctx.pool, &self.ctx.account_id, &state).await?;
        Ok(count)
    }

    /// Changements depuis `since`, par lots, l'état enregistré après chacun.
    async fn changes(&mut self, mut since: String, fresh: &mut Vec<FreshMail>) -> Result<usize> {
        let mut count = 0;
        loop {
            let ch = self.client.changes(&since).await?;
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
            let ids: Vec<String> = ch.created.iter().chain(&ch.updated).cloned().collect();
            count += self
                .apply_ids(&ids, false, Some((&created, &mut *fresh)))
                .await?;
            save_state(&self.ctx.pool, &self.ctx.account_id, &ch.new_state).await?;
            since = ch.new_state;
            if !ch.has_more_changes {
                return Ok(count);
            }
        }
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
        for meta in self.client.get::<EmailMeta>(ids, META).await? {
            let notify = fresh
                .as_mut()
                .filter(|(created, _)| created.contains(meta.id.as_str()))
                .map(|(_, list)| &mut **list);
            count += self.apply(&meta, lazy, notify).await?;
        }
        Ok(count)
    }

    /// Aligne les lignes d'un message sur ce que dit le serveur : une par boîte synchronisée où il se trouve, avec ses
    /// mots-clés. Rend le nombre de lignes créées.
    async fn apply(
        &mut self,
        meta: &EmailMeta,
        lazy: bool,
        fresh: Option<&mut Vec<FreshMail>>,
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
            .mailboxes()
            .filter_map(|b| self.by_box.get(b).copied())
            .collect();
        let (seen, flagged) = (meta.seen(), meta.flagged());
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
            .find_map(|r| rawstore::usable(r.raw_hash.as_deref()).map(str::to_string));
        let oversize = known.is_none() && meta.size > i64::from(OVERSIZE_BYTES);
        let raw = match (&known, oversize) {
            (Some(hash), _) => rawstore::get(&self.ctx.raw_dir, hash).await?,
            (None, true) => self.header(&meta.id).await?,
            (None, false) => self.client.download(&meta.blob_id).await?,
        };
        let received = meta
            .received_at
            .as_deref()
            .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
            .map(|d| d.timestamp());
        let mut created = 0;
        let mut fresh = fresh;
        for f in missing {
            let uid = ingest::next_uid(pool, f.id).await?;
            let stored = store_incoming(
                self.ctx,
                f,
                Incoming {
                    uid,
                    remote_id: Some(&meta.id),
                    raw: &raw,
                    received,
                    seen,
                    flagged,
                    size: Some(meta.size),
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

    /// En-tête seul d'un message volumineux, reconstitué des champs bruts que donne le serveur (RFC 8621 §4.1.3 : la
    /// valeur brute suit les deux-points, sans la fin de ligne) ; le contenu vient à la demande (`download_message`).
    async fn header(&self, id: &str) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        struct Field {
            name: String,
            value: String,
        }
        #[derive(Deserialize)]
        struct Headers {
            headers: Vec<Field>,
        }
        let mut out = Vec::new();
        for h in self
            .client
            .get::<Headers>(&[id.to_string()], &["headers"])
            .await?
            .into_iter()
            .flat_map(|h| h.headers)
        {
            out.extend_from_slice(h.name.as_bytes());
            out.push(b':');
            out.extend_from_slice(h.value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        Ok(out)
    }
}

/// Rapatrie l'historique, un lot de boîte à la fois, au plus `BACKFILL_BUDGET` ; `true` s'il en reste.
async fn backfill(client: &Client, ctx: &Ctx, folders: &[FolderRec]) -> Result<bool> {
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
    ingest::refresh_threads(&ctx.pool, &touched).await?;
    for f in folders {
        ingest::refresh_folder_unread(&ctx.pool, f.id).await?;
    }
    ctx.report_backfill(more).await?;
    Ok(more)
}

impl<'a> Pass<'a> {
    fn new(
        client: &'a Client,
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
        }
    }

    /// Un lot de la première boîte incomplète (position dans la liste du plus récent au plus ancien). Des messages
    /// arrivés entre-temps décalent la liste vers le bas : au pire un message déjà là est relu, jamais sauté.
    async fn backfill_batch(&mut self, folders: &[FolderRec]) -> Result<bool> {
        for f in folders {
            let Some(mailbox) = f.remote_id.as_deref() else {
                continue;
            };
            let (next, total): (Option<i64>, i64) =
                sqlx::query_as("SELECT backfill_next, total_count FROM folders WHERE id = ?")
                    .bind(f.id)
                    .fetch_one(&self.ctx.pool)
                    .await?;
            let position = next.unwrap_or(0);
            if position >= total {
                continue;
            }
            let page = self
                .client
                .query(mailbox, position, BACKFILL_BATCH as usize)
                .await?;
            let reached = if page.ids.is_empty() {
                total // plus rien à cette position : l'historique est complet
            } else {
                position + page.ids.len() as i64
            };
            self.apply_ids(&page.ids, true, None).await?;
            sqlx::query("UPDATE folders SET backfill_next = ? WHERE id = ?")
                .bind(reached)
                .bind(f.id)
                .execute(&self.ctx.pool)
                .await?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use crate::mail::account::{Account, Credential};
    use crate::mail::actions::ServerDestination;
    use crate::mail::pending::{Dest, Op, Step};
    use crate::mail::remote::{self, Flag, Msg, Outgoing, Place, Remote};
    use crate::mail::smtp::{OutgoingMessage, SealTech};

    /// Ligne d'un message de l'essai : dossier (rôle), lu, désignation sur le serveur.
    #[derive(Clone, sqlx::FromRow)]
    struct Seen {
        role: Option<FolderRole>,
        is_read: bool,
        path: String,
        folder_remote: Option<String>,
        uid: i64,
        remote_id: Option<String>,
    }

    impl Seen {
        fn place(&self) -> Place {
            Place {
                path: self.path.clone(),
                remote_id: self.folder_remote.clone(),
            }
        }

        fn msg(&self) -> Msg {
            Msg {
                uid: self.uid,
                remote_id: self.remote_id.clone(),
            }
        }
    }

    async fn rows(store: &Store, subject: &str) -> Vec<Seen> {
        sqlx::query_as(
            "SELECT f.role, m.is_read, f.path, f.remote_id AS folder_remote, m.uid, m.remote_id \
             FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.subject = ? ORDER BY f.role",
        )
        .bind(subject)
        .fetch_all(&store.pool)
        .await
        .unwrap()
    }

    async fn resync(client: &Client, store: &Store) -> HashSet<i64> {
        let folders = sync_mailboxes(client, store).await.unwrap();
        let mut touched = HashSet::new();
        sync_emails(client, store, &folders, &mut touched, &mut Vec::new())
            .await
            .unwrap();
        touched
    }

    /// Parcours réel contre Stalwart : envoi (soumission JMAP, rangé dans « Envoyés » par le serveur), première synchro,
    /// changements (lu, déplacé vers une archive créée à la volée, supprimé), boîtes (créer, renommer, refuser d'en
    /// supprimer une non vide), brouillon déposé puis retiré, en-tête seul d'un message volumineux.
    /// `scripts/jmap-test-server.sh start` puis
    /// `ENVELOPE_TEST_JMAP=http://localhost:8080 cargo test -p envelope jmap_reel -- --ignored`.
    #[tokio::test]
    #[ignore = "demande un serveur JMAP : ENVELOPE_TEST_JMAP=http://localhost:8080 (scripts/jmap-test-server.sh)"]
    async fn jmap_reel() {
        let Ok(url) = std::env::var("ENVELOPE_TEST_JMAP") else {
            return;
        };
        crate::tls::install_crypto_provider();
        let pool = crate::db::init_memory().await.unwrap();
        sqlx::query(
            "INSERT INTO accounts (id,email,username,imap_host,smtp_host,protocol,jmap_url) \
             VALUES ('a','alice@example.org','alice','localhost','localhost','jmap',?)",
        )
        .bind(
            jmap::session_url("alice@example.org", Some(&url))
                .unwrap()
                .as_str(),
        )
        .execute(&pool)
        .await
        .unwrap();
        let acct = account::get(&pool, "a").await.unwrap();
        let cred = Credential::Password {
            user: "alice".into(),
            password: "envelope-test-pw".into(),
        };
        let dir = std::env::temp_dir().join(format!("envelope-jmap-{}", uuid::Uuid::new_v4()));
        let store = Store {
            pool: pool.clone(),
            attachments_dir: dir.join("att"),
            raw_dir: dir.join("raw"),
            account_id: "a".into(),
        };
        remote::test(&acct, &cred).await.unwrap();
        // Un mot de passe présenté comme jeton est refusé en `Auth` : `account::create_jmap` essaie alors l'autre forme.
        let as_token = Account {
            jmap_bearer: true,
            ..acct.clone()
        };
        assert!(matches!(
            remote::test(&as_token, &cred).await,
            Err(AppError::Auth(_))
        ));
        let client = Client::open_fresh(&acct, &cred).await.unwrap();

        // 1. Envoi à soi-même : parti, rangé dans « Envoyés » par le serveur, reçu dans la boîte de réception.
        let subject = format!("Essai JMAP {}", uuid::Uuid::new_v4().simple());
        let out = OutgoingMessage {
            to: vec!["alice@example.org".into()],
            cc: vec![],
            bcc: vec!["bob@example.org".into()],
            subject: subject.clone(),
            body_text: "Bonjour, ceci est un essai.".into(),
            body_html: None,
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            draft_id: None,
            from_email: None,
            sign: false,
            encrypt: false,
            technology: SealTech::OpenPgp,
            calendar: None,
        };
        remote::send(&acct, &cred, Outgoing::Plain(&out))
            .await
            .unwrap();
        let mut found = Vec::new();
        for _ in 0..30 {
            resync(&client, &store).await;
            found = rows(&store, &subject).await;
            if found.iter().any(|r| r.role == Some(FolderRole::Inbox)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let roles: Vec<_> = found.iter().map(|r| r.role).collect();
        assert!(roles.contains(&Some(FolderRole::Inbox)), "{roles:?}");
        assert!(roles.contains(&Some(FolderRole::Sent)), "{roles:?}");
        let state = load_state(&pool, "a").await.unwrap();
        assert!(state.is_some(), "état gardé pour Email/changes");

        // 2. Lu, puis relu par Email/changes : la ligne suit le serveur.
        let inbox = found
            .iter()
            .find(|r| r.role == Some(FolderRole::Inbox))
            .unwrap()
            .clone();
        assert!(!inbox.is_read);
        let mut remote = Remote::Jmap(Client::open(&acct, &cred).await.unwrap());
        let step = |op| Step {
            at: inbox.place(),
            msgs: vec![inbox.msg()],
            op,
            uid_validity: None,
        };
        step(Op::Flag {
            flag: Flag::Seen,
            on: true,
        })
        .run(&mut remote, &pool, "a")
        .await
        .unwrap();
        resync(&client, &store).await;
        let now = rows(&store, &subject).await;
        assert!(
            now.iter()
                .find(|r| r.role == Some(FolderRole::Inbox))
                .unwrap()
                .is_read,
            "lu"
        );

        // 3. Archiver : l'archive (absente d'une boîte neuve) est créée, le message y passe.
        step(Op::Move {
            to: Dest::Role(ServerDestination::Archive),
        })
        .run(&mut remote, &pool, "a")
        .await
        .unwrap();
        resync(&client, &store).await;
        let now = rows(&store, &subject).await;
        let roles: Vec<_> = now.iter().map(|r| r.role).collect();
        assert!(
            roles.contains(&Some(FolderRole::Archive)) && !roles.contains(&Some(FolderRole::Inbox)),
            "{roles:?}"
        );

        // 4. Supprimer définitivement depuis l'archive : il reste dans « Envoyés » (même message, autre boîte).
        let archived = now
            .iter()
            .find(|r| r.role == Some(FolderRole::Archive))
            .unwrap()
            .clone();
        remote
            .destroy(&archived.place(), &[archived.msg()])
            .await
            .unwrap();
        resync(&client, &store).await;
        let roles: Vec<_> = rows(&store, &subject)
            .await
            .iter()
            .map(|r| r.role)
            .collect();
        assert_eq!(roles, [Some(FolderRole::Sent)]);

        // 5. Boîtes : créer sous un parent, renommer (le nom avec « / » reste un seul niveau), refuser une non vide.
        let top = format!("Projets {}", &subject[11..19]); // unique : l'essai peut être rejoué sur le même serveur
        let parent = client.create_mailbox(None, &top, None).await.unwrap();
        let child = client
            .create_mailbox(Some(&parent), "2026", None)
            .await
            .unwrap();
        client.rename_mailbox(&child, "2026/27").await.unwrap();
        resync(&client, &store).await;
        let path: String = sqlx::query_scalar("SELECT path FROM folders WHERE remote_id = ?")
            .bind(&child)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(path, format!("{top}/2026%2F27"));
        let sent = rows(&store, &subject).await.remove(0);
        let projets = Place {
            path: top.clone(),
            remote_id: Some(parent.clone()),
        };
        remote
            .copy_to(&sent.place(), &[sent.msg()], &projets)
            .await
            .unwrap();
        let err = client.destroy_mailbox(&parent).await.unwrap_err();
        assert!(
            matches!(&err, crate::error::AppError::Invalid(_)),
            "{err:?}"
        );
        client.destroy_mailbox(&child).await.unwrap();

        // 6. Brouillon : déposé (mots-clés $draft), puis retiré.
        let drafts = remote
            .role_folder(FolderRole::Drafts, "Drafts")
            .await
            .unwrap();
        let raw = b"From: alice@example.org\r\nSubject: Brouillon JMAP\r\n\r\ncorps";
        let (draft, validity) = remote.append_draft(&drafts, raw).await.unwrap();
        assert!(draft.remote_id.is_some() && validity.is_none());
        let by_path =
            std::collections::BTreeMap::from([(drafts.path.clone(), vec![draft.clone()])]);
        remote.destroy_drafts(&by_path).await.unwrap();
        let left: Vec<Value> = client
            // Pas `id` seul : Stalwart renvoie alors l'identifiant demandé sans vérifier qu'il existe encore.
            .get(&[draft.remote_id.clone().unwrap()], &["id", "mailboxIds"])
            .await
            .unwrap();
        assert!(left.is_empty(), "brouillon retiré : {left:?}");

        // 7. En-tête seul (message volumineux) : reconstitué des champs bruts, lisible par l'analyseur.
        let pass = Pass {
            client: &client,
            ctx: &store,
            by_box: HashMap::new(),
            touched: &mut HashSet::new(),
        };
        let header = pass
            .header(sent.remote_id.as_deref().unwrap())
            .await
            .unwrap();
        let parsed = ingest::parse_with(&header, None, false).unwrap();
        assert_eq!(parsed.subject, subject);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

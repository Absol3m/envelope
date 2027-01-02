//! Synchronisation JMAP d'un compte (RFC 8620 §5, RFC 8621) : la synchro suivie par état (`state`), avec
//! `Mailbox/get`, `Email/query`, `Email/changes` et `Email/get` (notifications poussées : à venir).

use envelope_core::kinds::SyncStatus;
use serde::Deserialize;
#[cfg(test)]
use serde_json::Value;

use super::state::{self, Changes, Fetch, Meta, Page, RemoteBox, Source};
use super::Ctx;
use crate::error::{AppError, Result};
use crate::mail::account::{self, Account};
use crate::mail::jmap::{self, Client, EmailMeta, CANNOT_CALCULATE_CHANGES, META};

pub(super) async fn session_loop(ctx: &Ctx, acct: Account, failures: &mut u32) -> Result<()> {
    ctx.set_status(SyncStatus::Syncing, None).await;
    let cred = account::resolve_credential(&acct).await?;
    let client = Client::open_fresh(&acct, &cred).await?;
    state::run(&client, ctx, failures).await
}

impl Source for Client {
    async fn boxes(&self) -> Result<Vec<RemoteBox>> {
        let boxes = self.mailboxes().await?;
        let mut paths = jmap::paths(&boxes);
        Ok(boxes
            .into_iter()
            .map(|b| RemoteBox {
                path: paths.remove(&b.id).unwrap_or_else(|| jmap::escape(&b.name)),
                role: b.folder_role(),
                total: b.total_emails,
                id: b.id,
                name: b.name,
            })
            .collect())
    }

    async fn state(&self) -> Result<String> {
        self.email_state().await
    }

    async fn page(
        &self,
        mailbox: &str,
        position: i64,
        _: Option<&str>,
        limit: usize,
    ) -> Result<Page> {
        let page = self.query(mailbox, position, limit).await?;
        let reached = position + page.ids.len() as i64;
        Ok(Page {
            done: page.ids.is_empty() || page.total.is_some_and(|t| reached >= t),
            ids: page.ids,
            token: None,
        })
    }

    async fn changes(&self, since: &str) -> Result<Option<Changes>> {
        let ch = match Client::changes(self, since).await {
            Err(AppError::Invalid(m)) if m.code == CANNOT_CALCULATE_CHANGES => return Ok(None),
            other => other?,
        };
        Ok(Some(Changes {
            created: ch.created,
            updated: ch.updated,
            destroyed: ch.destroyed,
            new_state: ch.new_state,
            more: ch.has_more_changes,
        }))
    }

    async fn metas(&self, ids: &[String]) -> Result<Vec<Meta>> {
        Ok(self
            .get::<EmailMeta>(ids, META)
            .await?
            .into_iter()
            .map(|m| Meta {
                mailboxes: m.mailboxes().map(str::to_string).collect(),
                seen: m.seen(),
                flagged: m.flagged(),
                size: m.size,
                received: m
                    .received_at
                    .as_deref()
                    .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
                    .map(|d| d.timestamp()),
                blob: Some(m.blob_id),
                id: m.id,
            })
            .collect())
    }
}

impl Fetch for Client {
    async fn raw(&self, meta: &Meta) -> Result<Option<Vec<u8>>> {
        self.download(meta.blob.as_deref().unwrap_or(&meta.id))
            .await
            .map(Some)
    }

    /// Champs bruts que donne le serveur (RFC 8621 §4.1.3 : la valeur brute suit les deux-points, sans la fin de ligne).
    async fn header(&self, id: &str) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        struct Headers {
            headers: Vec<state::HeaderField>,
        }
        let fields: Vec<state::HeaderField> = self
            .get::<Headers>(&[id.to_string()], &["headers"])
            .await?
            .into_iter()
            .flat_map(|h| h.headers)
            .collect();
        Ok(state::header_block(&fields, ""))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use envelope_core::role::FolderRole;

    use super::super::Store;
    use super::state::{load_state, sync_emails, sync_mailboxes};
    use super::*;
    use crate::error::AppError;
    use crate::mail::account::{Account, Credential};
    use crate::mail::actions::ServerDestination;
    use crate::mail::ingest;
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
        let folders = sync_mailboxes(store, client.boxes().await.unwrap())
            .await
            .unwrap();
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
        let header = Fetch::header(&client, sent.remote_id.as_deref().unwrap())
            .await
            .unwrap();
        let parsed = ingest::parse_with(&header, None, false).unwrap();
        assert_eq!(parsed.subject, subject);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

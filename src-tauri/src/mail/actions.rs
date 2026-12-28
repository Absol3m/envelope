//! Actions de l'utilisateur sur une conversation : lu / non lu, suivi, déplacer, copier, supprimer.
//!
//! Ordre : **serveur d'abord, base ensuite**. Si le serveur refuse, la base locale n'a pas bougé et l'erreur remonte à
//! l'interface (qui annule son affichage optimiste) : aucune divergence à réconcilier. Serveur injoignable : l'action
//! est appliquée en base tout de suite et gardée pour la synchro suivante (`pending`). Le serveur est celui du compte,
//! IMAP ou JMAP (`remote`).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use envelope_core::role::FolderRole;
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::error::{AppError, Result};
use crate::mail::pending::{self, Dest, Op, Step};
use crate::mail::remote::{Flag, Msg, Place, Remote};
use crate::mail::{account, ingest};

#[derive(Debug, Clone, Copy)]
pub enum Action {
    SetRead(bool),
    SetStarred(bool),
    /// Déplace les messages de la conversation présents dans ce dossier.
    Move {
        folder_id: i64,
        to: MoveTarget,
    },
    /// Copie les messages de la conversation présents dans ce dossier vers un autre dossier du même compte, sans les
    /// retirer : sur Gmail, c'est ajouter un libellé (la conversation reste dans la boîte de réception).
    Copy {
        folder_id: i64,
        to: i64,
    },
    /// Supprime définitivement les messages de la conversation présents dans ce dossier, qui doit
    /// être la corbeille ou le spam (aucune autre boîte n'est supprimable d'un geste).
    Delete {
        folder_id: i64,
    },
}

impl Action {
    /// Dossier d'où partent les messages, pour un déplacement ou une copie.
    pub fn source_folder(&self) -> Option<i64> {
        match *self {
            Self::Move { folder_id, .. } | Self::Copy { folder_id, .. } => Some(folder_id),
            Self::SetRead(_) | Self::SetStarred(_) | Self::Delete { .. } => None,
        }
    }
}

/// Dossier de destination d'un déplacement, désigné par son rôle (les chemins varient selon le
/// serveur et la langue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
#[serde(rename_all = "lowercase")]
pub enum ServerDestination {
    Inbox,
    Archive,
    Trash,
    Junk,
}

impl ServerDestination {
    /// Rôles acceptés, par ordre de préférence ; Gmail n'a pas d'archive : « Tous les messages »
    /// en tient lieu.
    pub(crate) fn roles(self) -> &'static [FolderRole] {
        match self {
            Self::Inbox => &[FolderRole::Inbox],
            Self::Archive => &[FolderRole::Archive, FolderRole::All],
            Self::Trash => &[FolderRole::Trash],
            Self::Junk => &[FolderRole::Junk],
        }
    }

    /// Nom du dossier à créer sur le serveur s'il n'en existe aucun (boîte neuve) ; son rôle est
    /// le premier de `roles()`.
    pub(crate) fn default_name(self) -> &'static str {
        match self {
            Self::Inbox => "INBOX",
            Self::Archive => "Archive",
            Self::Trash => "Trash",
            Self::Junk => "Junk",
        }
    }
}

/// Destination d'un déplacement : un rôle (le chemin varie selon le serveur), ou un dossier précis du compte.
#[derive(Debug, Clone, Copy)]
pub enum MoveTarget {
    Role(ServerDestination),
    Folder(i64),
}

impl From<ServerDestination> for MoveTarget {
    fn from(to: ServerDestination) -> Self {
        Self::Role(to)
    }
}

/// Un message à modifier.
#[derive(Debug, sqlx::FromRow)]
struct Target {
    id: i64,
    account_id: String,
    folder_id: i64,
    path: String,
    folder_remote: Option<String>,
    uid_validity: Option<i64>,
    uid: i64,
    remote_id: Option<String>,
}

/// Messages touchés par l'action (ceux dont l'état est déjà la cible sont ignorés).
async fn targets(pool: &SqlitePool, thread_id: i64, action: Action) -> Result<Vec<Target>> {
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT m.id, m.account_id, m.folder_id, f.path, f.remote_id AS folder_remote, f.uid_validity, m.uid, \
         m.remote_id FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.",
    );
    qb.push(server_row!());
    qb.push(" AND m.thread_id = ").push_bind(thread_id);
    match action {
        Action::SetRead(read) => qb.push(" AND m.is_read <> ").push_bind(read),
        Action::SetStarred(on) => qb.push(" AND m.is_starred <> ").push_bind(on),
        Action::Move { folder_id, .. } | Action::Copy { folder_id, .. } => {
            qb.push(" AND m.folder_id = ").push_bind(folder_id)
        }
        Action::Delete { folder_id } => qb
            .push(" AND f.role IN (")
            .push_bind(FolderRole::Trash)
            .push(", ")
            .push_bind(FolderRole::Junk)
            .push(") AND m.folder_id = ")
            .push_bind(folder_id),
    };
    qb.push(" ORDER BY m.account_id, f.path, m.uid");
    Ok(qb.build_query_as().fetch_all(pool).await?)
}

/// La conversation contient-elle une ligne provisoire de « Envoyés » (voir `sentcopy`) ?
async fn has_provisional(pool: &SqlitePool, thread_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE thread_id = ? AND ",
        provisional_row!(),
        ")"
    ))
    .bind(thread_id)
    .fetch_one(pool)
    .await?)
}

/// Applique l'action sur le serveur (ou la garde pour la reconnexion) puis en base ; retourne les comptes touchés (la
/// conversation, elle, peut avoir disparu de la base si elle est devenue vide).
pub async fn apply(pool: &SqlitePool, thread_id: i64, action: Action) -> Result<Vec<String>> {
    let targets = targets(pool, thread_id, action).await?;
    if targets.is_empty() {
        // Conversation faite seulement du message envoyé, pas encore déposé sur le serveur : agir « à vide » ferait
        // croire que c'est fait ; on le dit.
        if has_provisional(pool, thread_id).await? {
            return Err(AppError::Invalid(msg!(
                "actions.copy_pending",
                "the sent message isn't on the server yet: try again in a moment"
            )));
        }
        // Les autres actions sont idempotentes ; supprimer pour de bon ne doit jamais « réussir »
        // à vide (dossier qui n'est ni la corbeille ni le spam, ou conversation déjà supprimée).
        if matches!(action, Action::Delete { .. }) {
            return Err(AppError::Invalid(msg!(
                "actions.nothing_to_delete",
                "nothing to delete: only messages in trash or spam can be"
            )));
        }
        return Ok(Vec::new());
    }
    // Une étape par dossier, une connexion par compte.
    let mut groups: BTreeMap<(&str, i64), Vec<&Target>> = BTreeMap::new();
    for t in &targets {
        groups
            .entry((&t.account_id, t.folder_id))
            .or_default()
            .push(t);
    }
    let mut by_account: BTreeMap<&str, Vec<Step>> = BTreeMap::new();
    for ((account_id, _), group) in groups {
        if account_id == account::LOCAL_ID {
            continue; // dossiers locaux : pas de serveur, la base suffit
        }
        let step = plan(pool, account_id, &group, action).await?;
        by_account.entry(account_id).or_default().push(step);
    }
    for (account_id, steps) in &by_account {
        pending::run_or_queue(pool, account_id, steps).await?;
    }
    apply_local(pool, thread_id, &targets, action).await?;
    let accounts: BTreeSet<String> = targets.into_iter().map(|t| t.account_id).collect();
    Ok(accounts.into_iter().collect())
}

/// Ce que l'action demande au serveur pour les messages d'un dossier (`group`, non vide, tous du même dossier).
async fn plan(
    pool: &SqlitePool,
    account_id: &str,
    group: &[&Target],
    action: Action,
) -> Result<Step> {
    let first = group[0];
    let at = Place {
        path: first.path.clone(),
        remote_id: first.folder_remote.clone(),
    };
    let op = match action {
        Action::SetRead(on) => Op::Flag {
            flag: Flag::Seen,
            on,
        },
        Action::SetStarred(on) => Op::Flag {
            flag: Flag::Flagged,
            on,
        },
        Action::Delete { .. } => Op::Destroy,
        Action::Move { to, .. } => {
            let to = match to {
                MoveTarget::Folder(id) => Dest::Place(folder_place(pool, account_id, id).await?),
                // Rôle encore inconnu de la synchro : trouvé (ou créé) sur le serveur au moment de l'exécution.
                MoveTarget::Role(role) => destination(pool, account_id, role)
                    .await?
                    .map_or(Dest::Role(role), Dest::Place),
            };
            if let Dest::Place(p) = &to {
                ensure_elsewhere(p, &at)?;
            }
            Op::Move { to }
        }
        Action::Copy { to, .. } => {
            let to = folder_place(pool, account_id, to).await?;
            ensure_elsewhere(&to, &at)?;
            Op::Copy { to }
        }
    };
    Ok(Step {
        at,
        msgs: group
            .iter()
            .map(|t| Msg {
                uid: t.uid,
                remote_id: t.remote_id.clone(),
            })
            .collect(),
        op,
        uid_validity: first.uid_validity,
    })
}

/// Gmail : « Archives » est « Tous les messages » ; déplacer un message vers son propre dossier le copierait puis
/// l'effacerait, l'y copier n'aurait pas de sens.
pub(crate) fn ensure_elsewhere(dest: &Place, at: &Place) -> Result<()> {
    if dest.path == at.path {
        return Err(AppError::Invalid(msg!(
            "actions.already_in_folder",
            "the conversation is already in this folder"
        )));
    }
    Ok(())
}

/// Dossier de destination connu de la synchro, s'il y en a un.
pub(crate) async fn destination(
    pool: &SqlitePool,
    account_id: &str,
    to: ServerDestination,
) -> Result<Option<Place>> {
    for role in to.roles() {
        let place =
            sqlx::query_as("SELECT path, remote_id FROM folders WHERE account_id = ? AND role = ?")
                .bind(account_id)
                .bind(role)
                .fetch_optional(pool)
                .await?;
        if place.is_some() {
            return Ok(place);
        }
    }
    Ok(None)
}

/// Dossier choisi par l'utilisateur ; il doit être du même compte que les messages (un serveur ne déplace pas d'un
/// compte à l'autre) et ne pas être un dossier local.
async fn folder_place(pool: &SqlitePool, account_id: &str, folder_id: i64) -> Result<Place> {
    sqlx::query_as("SELECT path, remote_id FROM folders WHERE id = ? AND account_id = ?")
        .bind(folder_id)
        .bind(account_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AppError::Invalid(msg!(
                "actions.folder_other_account",
                "a conversation can only be moved to a folder of its own account"
            ))
        })
}

/// Aligne la base une fois le serveur à jour.
async fn apply_local(
    pool: &SqlitePool,
    thread_id: i64,
    targets: &[Target],
    action: Action,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    for t in targets {
        match action {
            Action::SetRead(read) => sqlx::query("UPDATE messages SET is_read = ? WHERE id = ?")
                .bind(read)
                .bind(t.id),
            Action::SetStarred(on) => {
                sqlx::query("UPDATE messages SET is_starred = ? WHERE id = ?")
                    .bind(on)
                    .bind(t.id)
            }
            // Une copie ne change rien aux messages d'origine ; elle apparaîtra dans son dossier à la synchro.
            Action::Copy { .. } => continue,
            Action::Move { .. } | Action::Delete { .. } => {
                sqlx::query("DELETE FROM messages WHERE id = ?").bind(t.id)
            }
        }
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    ingest::refresh_threads(pool, &HashSet::from([thread_id])).await?;
    for folder_id in targets.iter().map(|t| t.folder_id).collect::<HashSet<_>>() {
        ingest::refresh_folder_unread(pool, folder_id).await?;
    }
    Ok(())
}

/// Vide la corbeille ou le spam d'un compte : serveur d'abord, base ensuite.
pub async fn empty_folder(pool: &SqlitePool, folder_id: i64) -> Result<()> {
    let (account_id, path, remote_id, role): (String, String, Option<String>, Option<FolderRole>) =
        sqlx::query_as("SELECT account_id, path, remote_id, role FROM folders WHERE id = ?")
            .bind(folder_id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| {
                AppError::NotFound(msg!(
                    "not_found.folder",
                    "folder not found: {id}",
                    id = folder_id
                ))
            })?;
    if !matches!(role, Some(FolderRole::Trash | FolderRole::Junk)) {
        return Err(AppError::Invalid(msg!(
            "actions.only_trash_spam",
            "only trash and spam can be emptied"
        )));
    }
    let threads: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT thread_id FROM messages WHERE folder_id = ? AND thread_id IS NOT NULL",
    )
    .bind(folder_id)
    .fetch_all(pool)
    .await?;

    let mut remote = Remote::open(pool, &account_id).await?;
    remote.empty(&Place { path, remote_id }).await?;
    remote.release();

    sqlx::query("DELETE FROM messages WHERE folder_id = ?")
        .bind(folder_id)
        .execute(pool)
        .await?;
    ingest::refresh_threads(pool, &threads.into_iter().collect()).await?;
    ingest::refresh_folder_unread(pool, folder_id).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{imap, sessions};

    /// 1 conversation de 2 messages dans INBOX (1 non lu) ; retourne (pool, folder_id).
    async fn setup() -> (SqlitePool, i64) {
        let pool = crate::db::init_memory().await.unwrap();
        // Ces tests fixent leurs identifiants : on écarte le compte local créé par la migration.
        sqlx::query("DELETE FROM accounts WHERE id = 'local'")
            .execute(&pool)
            .await
            .unwrap();
        for sql in [
            "INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('a','a@x.fr','a','i','s')",
            "INSERT INTO folders (id,account_id,path,name,role) VALUES (1,'a','INBOX','INBOX','inbox')",
            "INSERT INTO threads (id,account_id,subject,last_message_at) VALUES (1,'a','S','2026-03-02T10:00:00Z')",
            "INSERT INTO messages (id,account_id,folder_id,thread_id,uid,message_id,subject,from_addr,date,is_read) VALUES (1,'a',1,1,1,'m1','S','x@y.fr','2026-03-02T10:00:00Z',1)",
            "INSERT INTO messages (id,account_id,folder_id,thread_id,uid,message_id,subject,from_addr,date,is_read) VALUES (2,'a',1,1,2,'m2','S','x@y.fr','2026-03-02T11:00:00Z',0)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        (pool, 1)
    }

    /// Une ligne provisoire de « Envoyés » (UID négatif, pas encore sur le serveur) n'est jamais envoyée au serveur.
    #[tokio::test]
    async fn provisional_sent_row_is_never_targeted() {
        let (pool, folder) = setup().await;
        sqlx::query("INSERT INTO messages (id,account_id,folder_id,thread_id,uid,message_id,subject,from_addr,date,is_read) VALUES (3,'a',1,1,-1,'m3','S','a@x.fr','2026-03-02T12:00:00Z',0)")
            .execute(&pool)
            .await
            .unwrap();
        let moved = Action::Move {
            folder_id: folder,
            to: ServerDestination::Archive.into(),
        };
        let ids: Vec<i64> = targets(&pool, 1, moved)
            .await
            .unwrap()
            .iter()
            .map(|t| t.uid)
            .collect();
        assert_eq!(ids, [1, 2]);
    }

    /// Conversation réduite à la ligne provisoire : l'action dit pourquoi elle ne fait rien, au lieu de réussir à vide.
    #[tokio::test]
    async fn action_on_provisional_only_thread_says_so() {
        let (pool, _) = setup().await;
        for sql in [
            "INSERT INTO threads (id,account_id,subject,last_message_at) VALUES (2,'a','T','2026-03-02T10:00:00Z')",
            "INSERT INTO messages (id,account_id,folder_id,thread_id,uid,message_id,subject,from_addr,date,is_read) VALUES (9,'a',1,2,-4,'m9','T','a@x.fr','2026-03-02T12:00:00Z',1)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        let err = apply(&pool, 2, Action::SetRead(false)).await.unwrap_err();
        assert!(
            matches!(&err, AppError::Invalid(m) if m.code == "actions.copy_pending"),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn only_messages_that_differ_are_targeted() {
        let (pool, folder) = setup().await;
        assert_eq!(
            targets(&pool, 1, Action::SetRead(true))
                .await
                .unwrap()
                .len(),
            1,
            "seul le non lu change"
        );
        assert_eq!(
            targets(&pool, 1, Action::SetRead(false))
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            targets(
                &pool,
                1,
                Action::Move {
                    folder_id: folder,
                    to: ServerDestination::Archive.into()
                }
            )
            .await
            .unwrap()
            .len(),
            2
        );
        assert_eq!(
            targets(
                &pool,
                1,
                Action::Move {
                    folder_id: 99,
                    to: ServerDestination::Archive.into()
                }
            )
            .await
            .unwrap()
            .len(),
            0
        );
    }

    #[tokio::test]
    async fn local_read_star_and_archive_refresh_aggregates() {
        let (pool, folder) = setup().await;
        let t = targets(&pool, 1, Action::SetRead(true)).await.unwrap();
        apply_local(&pool, 1, &t, Action::SetRead(true))
            .await
            .unwrap();
        let (unread, folder_unread): (i64, i64) =
            sqlx::query_as("SELECT (SELECT unread_count FROM threads WHERE id=1), (SELECT unread_count FROM folders WHERE id=1)").fetch_one(&pool).await.unwrap();
        assert_eq!((unread, folder_unread), (0, 0));

        let t = targets(&pool, 1, Action::SetStarred(true)).await.unwrap();
        apply_local(&pool, 1, &t, Action::SetStarred(true))
            .await
            .unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT is_starred FROM threads WHERE id=1")
                .fetch_one(&pool)
                .await
                .unwrap()
        );

        let a = Action::Move {
            folder_id: folder,
            to: ServerDestination::Archive.into(),
        };
        let t = targets(&pool, 1, a).await.unwrap();
        apply_local(&pool, 1, &t, a).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM threads")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0,
            "conversation vide supprimée"
        );
    }

    #[tokio::test]
    async fn chosen_folder_must_belong_to_the_account() {
        let (pool, _) = setup().await;
        for sql in [
            "INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('b','b@x.fr','b','i','s')",
            "INSERT INTO folders (id,account_id,path,name) VALUES (2,'a','Projets/2026','2026')",
            "INSERT INTO folders (id,account_id,path,name) VALUES (3,'b','Projets','Projets')",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        assert_eq!(
            folder_place(&pool, "a", 2).await.unwrap().path,
            "Projets/2026"
        );
        for id in [3, 99] {
            assert!(
                matches!(folder_place(&pool, "a", id).await, Err(AppError::Invalid(m)) if m.code == "actions.folder_other_account")
            );
        }
    }

    /// Étape de l'action pour la conversation 1 (dans INBOX), exécutée sur `remote`.
    async fn run_on(remote: &mut Remote, pool: &SqlitePool, action: Action) -> Result<()> {
        let t = targets(pool, 1, action).await?;
        let group: Vec<&Target> = t.iter().collect();
        plan(pool, "a", &group, action)
            .await?
            .run(remote, pool, "a")
            .await
    }

    /// Dialogue IMAP réel (Dovecot) : déplacement vers un dossier personnel imbriqué, choisi par son identifiant.
    /// Lancer : `scripts/imap-test-server.sh start` puis
    /// `ENVELOPE_TEST_IMAP=127.0.0.1:3143 cargo test -p envelope dossier_choisi -- --ignored`.
    #[tokio::test]
    #[ignore = "demande un serveur IMAP : ENVELOPE_TEST_IMAP=hôte:port (scripts/imap-test-server.sh)"]
    async fn deplacement_vers_un_dossier_choisi_sur_serveur_reel() {
        let mut remote = Remote::Imap(sessions::detached(imap::test_session().await));
        let (pool, inbox) = setup().await;
        sqlx::query(
            "INSERT INTO folders (id,account_id,path,name) VALUES (2,'a','Projets/2026','2026')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let session = remote.imap();
        session.create("Projets/2026").await.unwrap();
        session
            .append(
                "INBOX",
                None,
                None,
                b"From: a@x.fr\r\nSubject: S\r\nMessage-ID: <m@x>\r\n\r\ncorps",
            )
            .await
            .unwrap();
        let to = Action::Move {
            folder_id: inbox,
            to: MoveTarget::Folder(2),
        };
        run_on(&mut remote, &pool, to).await.unwrap();
        let session = remote.imap();
        assert_eq!(session.select("INBOX").await.unwrap().exists, 0);
        assert_eq!(session.select("Projets/2026").await.unwrap().exists, 1);
    }

    /// Copier (libellé Gmail) : le message reste dans INBOX, un exemplaire arrive dans le dossier choisi.
    #[tokio::test]
    #[ignore = "demande un serveur IMAP : ENVELOPE_TEST_IMAP=hôte:port (scripts/imap-test-server.sh)"]
    async fn copie_vers_un_dossier_sur_serveur_reel() {
        let mut remote = Remote::Imap(sessions::detached(imap::test_session().await));
        let (pool, inbox) = setup().await;
        sqlx::query(
            "INSERT INTO folders (id,account_id,path,name) VALUES (2,'a','Factures','Factures')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let session = remote.imap();
        session.create("Factures").await.unwrap();
        session
            .append(
                "INBOX",
                None,
                None,
                b"From: a@x.fr\r\nSubject: S\r\n\r\ncorps",
            )
            .await
            .unwrap();
        let copy = Action::Copy {
            folder_id: inbox,
            to: 2,
        };
        run_on(&mut remote, &pool, copy).await.unwrap();
        let same = Action::Copy {
            folder_id: inbox,
            to: inbox,
        };
        assert!(run_on(&mut remote, &pool, same).await.is_err()); // déjà dans ce dossier
        let session = remote.imap();
        assert_eq!(session.select("INBOX").await.unwrap().exists, 1);
        assert_eq!(session.select("Factures").await.unwrap().exists, 1);
    }

    /// Une copie ne retire rien de la base : les messages d'origine restent, la copie viendra de la synchro.
    #[tokio::test]
    async fn copy_keeps_local_rows() {
        let (pool, inbox) = setup().await;
        let copy = Action::Copy {
            folder_id: inbox,
            to: 2,
        };
        let t = targets(&pool, 1, copy).await.unwrap();
        assert_eq!(t.len(), 2);
        apply_local(&pool, 1, &t, copy).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE folder_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
    }

    #[tokio::test]
    async fn destination_is_found_by_role() {
        use ServerDestination::*;
        let (pool, _) = setup().await;
        assert!(destination(&pool, "a", Archive).await.unwrap().is_none());
        sqlx::query("INSERT INTO folders (account_id,path,name,role) VALUES ('a','[Gmail]/All Mail','All Mail','all')").execute(&pool).await.unwrap();
        assert_eq!(
            destination(&pool, "a", Archive)
                .await
                .unwrap()
                .map(|p| p.path)
                .as_deref(),
            Some("[Gmail]/All Mail")
        );
        sqlx::query("INSERT INTO folders (account_id,path,name,role) VALUES ('a','Archive','Archive','archive')").execute(&pool).await.unwrap();
        assert_eq!(
            destination(&pool, "a", Archive)
                .await
                .unwrap()
                .map(|p| p.path)
                .as_deref(),
            Some("Archive"),
            "le dossier d'archive prime sur « Tous les messages »"
        );
        assert!(destination(&pool, "a", Trash).await.unwrap().is_none());
        sqlx::query("INSERT INTO folders (account_id,path,name,role) VALUES ('a','Corbeille','Corbeille','trash')").execute(&pool).await.unwrap();
        assert_eq!(
            destination(&pool, "a", Trash)
                .await
                .unwrap()
                .map(|p| p.path)
                .as_deref(),
            Some("Corbeille")
        );
        assert!(destination(&pool, "a", Junk).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn delete_only_targets_trash_and_junk() {
        let (pool, inbox) = setup().await;
        assert!(
            targets(&pool, 1, Action::Delete { folder_id: inbox })
                .await
                .unwrap()
                .is_empty(),
            "la boîte de réception n'est jamais supprimable d'un geste"
        );
        sqlx::query("INSERT INTO folders (id,account_id,path,name,role) VALUES (7,'a','Trash','Trash','trash')").execute(&pool).await.unwrap();
        sqlx::query("UPDATE messages SET folder_id = 7 WHERE id = 2")
            .execute(&pool)
            .await
            .unwrap();
        let t = targets(&pool, 1, Action::Delete { folder_id: 7 })
            .await
            .unwrap();
        assert_eq!(t.iter().map(|m| m.id).collect::<Vec<_>>(), vec![2]);
    }

    #[tokio::test]
    async fn empty_folder_refuses_other_boxes() {
        let (pool, inbox) = setup().await;
        assert!(empty_folder(&pool, inbox).await.is_err());
        assert!(empty_folder(&pool, 999).await.is_err());
    }
}

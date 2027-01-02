//! Dossiers personnels : créer, renommer, supprimer — sur cet ordinateur (`local`) ou sur le serveur du compte (IMAP ou
//! JMAP : les règles de nom diffèrent, la base suit de la même façon).
//!
//! Côté serveur, seuls les dossiers sans rôle (ni réception, ni envoyés, ni corbeille…) se renomment ou se suppriment,
//! et un dossier ne se supprime que vide et sans sous-dossier : DELETE efface les messages pour de bon.
//! Tout ce qui se vérifie en base l'est avant de toucher au serveur ; la base est ensuite mise à jour aussitôt
//! (l'interface suit sans attendre), la synchro suivante la recale si le serveur a fait autrement.

use std::collections::HashSet;

use envelope_core::kinds::Protocol;
use envelope_core::role::FolderRole;
use sqlx::SqlitePool;
use tokio::sync::Mutex;

use crate::error::{AppError, Result};
use crate::mail::account::LOCAL_ID;
use crate::mail::imap::{self, ImapSession};
use crate::mail::remote::Remote;
use crate::mail::sync::{decode_mutf7, upsert_folder};
use crate::mail::{ingest, jmap, local};

pub(crate) const MAX_NAME: usize = 80;

/// Nom saisi, sans espaces autour : 1 à `MAX_NAME` caractères, ni caractère de contrôle ni aucun de `forbidden`.
pub(crate) fn clean_name(name: &str, forbidden: &[&str]) -> Result<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME
        || name.chars().any(char::is_control)
        || forbidden.iter().any(|c| name.contains(c))
    {
        return Err(invalid_name(forbidden));
    }
    Ok(name.to_string())
}

fn invalid_name(forbidden: &[&str]) -> AppError {
    AppError::Invalid(msg!(
        "folders.invalid_name",
        "invalid folder name: 1 to {max} characters, without {chars}",
        max = MAX_NAME,
        chars = forbidden.join(" ")
    ))
}

/// Nom pour le serveur, encodé en UTF-7 modifié. Refusés en plus : le délimiteur de hiérarchie (créerait des niveaux
/// en douce), les jokers de LIST (`%`, `*`) et « INBOX ».
fn server_name(name: &str, delimiter: Option<&str>) -> Result<String> {
    let mut forbidden = vec!["%", "*"];
    forbidden.extend(delimiter);
    let name = clean_name(name, &forbidden)?;
    if name.eq_ignore_ascii_case("INBOX") {
        return Err(invalid_name(&forbidden));
    }
    Ok(utf7_imap::encode_utf7_imap(name))
}

#[derive(sqlx::FromRow)]
struct Folder {
    account_id: String,
    path: String,
    role: Option<FolderRole>,
    delimiter: Option<String>,
    /// Boîte JMAP ; `None` en IMAP.
    remote_id: Option<String>,
}

impl Folder {
    fn delimiter(&self) -> Option<&str> {
        imap::hierarchy(self.delimiter.as_deref())
    }

    /// Préfixe des chemins de ses sous-dossiers (`Projets/`), s'il peut en avoir.
    fn children_prefix(&self) -> Option<String> {
        self.delimiter().map(|d| format!("{}{d}", self.path))
    }
}

/// Condition SQL « dossier du compte ?1 dont le chemin commence par ?2 » (chemins IMAP en ASCII : UTF-7 modifié).
macro_rules! under_prefix {
    () => {
        "account_id = ?1 AND substr(path, 1, length(?2)) = ?2"
    };
}

async fn folder(pool: &SqlitePool, folder_id: i64) -> Result<Folder> {
    sqlx::query_as("SELECT account_id, path, role, delimiter, remote_id FROM folders WHERE id = ?")
        .bind(folder_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AppError::NotFound(msg!(
                "not_found.folder",
                "folder not found: {id}",
                id = folder_id
            ))
        })
}

/// Dossier du serveur que l'on peut renommer ou supprimer : pas un dossier à rôle.
fn ensure_personal(f: &Folder) -> Result<()> {
    if f.role.is_some() {
        return Err(AppError::Invalid(msg!(
            "folders.special",
            "this mailbox is managed by the server: it can't be renamed or deleted"
        )));
    }
    Ok(())
}

fn no_hierarchy() -> AppError {
    AppError::Invalid(msg!(
        "folders.no_hierarchy",
        "this folder can't contain subfolders"
    ))
}

async fn ensure_free(pool: &SqlitePool, account_id: &str, path: &str) -> Result<()> {
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM folders WHERE account_id = ? AND path = ?)",
    )
    .bind(account_id)
    .bind(path)
    .fetch_one(pool)
    .await?;
    if taken {
        return Err(AppError::Invalid(msg!(
            "folders.exists",
            "a folder with this name already exists here"
        )));
    }
    Ok(())
}

/// Création préparée d'après la base : chemin et délimiteur ; `top_level` : dossiers connus du compte (chemin,
/// délimiteur), pour le repli sous `INBOX.` d'un dossier de premier niveau.
struct NewFolder {
    account_id: String,
    path: String,
    delimiter: Option<String>,
    top_level: Option<Vec<(String, Option<String>)>>,
    /// JMAP : boîte parente et nom tel quel.
    mailbox: Option<(Option<String>, String)>,
}

async fn plan_create(
    pool: &SqlitePool,
    account_id: &str,
    parent_id: Option<i64>,
    name: &str,
) -> Result<NewFolder> {
    let plan = match parent_id {
        Some(id) => {
            let p = folder(pool, id).await?;
            if p.account_id != account_id {
                return Err(AppError::Invalid(msg!(
                    "folders.other_account",
                    "this folder belongs to another account"
                )));
            }
            let d = p.delimiter().ok_or_else(no_hierarchy)?;
            NewFolder {
                account_id: account_id.to_string(),
                path: format!("{}{d}{}", p.path, server_name(name, Some(d))?),
                delimiter: Some(d.to_string()),
                top_level: None,
                mailbox: None,
            }
        }
        None => {
            // Délimiteur et espace de noms (`INBOX.`) déduits des dossiers déjà synchronisés : pas de LIST complet.
            let existing: Vec<(String, Option<String>)> =
                sqlx::query_as("SELECT path, delimiter FROM folders WHERE account_id = ?")
                    .bind(account_id)
                    .fetch_all(pool)
                    .await?;
            let delimiter = existing
                .iter()
                .find_map(|(_, d)| imap::hierarchy(d.as_deref()))
                .map(str::to_string);
            let leaf = server_name(name, delimiter.as_deref())?;
            let path = imap::new_folder_path(
                existing.iter().map(|(p, d)| (p.as_str(), d.as_deref())),
                &leaf,
            );
            NewFolder {
                account_id: account_id.to_string(),
                path,
                delimiter,
                top_level: Some(existing),
                mailbox: None,
            }
        }
    };
    ensure_free(pool, account_id, &plan.path).await?;
    Ok(plan)
}

async fn run_create(session: &mut ImapSession, pool: &SqlitePool, plan: NewFolder) -> Result<i64> {
    let path = match &plan.top_level {
        Some(existing) => {
            let existing = existing.iter().map(|(p, d)| (p.as_str(), d.as_deref()));
            imap::create_top_level(session, plan.path, existing).await?
        }
        None => {
            session.create(&plan.path).await?;
            let _ = session.subscribe(&plan.path).await; // non bloquant, comme `create_top_level`
            plan.path
        }
    };
    upsert_folder(
        pool,
        &plan.account_id,
        &path,
        None,
        plan.delimiter.as_deref(),
    )
    .await
}

/// Crée `name` dans le compte (sous `parent_id` s'il est donné) ; retourne l'identifiant du dossier.
/// `actions` : verrou des actions sur le serveur, pris seulement pour un dossier du serveur.
pub async fn create(
    pool: &SqlitePool,
    actions: &Mutex<()>,
    account_id: &str,
    parent_id: Option<i64>,
    name: &str,
) -> Result<i64> {
    if account_id == LOCAL_ID {
        return match parent_id {
            None => local::create_folder(pool, name).await,
            Some(_) => Err(no_hierarchy()),
        };
    }
    let protocol = crate::mail::account::get(pool, account_id).await?.protocol;
    // Tout ce qui se vérifie en base, avant de toucher au serveur.
    let plan = match protocol {
        Protocol::Imap => plan_create(pool, account_id, parent_id, name).await?,
        _ => plan_mailbox(pool, account_id, parent_id, name, protocol).await?,
    };
    let _guard = actions.lock().await;
    let mut remote = Remote::open(pool, account_id).await?;
    let r = match &mut remote {
        Remote::Imap(s) => run_create(s, pool, plan).await,
        remote => run_mailbox(remote, pool, plan).await,
    };
    remote.release(); // un refus du serveur (NO) laisse la session utilisable
    r
}

/// Dossier à créer hors IMAP, parent désigné par son identifiant : boîte JMAP ou dossier Graph (nom libre, le chemin
/// l'échappe), libellé Gmail (le chemin est le nom complet du libellé : « / » y créerait des niveaux, il est refusé).
async fn plan_mailbox(
    pool: &SqlitePool,
    account_id: &str,
    parent_id: Option<i64>,
    name: &str,
    protocol: Protocol,
) -> Result<NewFolder> {
    let (leaf, name) = remote_leaf(name, protocol)?;
    let (path, parent) = match parent_id {
        Some(id) => {
            let p = folder(pool, id).await?;
            if p.account_id != account_id {
                return Err(AppError::Invalid(msg!(
                    "folders.other_account",
                    "this folder belongs to another account"
                )));
            }
            let parent = p.remote_id.ok_or_else(no_hierarchy)?;
            (format!("{}{}{leaf}", p.path, jmap::DELIMITER), Some(parent))
        }
        None => (leaf, None),
    };
    ensure_free(pool, account_id, &path).await?;
    Ok(NewFolder {
        account_id: account_id.to_string(),
        path,
        delimiter: Some(jmap::DELIMITER.to_string()),
        top_level: None,
        mailbox: Some((parent, name)),
    })
}

async fn run_mailbox(remote: &mut Remote, pool: &SqlitePool, plan: NewFolder) -> Result<i64> {
    let (parent, name) = plan.mailbox.as_ref().ok_or_else(no_hierarchy)?;
    let id = match remote {
        Remote::Jmap(c) => c.create_mailbox(parent.as_deref(), name, None).await?,
        Remote::Graph(c) => c.create_folder(parent.as_deref(), name).await?,
        Remote::Gmail(c) => c.create_label(&plan.path).await?,
        Remote::Imap(_) => return Err(no_hierarchy()),
    };
    Ok(sqlx::query_scalar(
        "INSERT INTO folders (account_id, path, name, delimiter, remote_id) VALUES (?,?,?,?,?) RETURNING id",
    )
    .bind(&plan.account_id)
    .bind(&plan.path)
    .bind(name)
    .bind(&plan.delimiter)
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// Dossier désigné par un identifiant (hors IMAP) : dernier niveau du chemin et nom affiché. Libellé Gmail : le nom tel
/// quel, sans « / » (voir `plan_mailbox`) ; ailleurs, le nom échappé.
fn remote_leaf(name: &str, protocol: Protocol) -> Result<(String, String)> {
    if protocol == Protocol::Gmail {
        let name = clean_name(name, &[jmap::DELIMITER])?;
        return Ok((name.clone(), name));
    }
    let name = clean_name(name, &[])?;
    Ok((jmap::escape(&name), name))
}

/// Renommage préparé : chemins avant et après (même parent), et nom affiché après.
struct Rename {
    from: String,
    to: String,
    name: String,
}

async fn plan_rename(
    pool: &SqlitePool,
    f: &Folder,
    name: &str,
    protocol: Protocol,
) -> Result<Option<Rename>> {
    ensure_personal(f)?;
    let (parent, _) = imap::split(&f.path, f.delimiter());
    let (leaf, name) = if f.remote_id.is_some() {
        remote_leaf(name, protocol)?
    } else {
        let leaf = server_name(name, f.delimiter())?;
        let name = decode_mutf7(&leaf);
        (leaf, name)
    };
    let to = format!("{parent}{leaf}");
    if to == f.path {
        return Ok(None);
    }
    ensure_free(pool, &f.account_id, &to).await?;
    Ok(Some(Rename {
        from: f.path.clone(),
        to,
        name,
    }))
}

/// Sur le serveur (RENAME emporte les sous-dossiers ; une boîte JMAP garde ses enfants), puis en base.
async fn run_rename(
    remote: &mut Remote,
    pool: &SqlitePool,
    folder_id: i64,
    f: &Folder,
    r: Rename,
) -> Result<()> {
    match remote {
        Remote::Imap(session) => {
            session.rename(&r.from, &r.to).await?;
            // Abonnements : non bloquants (le serveur peut les avoir suivis lui-même).
            let _ = session.unsubscribe(&r.from).await;
            let _ = session.subscribe(&r.to).await;
        }
        Remote::Jmap(c) => {
            let id = f.remote_id.as_deref().ok_or_else(no_hierarchy)?;
            c.rename_mailbox(id, &r.name).await?;
        }
        Remote::Graph(c) => {
            let id = f.remote_id.as_deref().ok_or_else(no_hierarchy)?;
            c.rename_folder(id, &r.name).await?;
        }
        Remote::Gmail(c) => {
            let id = f.remote_id.as_deref().ok_or_else(no_hierarchy)?;
            c.rename_label_tree(id, &r.from, &r.to).await?;
        }
    }
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE folders SET path = ?, name = ? WHERE id = ?")
        .bind(&r.to)
        .bind(&r.name)
        .bind(folder_id)
        .execute(&mut *tx)
        .await?;
    if let (Some(old), Some(d)) = (f.children_prefix(), f.delimiter()) {
        sqlx::query(concat!(
            "UPDATE folders SET path = ?3 || substr(path, length(?2) + 1) WHERE ",
            under_prefix!()
        ))
        .bind(&f.account_id)
        .bind(old)
        .bind(format!("{}{d}", r.to))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Renomme le dossier sur place (même parent) ; ses sous-dossiers suivent, sur le serveur comme en base.
pub async fn rename(
    pool: &SqlitePool,
    actions: &Mutex<()>,
    folder_id: i64,
    name: &str,
) -> Result<()> {
    let f = folder(pool, folder_id).await?;
    if f.account_id == LOCAL_ID {
        return local::rename_folder(pool, folder_id, name).await;
    }
    let protocol = crate::mail::account::get(pool, &f.account_id)
        .await?
        .protocol;
    let Some(plan) = plan_rename(pool, &f, name, protocol).await? else {
        return Ok(());
    };
    let _guard = actions.lock().await;
    let mut remote = Remote::open(pool, &f.account_id).await?;
    let r = run_rename(&mut remote, pool, folder_id, &f, plan).await;
    remote.release();
    r
}

async fn check_delete(pool: &SqlitePool, f: &Folder) -> Result<()> {
    ensure_personal(f)?;
    let Some(prefix) = f.children_prefix() else {
        return Ok(());
    };
    let has_children: bool = sqlx::query_scalar(concat!(
        "SELECT EXISTS(SELECT 1 FROM folders WHERE ",
        under_prefix!(),
        ")"
    ))
    .bind(&f.account_id)
    .bind(prefix)
    .fetch_one(pool)
    .await?;
    if has_children {
        return Err(AppError::Invalid(msg!(
            "folders.has_children",
            "this folder contains subfolders: delete them first"
        )));
    }
    Ok(())
}

/// Vérifie sur le serveur qu'il est vide (la base peut être en retard), le supprime, puis l'enlève de la base.
async fn run_delete(
    remote: &mut Remote,
    pool: &SqlitePool,
    folder_id: i64,
    f: &Folder,
) -> Result<()> {
    match remote {
        Remote::Imap(session) => {
            ensure_empty(i64::from(
                session.status(&f.path, "(MESSAGES)").await?.exists,
            ))?;
            session.delete(&f.path).await?;
            let _ = session.unsubscribe(&f.path).await;
        }
        // Le serveur refuse lui-même une boîte qui contient des messages.
        Remote::Jmap(c) => {
            let id = f.remote_id.as_deref().ok_or_else(no_hierarchy)?;
            c.destroy_mailbox(id).await?;
        }
        // Graph et Gmail supprimeraient un dossier plein (messages mis à la corbeille, ou libellé retiré) : vérifié ici.
        Remote::Graph(c) => {
            let id = f.remote_id.as_deref().ok_or_else(no_hierarchy)?;
            ensure_empty(c.folder_total(id).await?)?;
            c.delete_folder(id).await?;
        }
        Remote::Gmail(c) => {
            let id = f.remote_id.as_deref().ok_or_else(no_hierarchy)?;
            ensure_empty(c.label_total(id).await?)?;
            c.delete_label(id).await?;
        }
    }
    // Lignes restées en base (dossier vidé ailleurs depuis la synchro) : parties en cascade, conversations recalculées.
    let threads: HashSet<i64> = sqlx::query_scalar(
        "SELECT DISTINCT thread_id FROM messages WHERE folder_id = ? AND thread_id IS NOT NULL",
    )
    .bind(folder_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    sqlx::query("DELETE FROM folders WHERE id = ?")
        .bind(folder_id)
        .execute(pool)
        .await?;
    ingest::refresh_threads(pool, &threads).await
}

/// Un dossier à supprimer doit être vide (selon le serveur : la base peut être en retard).
fn ensure_empty(count: i64) -> Result<()> {
    if count > 0 {
        return Err(AppError::Invalid(msg!(
            "local.folder_not_empty",
            "this folder contains {count} messages: empty it first",
            count = count
        )));
    }
    Ok(())
}

/// Supprime le dossier s'il est vide (sur le serveur, pas seulement en base) et sans sous-dossier.
pub async fn delete(pool: &SqlitePool, actions: &Mutex<()>, folder_id: i64) -> Result<()> {
    let f = folder(pool, folder_id).await?;
    if f.account_id == LOCAL_ID {
        return local::delete_folder(pool, folder_id).await;
    }
    check_delete(pool, &f).await?;
    let _guard = actions.lock().await;
    let mut remote = Remote::open(pool, &f.account_id).await?;
    let r = run_delete(&mut remote, pool, folder_id, &f).await;
    remote.release();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::TryStreamExt;

    #[test]
    fn nom_de_dossier_serveur() {
        assert_eq!(server_name("  Projets ", Some(".")).unwrap(), "Projets");
        assert_eq!(server_name("Été", Some("/")).unwrap(), "&AMk-t&AOk-");
        for bad in [
            "",
            "  ",
            "a.b",
            "50%",
            "a*",
            "inbox",
            "a\nb",
            &"x".repeat(81),
        ] {
            assert!(server_name(bad, Some(".")).is_err(), "{bad:?}");
        }
        assert!(server_name("a.b", None).is_ok()); // espace de noms plat : le point n'a rien de spécial
    }

    /// Créer, renommer (les sous-dossiers suivent), refuser de supprimer un dossier non vide ou parent, supprimer.
    /// `ENVELOPE_TEST_IMAP=127.0.0.1:3143 cargo test -p envelope dossiers_sur_serveur_reel -- --ignored`.
    #[tokio::test]
    #[ignore = "demande un serveur IMAP : ENVELOPE_TEST_IMAP=hôte:port (scripts/imap-test-server.sh)"]
    async fn dossiers_sur_serveur_reel() {
        let mut r = Remote::Imap(crate::mail::sessions::detached(imap::test_session().await));
        let pool = crate::db::init_memory().await.unwrap();
        let inbox: i64 = {
            sqlx::query("INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('a','a@x.fr','a','i','s')")
                .execute(&pool)
                .await
                .unwrap();
            // Comme après une synchro : le délimiteur du serveur (Dovecot : « / ») est connu.
            sqlx::query_scalar("INSERT INTO folders (account_id,path,name,role,delimiter) VALUES ('a','INBOX','INBOX','inbox','/') RETURNING id")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        let path = |id: i64| {
            sqlx::query_scalar::<_, String>("SELECT path FROM folders WHERE id = ?")
                .bind(id)
                .fetch_one(&pool)
        };
        let create = async |s: &mut ImapSession, parent, name| {
            let plan = plan_create(&pool, "a", parent, name).await?;
            run_create(s, &pool, plan).await
        };
        let projets = create(r.imap(), None, "Projets").await.unwrap();
        let annee = create(r.imap(), Some(projets), "Été 2026").await.unwrap();
        assert_eq!(path(annee).await.unwrap(), "Projets/&AMk-t&AOk- 2026");
        assert!(create(r.imap(), None, "Projets").await.is_err()); // déjà là

        let f = folder(&pool, projets).await.unwrap();
        let plan = plan_rename(&pool, &f, "Clients", Protocol::Imap)
            .await
            .unwrap()
            .unwrap();
        run_rename(&mut r, &pool, projets, &f, plan).await.unwrap();
        assert_eq!(path(projets).await.unwrap(), "Clients");
        assert_eq!(path(annee).await.unwrap(), "Clients/&AMk-t&AOk- 2026");
        let on_server: Vec<String> = r
            .imap()
            .list(Some(""), Some("*"))
            .await
            .unwrap()
            .map_ok(|n| n.name().to_string())
            .try_collect()
            .await
            .unwrap();
        assert!(
            on_server.contains(&"Clients/&AMk-t&AOk- 2026".to_string()),
            "{on_server:?}"
        );
        assert!(!on_server.contains(&"Projets".to_string()));

        let parent = folder(&pool, projets).await.unwrap();
        assert!(check_delete(&pool, &parent).await.is_err()); // a un sous-dossier
        r.imap()
            .append(
                "Clients/&AMk-t&AOk- 2026",
                None,
                None,
                b"Subject: x\r\n\r\ncorps",
            )
            .await
            .unwrap();
        let child = folder(&pool, annee).await.unwrap();
        check_delete(&pool, &child).await.unwrap();
        assert!(run_delete(&mut r, &pool, annee, &child).await.is_err()); // pas vide sur le serveur
        r.imap().select("Clients/&AMk-t&AOk- 2026").await.unwrap();
        r.imap()
            .store("1:*", "+FLAGS (\\Deleted)")
            .await
            .unwrap()
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        r.imap()
            .expunge()
            .await
            .unwrap()
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        r.imap().select("INBOX").await.unwrap(); // Dovecot refuse de supprimer le dossier sélectionné
        run_delete(&mut r, &pool, annee, &child).await.unwrap();
        check_delete(&pool, &parent).await.unwrap();
        run_delete(&mut r, &pool, projets, &parent).await.unwrap();
        assert!(folder(&pool, projets).await.is_err());

        let inbox = folder(&pool, inbox).await.unwrap();
        assert!(plan_rename(&pool, &inbox, "Autre", Protocol::Imap)
            .await
            .is_err()); // dossier à rôle
    }
}

//! Côté base du moteur de synchro, commun aux carnets et aux agendas : collections d'un compte alignées sur celles
//! du serveur, changements de cet appareil à envoyer (éléments `dirty`, suppressions gardées), version du serveur
//! enregistrée. Chaque domaine décrit ses tables (`Tables`) et sa façon de lire et d'écrire un élément (`Domain`).
//!
//! Conflit (l'élément a changé des deux côtés) : le serveur l'emporte, comme chez Apple et Google.

use std::collections::{HashMap, HashSet};

use sqlx::{Acquire, Sqlite, SqliteConnection, SqlitePool};

use crate::error::{AppError, Result};

/// Tables d'un domaine. Noms constants, insérés dans les requêtes (`AssertSqlSafe`) : jamais une donnée.
pub struct Tables {
    /// Collections (carnets, agendas) : `id`, `name`, `remote_url`, `sync_token`, `read_only`, `sync_account_id`.
    pub collections: &'static str,
    /// Éléments : `id`, `uid`, `href`, `etag`, `dirty`, la colonne `parent` et le texte `body`.
    pub items: &'static str,
    /// Éléments supprimés sur cet appareil, pas encore sur le serveur : `parent`, `href`, `etag`.
    pub tombstones: &'static str,
    pub parent: &'static str,
    pub body: &'static str,
}

/// Ce qu'un domaine sait faire de ses éléments.
pub trait Domain {
    const TABLES: Tables;
    type Item;
    /// Élément lu du serveur : UID (à défaut, l'adresse en tient lieu), élément, texte tel qu'il serait enregistré.
    /// `None` : illisible, ou rien que ce domaine garde (ex. un agenda de tâches).
    fn parse(text: &str, href: &str) -> Option<(String, Self::Item, String)>;
    /// Enregistre l'élément (à la place de `existing`, s'il est donné) et son index ; rend son identifiant.
    async fn write(
        conn: &mut SqliteConnection,
        collection: i64,
        existing: Option<i64>,
        uid: &str,
        item: &Self::Item,
    ) -> Result<i64>;
    /// Après l'enregistrement d'une collection du serveur (`created` : nouvelle ici) : ce que le domaine en garde
    /// de plus (agendas : couleur, planification par le serveur).
    async fn collection_extra(
        _conn: &mut SqliteConnection,
        _id: i64,
        _remote: &RemoteCollection,
        _created: bool,
    ) -> Result<()> {
        Ok(())
    }
}

/// Collection telle que le serveur la décrit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCollection {
    /// Adresse (DAV), identifiant (JMAP, Graph).
    pub remote: String,
    pub name: Option<String>,
    pub read_only: bool,
    /// `#rrggbb`, pour les agendas.
    pub color: Option<String>,
    /// Le serveur envoie lui-même invitations et réponses (agendas).
    pub server_schedules: bool,
}

impl RemoteCollection {
    pub fn new(remote: impl Into<String>, name: Option<String>) -> Self {
        RemoteCollection {
            remote: remote.into(),
            name,
            read_only: false,
            color: None,
            server_schedules: false,
        }
    }
}

/// Collection locale d'un compte.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LocalCollection {
    pub id: i64,
    #[sqlx(rename = "remote_url")]
    pub remote: String,
    pub sync_token: Option<String>,
    pub read_only: bool,
}

/// Élément à envoyer au serveur.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Dirty {
    pub id: i64,
    pub uid: String,
    pub href: Option<String>,
    pub etag: Option<String>,
    pub body: String,
}

/// Tableau JSON (pour `json_each(?)` : une requête au lieu d'une par élément).
pub(crate) use crate::address_book::json;

/// Une collection (ou un service) en échec n'empêche pas les autres : l'échec est journalisé, le premier est rendu.
#[derive(Default)]
pub(crate) struct FirstError(Option<AppError>);

impl FirstError {
    pub fn note(&mut self, collection: i64, r: Result<()>) {
        if let Err(e) = r {
            tracing::warn!(collection, error = %e, "collection sync failed");
            self.keep(e);
        }
    }

    pub fn keep(&mut self, e: AppError) {
        self.0.get_or_insert(e);
    }

    pub fn finish(self) -> Result<()> {
        self.0.map_or(Ok(()), Err)
    }
}

/// Couleur du serveur ramenée à `#rrggbb` (Apple écrit `#rrggbbaa`).
pub(crate) fn color(c: &str) -> Option<String> {
    let c = c.trim().to_ascii_lowercase();
    let hex = c.strip_prefix('#')?;
    (matches!(hex.len(), 6 | 8) && hex.chars().all(|h| h.is_ascii_hexdigit()))
        .then(|| format!("#{}", &hex[..6]))
}

/// Aligne les collections locales du compte sur celles du serveur (ajout, nom, lecture seule, retrait).
pub async fn reconcile<D: Domain>(
    db: &SqlitePool,
    account_id: &str,
    remote: &[RemoteCollection],
) -> Result<Vec<LocalCollection>> {
    let t = &D::TABLES;
    let c = t.collections;
    let mut tx = db.begin().await?;
    let known: Vec<(i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, remote_url FROM {c} WHERE sync_account_id = ? AND remote_url IS NOT NULL"
    )))
    .bind(account_id)
    .fetch_all(&mut *tx)
    .await?;
    let wanted: HashSet<&str> = remote.iter().map(|b| b.remote.as_str()).collect();
    for (id, url) in &known {
        if !wanted.contains(url.as_str()) {
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {c} WHERE id = ?")))
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    }
    for b in remote {
        let name = b.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let (id, created) = match known.iter().find(|(_, url)| url == &b.remote) {
            Some((id, _)) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE {c} SET name = ?, read_only = ? WHERE id = ?"
                )))
                .bind(name)
                .bind(b.read_only)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                (*id, false)
            }
            None => {
                let id = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO {c} (name, read_only, sync_account_id, remote_url) VALUES (?, ?, ?, ?)"
                )))
                .bind(name)
                .bind(b.read_only)
                .bind(account_id)
                .bind(&b.remote)
                .execute(&mut *tx)
                .await?
                .last_insert_rowid();
                (id, true)
            }
        };
        D::collection_extra(&mut tx, id, b, created).await?;
    }
    let list = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, remote_url, sync_token, read_only FROM {c} \
         WHERE sync_account_id = ? AND remote_url IS NOT NULL ORDER BY id"
    )))
    .bind(account_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(list)
}

pub async fn set_token<D: Domain>(db: &SqlitePool, id: i64, token: Option<&str>) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET sync_token = ? WHERE id = ?",
        D::TABLES.collections
    )))
    .bind(token)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Même jeton pour toutes les collections du compte (JMAP : un état pour tous les éléments).
pub async fn set_account_token<D: Domain>(
    db: &SqlitePool,
    account_id: &str,
    token: &str,
) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET sync_token = ? WHERE sync_account_id = ?",
        D::TABLES.collections
    )))
    .bind(token)
    .bind(account_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Le serveur refuse les écritures dans cette collection : elle passe en lecture seule, ses éléments reprennent la
/// version du serveur à la prochaine lecture.
pub async fn mark_read_only<D: Domain>(db: &SqlitePool, id: i64) -> Result<()> {
    let t = &D::TABLES;
    let mut tx = db.begin().await?;
    for q in [
        format!("UPDATE {} SET read_only = 1 WHERE id = ?", t.collections),
        format!(
            "UPDATE {} SET dirty = 0, etag = NULL WHERE {} = ?",
            t.items, t.parent
        ),
        format!("DELETE FROM {} WHERE {} = ?", t.tombstones, t.parent),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(q))
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn dirty<D: Domain>(db: &SqlitePool, id: i64) -> Result<Vec<Dirty>> {
    let t = &D::TABLES;
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, uid, href, etag, {} AS body FROM {} WHERE {} = ? AND dirty = 1 ORDER BY id",
        t.body, t.items, t.parent
    )))
    .bind(id)
    .fetch_all(db)
    .await?)
}

pub async fn tombstones<D: Domain>(
    db: &SqlitePool,
    id: i64,
) -> Result<Vec<(String, Option<String>)>> {
    let t = &D::TABLES;
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT href, etag FROM {} WHERE {} = ?",
        t.tombstones, t.parent
    )))
    .bind(id)
    .fetch_all(db)
    .await?)
}

pub async fn forget_tombstone<D: Domain>(db: &SqlitePool, id: i64, href: &str) -> Result<()> {
    let t = &D::TABLES;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {} WHERE {} = ? AND href = ?",
        t.tombstones, t.parent
    )))
    .bind(id)
    .bind(href)
    .execute(db)
    .await?;
    Ok(())
}

/// L'élément envoyé est sur le serveur. Modifié entre-temps sur cet appareil, il reste à envoyer.
pub async fn pushed<D: Domain>(
    db: &SqlitePool,
    d: &Dirty,
    href: &str,
    etag: Option<&str>,
) -> Result<()> {
    let t = &D::TABLES;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET href = ?, etag = ?, dirty = CASE WHEN {} = ? THEN 0 ELSE 1 END WHERE id = ?",
        t.items, t.body
    )))
    .bind(href)
    .bind(etag)
    .bind(&d.body)
    .bind(d.id)
    .execute(db)
    .await?;
    Ok(())
}

/// Conflit : l'élément a changé sur le serveur depuis la dernière lecture. Il n'est plus envoyé ; la lecture qui
/// suit reprend la version du serveur (étiquette oubliée : elle diffère forcément).
pub async fn conflict<D: Domain>(db: &SqlitePool, item_id: i64) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET dirty = 0, etag = NULL WHERE id = ?",
        D::TABLES.items
    )))
    .bind(item_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Étiquettes des éléments connus de la collection (adresse → étiquette).
pub async fn known<D: Domain>(db: &SqlitePool, id: i64) -> Result<HashMap<String, Option<String>>> {
    let t = &D::TABLES;
    Ok(
        sqlx::query_as::<_, (String, Option<String>)>(sqlx::AssertSqlSafe(format!(
            "SELECT href, etag FROM {} WHERE {} = ? AND href IS NOT NULL",
            t.items, t.parent
        )))
        .bind(id)
        .fetch_all(db)
        .await?
        .into_iter()
        .collect(),
    )
}

/// Enregistre la version du serveur d'un élément. Rend `false` s'il est illisible (ignoré). Un élément modifié sur
/// cet appareil depuis l'envoi garde sa version (il partira à la prochaine synchro). Les appelants regroupent un lot
/// d'éléments dans une transaction.
pub async fn store_remote<'c, D: Domain>(
    conn: impl Acquire<'c, Database = Sqlite>,
    collection: i64,
    href: &str,
    etag: Option<&str>,
    text: &str,
) -> Result<bool> {
    let Some((uid, item, canonical)) = D::parse(text, href) else {
        return Ok(false);
    };
    let t = &D::TABLES;
    let mut tx = conn.begin().await?;
    let existing: Option<(i64, bool, String, String)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT id, dirty, uid, {body} FROM {items} WHERE {parent} = ?1 AND (href = ?2 OR uid = ?3) \
             ORDER BY href = ?2 DESC LIMIT 1",
            body = t.body,
            items = t.items,
            parent = t.parent
        )))
        .bind(collection)
        .bind(href)
        .bind(&uid)
        .fetch_optional(&mut *tx)
        .await?;
    let id = match existing {
        Some((_, true, ..)) => return Ok(true),
        // Inchangé (relecture complète) : rien à réécrire (index, date de mise à jour).
        Some((id, false, _, stored)) if stored == canonical => id,
        Some((id, false, old_uid, _)) if old_uid != uid => {
            // Même adresse, autre UID : l'ancien élément est remplacé par le nouveau.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {} WHERE id = ?",
                t.items
            )))
            .bind(id)
            .execute(&mut *tx)
            .await?;
            D::write(&mut tx, collection, None, &uid, &item).await?
        }
        _ => D::write(&mut tx, collection, existing.map(|e| e.0), &uid, &item).await?,
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET href = ?, etag = ?, dirty = 0 WHERE id = ?",
        t.items
    )))
    .bind(href)
    .bind(etag)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Éléments supprimés sur le serveur (ceux modifiés depuis sur cet appareil restent, et y seront recréés).
pub async fn drop_remote<'c, D: Domain>(
    conn: impl Acquire<'c, Database = Sqlite>,
    collection: i64,
    hrefs: &[String],
) -> Result<()> {
    if hrefs.is_empty() {
        return Ok(());
    }
    forget_remote::<D>(conn, collection, hrefs, "IN").await
}

/// Relecture complète : les éléments de la collection que le serveur n'a plus (`present` : tous ceux qu'il a).
pub async fn drop_missing<D: Domain>(
    db: &SqlitePool,
    collection: i64,
    present: &[&str],
) -> Result<()> {
    forget_remote::<D>(db, collection, present, "NOT IN").await
}

async fn forget_remote<'c, D: Domain>(
    conn: impl Acquire<'c, Database = Sqlite>,
    collection: i64,
    hrefs: &[impl serde::Serialize],
    op: &'static str,
) -> Result<()> {
    let t = &D::TABLES;
    let mut tx = conn.begin().await?;
    let list = json(hrefs);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {} WHERE {} = ? AND dirty = 0 AND href {op} (SELECT value FROM json_each(?))",
        t.items, t.parent
    )))
    .bind(collection)
    .bind(&list)
    .execute(&mut *tx)
    .await?;
    // Un élément gardé parce que modifié ici n'existe plus là-bas : il y sera créé, pas mis à jour.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET href = NULL, etag = NULL WHERE {} = ? AND href {op} (SELECT value FROM json_each(?))",
        t.items, t.parent
    )))
    .bind(collection)
    .bind(&list)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Adresse d'un nouvel élément dans une collection DAV : son UID réduit aux caractères sûrs dans un chemin.
pub fn new_href(collection: &str, uid: &str, ext: &str) -> String {
    let safe: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    let sep = if collection.ends_with('/') { "" } else { "/" };
    format!("{collection}{sep}{safe}.{ext}")
}

/// Changements de cet appareil en attente pour ces tables : comptes concernés.
pub(super) fn pending_sql(t: &Tables) -> String {
    format!(
        "SELECT DISTINCT b.sync_account_id FROM {c} b WHERE b.sync_account_id IS NOT NULL AND \
         (EXISTS (SELECT 1 FROM {i} x WHERE x.{p} = b.id AND x.dirty = 1) \
          OR EXISTS (SELECT 1 FROM {s} t WHERE t.{p} = b.id))",
        c = t.collections,
        i = t.items,
        s = t.tombstones,
        p = t.parent
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn couleurs_du_serveur() {
        assert_eq!(super::color("#FF8800FF").as_deref(), Some("#ff8800"));
        assert_eq!(super::color("#abcdef").as_deref(), Some("#abcdef"));
        assert_eq!(super::color("red"), None);
    }
}

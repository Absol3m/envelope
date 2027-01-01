//! Carnet de contacts (#14) : fiches vCard dans des carnets, groupes, import et export `.vcf`, doublons et fusion.
//!
//! La vCard complète est gardée (`cards.vcard`) ; nom affiché, adresses et membres des groupes en sont un index
//! recalculé à chaque écriture (`store`). Carnet distant (CardDAV, JMAP, Graph : `sync`) : une fiche modifiée sur cet
//! appareil y est marquée `dirty`, une fiche supprimée laisse une trace (`card_tombstones`) jusqu'à la synchro.

pub mod commands;
pub mod sync;
pub mod vcard;

use std::collections::{BTreeMap, HashMap, HashSet};

use calcard::vcard::VCard;
use envelope_core::addr::Addr;
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};
use ts_rs::TS;

use crate::error::{AppError, Result};
use vcard::ContactFields;

/// Fichier `.vcf` importé au plus (des milliers de fiches avec photos tiennent dans quelques dizaines de Mio).
pub const IMPORT_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Fiches lues au plus dans un fichier.
const IMPORT_MAX_CARDS: usize = 50_000;
/// Carnet local créé par la migration 0044 : jamais supprimé.
pub const DEFAULT_BOOK: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS, sqlx::FromRow)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AddressBook {
    pub id: i64,
    /// Compte qui synchronise le carnet ; `None` : carnet sur cet appareil.
    pub sync_account_id: Option<String>,
    /// `None` : nom par défaut (traduit par l'interface).
    pub name: Option<String>,
    pub read_only: bool,
    pub count: i64,
}

/// Ligne de la liste des contacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS, sqlx::FromRow)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct ContactSummary {
    pub id: i64,
    pub book_id: i64,
    pub group: bool,
    pub name: String,
    /// Première adresse.
    pub email: Option<String>,
    pub org: Option<String>,
    pub has_photo: bool,
    /// Date de la dernière modification : change l'URL de la photo quand elle change.
    pub updated_at: String,
}

/// Fiche complète.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub id: i64,
    pub book_id: i64,
    pub has_photo: bool,
    pub updated_at: String,
    #[serde(flatten)]
    #[ts(flatten)]
    pub fields: ContactFields,
    /// Groupe : ses membres présents dans le carnet.
    pub member_ids: Vec<i64>,
    /// Personne : les groupes du carnet dont elle fait partie.
    pub group_ids: Vec<i64>,
}

/// Fiche à enregistrer (nouvelle si `id` est absent).
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct ContactDraft {
    pub id: Option<i64>,
    pub book_id: i64,
    #[serde(flatten)]
    #[ts(flatten)]
    pub fields: ContactFields,
    #[serde(default)]
    pub member_ids: Vec<i64>,
    #[serde(default)]
    pub group_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct VcardImport {
    pub added: u32,
    pub updated: u32,
    /// Entrées illisibles ou au-delà de la limite.
    pub skipped: u32,
}

/// Groupe proposé à la saisie des destinataires : ses membres qui ont une adresse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct GroupSuggestion {
    pub id: i64,
    pub name: String,
    pub members: Vec<Addr>,
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn not_found() -> AppError {
    AppError::Invalid(msg!("contacts.not_found", "contact not found"))
}

fn parse_stored(text: &str) -> Result<VCard> {
    vcard::parse_all(text, 1)
        .pop()
        .ok_or_else(|| AppError::Invalid(msg!("contacts.unreadable", "unreadable contact card")))
}

// ---------------------------------------------------------------------------------------------------------------
// Carnets

pub async fn books(db: &SqlitePool) -> Result<Vec<AddressBook>> {
    Ok(sqlx::query_as(
        "SELECT b.id, b.sync_account_id, b.name, b.read_only, \
                (SELECT COUNT(*) FROM cards c WHERE c.book_id = b.id AND c.is_group = 0) AS count \
         FROM address_books b ORDER BY b.sync_account_id IS NOT NULL, b.sync_account_id, b.name, b.id",
    )
    .fetch_all(db)
    .await?)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(AppError::Invalid(msg!(
            "contacts.book_name",
            "an address book name is required (200 characters at most)"
        )));
    }
    Ok(name.to_string())
}

pub async fn create_book(db: &SqlitePool, name: &str) -> Result<i64> {
    let name = clean_name(name)?;
    Ok(sqlx::query("INSERT INTO address_books (name) VALUES (?)")
        .bind(name)
        .execute(db)
        .await?
        .last_insert_rowid())
}

/// Carnet local modifiable, sinon erreur.
async fn writable_book(conn: &mut SqliteConnection, id: i64) -> Result<()> {
    let row: Option<bool> = sqlx::query_scalar("SELECT read_only FROM address_books WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    match row {
        None => Err(AppError::Invalid(msg!(
            "contacts.book_not_found",
            "address book not found"
        ))),
        Some(true) => Err(AppError::Invalid(msg!(
            "contacts.read_only",
            "this address book is read-only"
        ))),
        Some(false) => Ok(()),
    }
}

pub async fn rename_book(db: &SqlitePool, id: i64, name: &str) -> Result<()> {
    let name = clean_name(name)?;
    writable_book(&mut *db.acquire().await?, id).await?;
    sqlx::query("UPDATE address_books SET name = ? WHERE id = ? AND sync_account_id IS NULL")
        .bind(name)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn delete_book(db: &SqlitePool, id: i64) -> Result<()> {
    if id == DEFAULT_BOOK {
        return Err(AppError::Invalid(msg!(
            "contacts.default_book",
            "the default address book cannot be deleted"
        )));
    }
    sqlx::query("DELETE FROM address_books WHERE id = ? AND sync_account_id IS NULL")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Lecture

const SUMMARY: &str = "SELECT c.id, c.book_id, c.is_group AS \"group\", c.display_name AS name, \
    (SELECT email FROM card_emails e WHERE e.card_id = c.id ORDER BY pos LIMIT 1) AS email, \
    c.org, c.photo IS NOT NULL AS has_photo, c.updated_at FROM cards c";

/// Personnes d'un carnet (tous si `None`), d'un groupe, ou dont le nom, l'organisation ou une adresse contient
/// `query`. L'interface trie (ordre alphabétique de la langue).
pub async fn list(
    db: &SqlitePool,
    book_id: Option<i64>,
    group_id: Option<i64>,
    query: &str,
) -> Result<Vec<ContactSummary>> {
    let q = query.trim();
    let like = (!q.is_empty()).then(|| envelope_core::search::like_contains(q));
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SUMMARY} WHERE c.is_group = 0 AND (?1 IS NULL OR c.book_id = ?1) \
           AND (?2 IS NULL OR c.uid IN (SELECT member_uid FROM card_members WHERE group_id = ?2) \
                AND c.book_id = (SELECT book_id FROM cards WHERE id = ?2)) \
           AND (?3 IS NULL OR c.display_name LIKE ?3 ESCAPE '\\' OR c.org LIKE ?3 ESCAPE '\\' \
                OR EXISTS (SELECT 1 FROM card_emails e WHERE e.card_id = c.id AND e.email LIKE ?3 ESCAPE '\\'))"
    )))
    .bind(book_id)
    .bind(group_id)
    .bind(like)
    .fetch_all(db)
    .await?)
}

/// Groupes de tous les carnets (barre latérale).
pub async fn groups(db: &SqlitePool) -> Result<Vec<ContactSummary>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SUMMARY} WHERE c.is_group = 1"
    )))
    .fetch_all(db)
    .await?)
}

/// Fiche d'une adresse (l'expéditeur d'un message) : une personne plutôt qu'un groupe, la plus récente.
pub async fn by_email(db: &SqlitePool, email: &str) -> Result<Option<ContactSummary>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SUMMARY} WHERE c.id IN (SELECT card_id FROM card_emails WHERE email = ?) \
         ORDER BY c.is_group, c.updated_at DESC LIMIT 1"
    )))
    .bind(email.trim().to_lowercase())
    .fetch_optional(db)
    .await?)
}

#[derive(sqlx::FromRow)]
struct Stored {
    book_id: i64,
    uid: String,
    vcard: String,
    has_photo: bool,
    updated_at: String,
}

async fn load(conn: &mut SqliteConnection, id: i64) -> Result<Stored> {
    sqlx::query_as(
        "SELECT book_id, uid, vcard, photo IS NOT NULL AS has_photo, updated_at FROM cards WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)
}

pub async fn get(db: &SqlitePool, id: i64) -> Result<Contact> {
    let mut conn = db.acquire().await?;
    let s = load(&mut conn, id).await?;
    let card = parse_stored(&s.vcard)?;
    let member_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT c.id FROM card_members m JOIN cards c ON c.uid = m.member_uid AND c.book_id = ?2 \
         WHERE m.group_id = ?1 ORDER BY c.display_name",
    )
    .bind(id)
    .bind(s.book_id)
    .fetch_all(&mut *conn)
    .await?;
    let group_ids = groups_of(&mut conn, s.book_id, &s.uid).await?;
    Ok(Contact {
        id,
        book_id: s.book_id,
        has_photo: s.has_photo,
        updated_at: s.updated_at,
        fields: vcard::read(&card),
        member_ids,
        group_ids,
    })
}

async fn groups_of(conn: &mut SqliteConnection, book_id: i64, uid: &str) -> Result<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT m.group_id FROM card_members m JOIN cards g ON g.id = m.group_id \
         WHERE m.member_uid = ? AND g.book_id = ? ORDER BY g.display_name",
    )
    .bind(uid)
    .bind(book_id)
    .fetch_all(&mut *conn)
    .await?)
}

/// Photo d'une fiche (type, octets), servie au protocole `contact-photo`.
pub async fn photo(db: &SqlitePool, id: i64) -> Result<Option<(String, Vec<u8>)>> {
    Ok(
        sqlx::query_as("SELECT photo_type, photo FROM cards WHERE id = ? AND photo IS NOT NULL")
            .bind(id)
            .fetch_optional(db)
            .await?,
    )
}

/// Retire les doublons en gardant l'ordre.
fn dedup(v: &mut Vec<String>) {
    let mut seen = HashSet::new();
    v.retain(|u| seen.insert(u.clone()));
}

/// Tableau JSON (pour `json_each(?)` : une requête au lieu d'une par élément).
pub(crate) fn json<T: Serialize>(v: &[T]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

// ---------------------------------------------------------------------------------------------------------------
// Écriture

/// Enregistre une vCard (nouvelle si `id` est absent) et recalcule son index. Renvoie l'identifiant.
pub(crate) async fn store(
    conn: &mut SqliteConnection,
    book_id: i64,
    id: Option<i64>,
    card: &VCard,
) -> Result<i64> {
    let fields = vcard::read(card);
    let name = vcard::display_name(&fields);
    let uid = card.uid().unwrap_or_default().to_string();
    let org = Some(fields.org.trim()).filter(|o| !o.is_empty());
    let text = card.to_string();
    let (photo_type, photo) = vcard::photo(card)
        .map(|(m, d)| (Some(m.to_ascii_lowercase()), Some(d.to_vec())))
        .unwrap_or_default();
    let now = now_rfc3339();
    let id = match id {
        Some(id) => {
            sqlx::query(
                "UPDATE cards SET is_group = ?, display_name = ?, org = ?, photo_type = ?, photo = ?, vcard = ?, \
                 dirty = (SELECT sync_account_id IS NOT NULL FROM address_books WHERE id = cards.book_id), \
                 updated_at = ? WHERE id = ?",
            )
            .bind(fields.group)
            .bind(&name)
            .bind(org)
            .bind(photo_type)
            .bind(photo)
            .bind(&text)
            .bind(&now)
            .bind(id)
            .execute(&mut *conn)
            .await?;
            for table in ["DELETE FROM card_emails WHERE card_id = ?", "DELETE FROM card_members WHERE group_id = ?"] {
                sqlx::query(table).bind(id).execute(&mut *conn).await?;
            }
            id
        }
        None => sqlx::query(
            "INSERT INTO cards (book_id, uid, is_group, display_name, org, photo_type, photo, vcard, dirty, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, (SELECT sync_account_id IS NOT NULL FROM address_books WHERE id = ?1), ?9)",
        )
        .bind(book_id)
        .bind(&uid)
        .bind(fields.group)
        .bind(&name)
        .bind(org)
        .bind(photo_type)
        .bind(photo)
        .bind(&text)
        .bind(&now)
        .execute(&mut *conn)
        .await?
        .last_insert_rowid(),
    };
    let mut emails: Vec<String> = fields
        .emails
        .iter()
        .map(|e| e.value.trim().to_lowercase())
        .collect();
    dedup(&mut emails);
    if !emails.is_empty() {
        sqlx::query(
            "INSERT INTO card_emails (card_id, pos, email) SELECT ?, key, value FROM json_each(?)",
        )
        .bind(id)
        .bind(json(&emails))
        .execute(&mut *conn)
        .await?;
    }
    let mut members = if fields.group {
        vcard::members(card)
    } else {
        vec![]
    };
    dedup(&mut members);
    if !members.is_empty() {
        sqlx::query(
            "INSERT INTO card_members (group_id, member_uid) SELECT ?, value FROM json_each(?)",
        )
        .bind(id)
        .bind(json(&members))
        .execute(&mut *conn)
        .await?;
    }
    Ok(id)
}

/// Remplace les membres d'un groupe ; `edit` reçoit la liste des UID (membres absents du carnet compris).
async fn edit_members(
    conn: &mut SqliteConnection,
    group_id: i64,
    edit: impl FnOnce(&mut Vec<String>),
) -> Result<()> {
    let s = load(conn, group_id).await?;
    let mut card = parse_stored(&s.vcard)?;
    let mut uids = vcard::members(&card);
    let before = uids.clone();
    edit(&mut uids);
    dedup(&mut uids);
    if uids != before {
        vcard::set_members(&mut card, &uids);
        store(conn, s.book_id, Some(group_id), &card).await?;
    }
    Ok(())
}

/// UID de ces fiches du carnet, en une requête.
async fn uids_of(conn: &mut SqliteConnection, book_id: i64, ids: &[i64]) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT uid FROM cards WHERE book_id = ? AND id IN (SELECT value FROM json_each(?))",
    )
    .bind(book_id)
    .bind(json(ids))
    .fetch_all(&mut *conn)
    .await?)
}

/// Dans les groupes du carnet, remplace (ou retire, `None`) les UID donnés : une réécriture par groupe touché.
async fn rewrite_members(
    conn: &mut SqliteConnection,
    book_id: i64,
    changes: &HashMap<String, Option<String>>,
) -> Result<()> {
    let uids: Vec<&String> = changes.keys().collect();
    let groups: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT m.group_id FROM card_members m JOIN cards g ON g.id = m.group_id \
         WHERE g.book_id = ? AND m.member_uid IN (SELECT value FROM json_each(?))",
    )
    .bind(book_id)
    .bind(json(&uids))
    .fetch_all(&mut *conn)
    .await?;
    for g in groups {
        edit_members(conn, g, |m| {
            *m = m
                .drain(..)
                .filter_map(|u| match changes.get(&u) {
                    Some(new) => new.clone(),
                    None => Some(u),
                })
                .collect();
        })
        .await?;
    }
    Ok(())
}

/// Supprime des fiches d'un même carnet (index et mentions dans les groupes compris).
async fn drop_cards(
    conn: &mut SqliteConnection,
    book_id: i64,
    gone: &[(i64, String)],
    replace_with: Option<&str>,
) -> Result<()> {
    let changes: HashMap<String, Option<String>> = gone
        .iter()
        .map(|(_, uid)| (uid.clone(), replace_with.map(str::to_string)))
        .collect();
    let ids: Vec<i64> = gone.iter().map(|(id, _)| *id).collect();
    // Fiches déjà sur le serveur : la suppression y sera rejouée à la prochaine synchro.
    sqlx::query(
        "INSERT OR REPLACE INTO card_tombstones (book_id, href, etag) \
         SELECT book_id, href, etag FROM cards WHERE id IN (SELECT value FROM json_each(?)) AND href IS NOT NULL",
    )
    .bind(json(&ids))
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM cards WHERE id IN (SELECT value FROM json_each(?))")
        .bind(json(&ids))
        .execute(&mut *conn)
        .await?;
    rewrite_members(conn, book_id, &changes).await
}

pub async fn save(db: &SqlitePool, draft: ContactDraft) -> Result<Contact> {
    let mut tx = db.begin().await?;
    let (book_id, mut card, uid) = match draft.id {
        Some(id) => {
            let s = load(&mut tx, id).await?;
            (s.book_id, parse_stored(&s.vcard)?, s.uid)
        }
        None => {
            let uid = uuid::Uuid::new_v4().to_string();
            let remote: bool = sqlx::query_scalar(
                "SELECT sync_account_id IS NOT NULL FROM address_books WHERE id = ?",
            )
            .bind(draft.book_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false);
            (draft.book_id, vcard::new_card(&uid, remote), uid)
        }
    };
    writable_book(&mut tx, book_id).await?;
    vcard::apply(&mut card, &draft.fields, crate::clock::now());
    if draft.fields.group {
        // Les membres absents du carnet (fiches d'un autre logiciel) restent dans la vCard.
        let listed = vcard::members(&card);
        let present: HashSet<String> = sqlx::query_scalar::<_, String>(
            "SELECT uid FROM cards WHERE book_id = ? AND uid IN (SELECT value FROM json_each(?))",
        )
        .bind(book_id)
        .bind(json(&listed))
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        let mut uids: Vec<String> = listed
            .into_iter()
            .filter(|u| !present.contains(u))
            .collect();
        uids.extend(uids_of(&mut tx, book_id, &draft.member_ids).await?);
        dedup(&mut uids);
        vcard::set_members(&mut card, &uids);
    }
    let id = store(&mut tx, book_id, draft.id, &card).await?;
    if !draft.fields.group {
        let current: HashSet<i64> = groups_of(&mut tx, book_id, &uid)
            .await?
            .into_iter()
            .collect();
        let wanted: HashSet<i64> = draft.group_ids.iter().copied().collect();
        for &g in wanted.difference(&current) {
            let in_book: Option<i64> =
                sqlx::query_scalar("SELECT book_id FROM cards WHERE id = ? AND is_group = 1")
                    .bind(g)
                    .fetch_optional(&mut *tx)
                    .await?;
            if in_book == Some(book_id) {
                let uid = uid.clone();
                edit_members(&mut tx, g, |m| m.push(uid)).await?;
            }
        }
        for &g in current.difference(&wanted) {
            edit_members(&mut tx, g, |m| m.retain(|u| u != &uid)).await?;
        }
    }
    tx.commit().await?;
    get(db, id).await
}

/// Retire des fiches, et leurs mentions dans les groupes du carnet.
pub async fn delete(db: &SqlitePool, ids: &[i64]) -> Result<()> {
    let mut tx = db.begin().await?;
    let rows: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT id, book_id, uid FROM cards WHERE id IN (SELECT value FROM json_each(?))",
    )
    .bind(json(ids))
    .fetch_all(&mut *tx)
    .await?;
    let mut by_book: BTreeMap<i64, Vec<(i64, String)>> = BTreeMap::new();
    for (id, book, uid) in rows {
        by_book.entry(book).or_default().push((id, uid));
    }
    for (book, gone) in by_book {
        writable_book(&mut tx, book).await?;
        drop_cards(&mut tx, book, &gone, None).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn set_photo(
    db: &SqlitePool,
    id: i64,
    photo: Option<(String, Vec<u8>)>,
) -> Result<Contact> {
    let mut tx = db.begin().await?;
    let s = load(&mut tx, id).await?;
    writable_book(&mut tx, s.book_id).await?;
    let mut card = parse_stored(&s.vcard)?;
    vcard::set_photo(&mut card, photo);
    store(&mut tx, s.book_id, Some(id), &card).await?;
    tx.commit().await?;
    get(db, id).await
}

/// Type d'une image choisie pour photo, d'après ses premiers octets (l'extension du fichier peut mentir). Lecture
/// des signatures de format plutôt qu'une bibliothèque d'images : quatre formats (`vcard::PHOTO_TYPES`), aucune
/// décompression.
pub fn image_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Import et export

/// Importe un fichier `.vcf` dans un carnet : une fiche au même UID est remplacée, les autres sont ajoutées.
pub async fn import(db: &SqlitePool, book_id: i64, text: &str) -> Result<VcardImport> {
    let mut tx = db.begin().await?;
    writable_book(&mut tx, book_id).await?;
    let mut report = VcardImport::default();
    let declared = text
        .as_bytes()
        .windows(11)
        .filter(|w| w.eq_ignore_ascii_case(b"BEGIN:VCARD"))
        .count();
    let cards = vcard::parse_all(text, IMPORT_MAX_CARDS);
    report.skipped = declared.saturating_sub(cards.len()) as u32;
    // Fiches déjà présentes, lues une fois (UID → identifiant).
    let mut known: HashMap<String, i64> =
        sqlx::query_as::<_, (String, i64)>("SELECT uid, id FROM cards WHERE book_id = ?")
            .bind(book_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
    for mut card in cards {
        let uid = match card.uid().map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => u.to_string(),
            None => {
                let uid = uuid::Uuid::new_v4().to_string();
                card.entries.push(
                    calcard::vcard::VCardEntry::new(calcard::vcard::VCardProperty::Uid)
                        .with_value(uid.clone()),
                );
                uid
            }
        };
        let existing = known.get(&uid).copied();
        let id = store(&mut tx, book_id, existing, &card).await?;
        known.insert(uid, id);
        if existing.is_some() {
            report.updated += 1;
        } else {
            report.added += 1;
        }
    }
    tx.commit().await?;
    Ok(report)
}

/// Les fiches choisies (ou tout un carnet), à la suite, telles qu'enregistrées.
pub async fn export(db: &SqlitePool, ids: &[i64], book_id: Option<i64>) -> Result<(String, usize)> {
    let texts: Vec<String> = if ids.is_empty() {
        sqlx::query_scalar("SELECT vcard FROM cards WHERE (?1 IS NULL OR book_id = ?1) ORDER BY id")
            .bind(book_id)
            .fetch_all(db)
            .await?
    } else {
        sqlx::query_scalar(
            "SELECT vcard FROM cards WHERE id IN (SELECT value FROM json_each(?)) ORDER BY id",
        )
        .bind(json(ids))
        .fetch_all(db)
        .await?
    };
    Ok((texts.concat(), texts.len()))
}

// ---------------------------------------------------------------------------------------------------------------
// Doublons et fusion

fn normalized_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Personnes probablement en double, par carnet : même adresse, ou même nom (casse et espaces ignorés).
pub async fn duplicates(db: &SqlitePool) -> Result<Vec<Vec<ContactSummary>>> {
    let people: Vec<ContactSummary> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SUMMARY} WHERE c.is_group = 0 ORDER BY c.id"
    )))
    .fetch_all(db)
    .await?;
    let emails: Vec<(i64, String)> = sqlx::query_as(
        "SELECT e.card_id, e.email FROM card_emails e JOIN cards c ON c.id = e.card_id WHERE c.is_group = 0",
    )
    .fetch_all(db)
    .await?;
    let index: HashMap<i64, usize> = people.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    // Union-find : une fiche rejoint l'ensemble de la première fiche vue avec la même clé.
    let mut parent: Vec<usize> = (0..people.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut first: HashMap<(i64, String), usize> = HashMap::new();
    let keys = people
        .iter()
        .enumerate()
        .map(|(i, p)| (i, format!("n:{}", normalized_name(&p.name))))
        .filter(|(_, k)| k.len() > 2)
        .chain(
            emails
                .iter()
                .filter_map(|(id, e)| Some((*index.get(id)?, format!("e:{e}")))),
        );
    for (i, key) in keys.collect::<Vec<_>>() {
        let slot = *first.entry((people[i].book_id, key)).or_insert(i);
        let (a, b) = (root(&mut parent, slot), root(&mut parent, i));
        if a != b {
            parent[b] = a;
        }
    }
    let mut groups: BTreeMap<usize, Vec<ContactSummary>> = BTreeMap::new();
    for (i, person) in people.iter().enumerate() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(person.clone());
    }
    Ok(groups.into_values().filter(|g| g.len() > 1).collect())
}

fn merge_list<T: Clone>(into: &mut Vec<T>, from: &[T], key: impl Fn(&T) -> String) {
    let mut seen: HashSet<String> = into.iter().map(&key).collect();
    for item in from {
        let k = key(item);
        if !k.is_empty() && seen.insert(k) {
            into.push(item.clone());
        }
    }
}

/// Réunit des fiches de personnes du même carnet dans la première : les champs vides sont complétés, les listes
/// réunies sans doublon, les notes mises bout à bout ; les autres fiches disparaissent et les groupes qui les
/// contenaient désignent la fiche gardée.
pub async fn merge(db: &SqlitePool, ids: &[i64]) -> Result<Contact> {
    let (&keep_id, others) = ids.split_first().ok_or_else(not_found)?;
    let mut tx = db.begin().await?;
    let keep = load(&mut tx, keep_id).await?;
    writable_book(&mut tx, keep.book_id).await?;
    let mut card = parse_stored(&keep.vcard)?;
    let mut f = vcard::read(&card);
    let mut photo = vcard::photo(&card).map(|(m, d)| (m.to_string(), d.to_vec()));
    let mut gone = Vec::new();
    for &id in others.iter().filter(|&&id| id != keep_id) {
        let s = load(&mut tx, id).await?;
        let other = parse_stored(&s.vcard)?;
        let o = vcard::read(&other);
        if s.book_id != keep.book_id || o.group || f.group {
            return Err(AppError::Invalid(msg!(
                "contacts.merge_mismatch",
                "only people from the same address book can be merged"
            )));
        }
        for (mine, theirs) in [
            (&mut f.full_name, &o.full_name),
            (&mut f.prefix, &o.prefix),
            (&mut f.given, &o.given),
            (&mut f.middle, &o.middle),
            (&mut f.family, &o.family),
            (&mut f.suffix, &o.suffix),
            (&mut f.nickname, &o.nickname),
            (&mut f.org, &o.org),
            (&mut f.department, &o.department),
            (&mut f.title, &o.title),
        ] {
            if mine.trim().is_empty() {
                mine.clone_from(theirs);
            }
        }
        if f.birthday.is_none() {
            f.birthday.clone_from(&o.birthday);
        }
        let note = o.note.trim();
        if !note.is_empty() && !f.note.contains(note) {
            f.note = [f.note.trim(), note]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        merge_list(&mut f.emails, &o.emails, |l| l.value.trim().to_lowercase());
        merge_list(&mut f.phones, &o.phones, |l| {
            l.value
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '+')
                .collect()
        });
        merge_list(&mut f.urls, &o.urls, |l| l.value.trim().to_lowercase());
        merge_list(&mut f.addresses, &o.addresses, |a| {
            format!("{}|{}", a.street.trim(), a.postcode.trim()).to_lowercase()
        });
        if photo.is_none() {
            photo = vcard::photo(&other).map(|(m, d)| (m.to_string(), d.to_vec()));
        }
        gone.push((id, s.uid));
    }
    vcard::apply(&mut card, &f, crate::clock::now());
    vcard::set_photo(&mut card, photo);
    store(&mut tx, keep.book_id, Some(keep_id), &card).await?;
    drop_cards(&mut tx, keep.book_id, &gone, Some(&keep.uid)).await?;
    tx.commit().await?;
    get(db, keep_id).await
}

// ---------------------------------------------------------------------------------------------------------------
// Destinataires

/// Groupes dont le nom contient `query`, avec ceux de leurs membres qui ont une adresse (la première).
pub async fn suggest_groups(
    db: &SqlitePool,
    query: &str,
    limit: i64,
) -> Result<Vec<GroupSuggestion>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let groups: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, display_name FROM cards WHERE is_group = 1 AND display_name LIKE ? ESCAPE '\\' \
         ORDER BY display_name LIMIT ?",
    )
    .bind(envelope_core::search::like_contains(q))
    .bind(limit)
    .fetch_all(db)
    .await?;
    // Membres de tous les groupes trouvés, en une requête (frappe dans le champ des destinataires).
    let ids: Vec<i64> = groups.iter().map(|(id, _)| *id).collect();
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT m.group_id, c.display_name, \
                (SELECT email FROM card_emails e WHERE e.card_id = c.id ORDER BY pos LIMIT 1) AS email \
         FROM card_members m JOIN cards g ON g.id = m.group_id \
         JOIN cards c ON c.uid = m.member_uid AND c.book_id = g.book_id \
         WHERE m.group_id IN (SELECT value FROM json_each(?)) AND email IS NOT NULL ORDER BY c.display_name",
    )
    .bind(json(&ids))
    .fetch_all(db)
    .await?;
    let mut members: HashMap<i64, Vec<Addr>> = HashMap::new();
    for (group, name, address) in rows {
        members.entry(group).or_default().push(Addr {
            name: Some(name).filter(|n| !n.is_empty() && *n != address),
            address,
        });
    }
    let out = groups
        .into_iter()
        .filter_map(|(id, name)| {
            Some(GroupSuggestion {
                id,
                name,
                members: members.remove(&id)?,
            })
        })
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests;

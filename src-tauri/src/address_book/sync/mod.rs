//! Synchronisation des carnets distants (#14, C2) : CardDAV (dont Google), JMAP Contacts, Microsoft Graph. Le moteur
//! (collections, changements à envoyer, conflits) est commun avec les agendas (`sync_accounts::store`) ; ici, ce qui
//! est propre aux fiches.

pub mod carddav;
pub mod graph;
pub mod jmap;
#[cfg(test)]
mod tests;

use calcard::vcard::{VCard, VCardEntry, VCardProperty};
use sqlx::{SqliteConnection, SqlitePool};

use super::vcard;
use crate::dav::Auth;
use crate::error::Result;
use crate::sync_accounts::store::{Domain, Tables};
use crate::sync_accounts::{required, Kind, SyncAccount};

/// Émis quand une synchro a pu changer des fiches : l'interface relit le carnet.
pub const CHANGED_EVENT: &str = "contacts:changed";

/// Les fiches, pour le moteur de synchro.
pub struct Cards;

impl Domain for Cards {
    const TABLES: Tables = Tables {
        collections: "address_books",
        items: "cards",
        tombstones: "card_tombstones",
        parent: "book_id",
        body: "vcard",
    };
    type Item = VCard;

    fn parse(text: &str, href: &str) -> Option<(String, VCard, String)> {
        let mut card = vcard::parse_all(text, 1).pop()?;
        let uid = match card.uid().map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => u.to_string(),
            None => {
                // Pas d'UID (permis en vCard 3) : l'adresse de la ressource en tient lieu sur cet appareil.
                card.entries
                    .push(VCardEntry::new(VCardProperty::Uid).with_value(href.to_string()));
                href.to_string()
            }
        };
        let text = card.to_string();
        Some((uid, card, text))
    }

    async fn write(
        conn: &mut SqliteConnection,
        book: i64,
        existing: Option<i64>,
        _uid: &str,
        card: &VCard,
    ) -> Result<i64> {
        super::store(conn, book, existing, card).await
    }
}

/// Synchronise les carnets du compte.
pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: Option<&Auth>) -> Result<()> {
    match a.kind {
        Kind::Dav | Kind::Google => carddav::sync(db, a, required(auth)?).await,
        Kind::Jmap => jmap::sync(db, a).await,
        Kind::Graph => graph::sync(db, a, required(auth)?).await,
        Kind::Webcal => Ok(()),
    }
}

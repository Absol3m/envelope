//! Suggestions de destinataires : adresses déjà vues (expéditeurs et destinataires), tenues dans la table `contacts`.

use sqlx::SqlitePool;

use crate::addr::Addr;
use crate::page::Page;
use crate::Result;

#[derive(Debug, sqlx::FromRow)]
struct Row {
    address: String,
    name: Option<String>,
}

/// Adresses dont le nom ou l'adresse contient `query` : celles des fiches du carnet de contacts d'abord (avec le nom de
/// la fiche), puis les plus fréquentes parmi les adresses déjà vues. Les adresses des comptes de l'application ne sont
/// jamais proposées.
pub async fn suggest(
    pool: &SqlitePool,
    account_id: Option<&str>,
    query: &str,
    limit: i64,
) -> Result<Vec<Addr>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let like = crate::search::like_contains(q);
    // Tables `contacts` (adresses vues, migration 0020) et `card_emails` (fiches, 0044) : une ligne par adresse,
    // jamais les messages.
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT address, COALESCE(MAX(card_name), MAX(seen_name)) AS name FROM ( \
           SELECT e.email AS address, c.display_name AS card_name, NULL AS seen_name, 1 AS card, 0 AS uses \
             FROM card_emails e JOIN cards c ON c.id = e.card_id \
            WHERE e.email LIKE ?2 ESCAPE '\\' OR c.display_name LIKE ?2 ESCAPE '\\' OR c.org LIKE ?2 ESCAPE '\\' \
           UNION ALL \
           SELECT address, NULL, name, 0, uses FROM contacts \
            WHERE (?1 IS NULL OR account_id = ?1) AND (address LIKE ?2 ESCAPE '\\' OR name LIKE ?2 ESCAPE '\\') \
         ) WHERE address NOT IN (SELECT LOWER(email) FROM accounts) \
         GROUP BY address ORDER BY MAX(card) DESC, SUM(uses) DESC, address LIMIT ?3",
    )
    .bind(account_id)
    .bind(like)
    .bind(Page::first(limit).limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Addr {
            name: r.name.filter(|n| !n.is_empty()),
            address: r.address,
        })
        .collect())
}

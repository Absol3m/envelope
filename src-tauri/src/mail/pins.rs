//! Épinglage des conversations (en tête de la liste) : réglage local, sans équivalent IMAP.

use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::error::Result;

/// Épingle ou détache ces conversations, en une requête.
pub async fn set(pool: &SqlitePool, thread_ids: &[i64], pinned: bool) -> Result<()> {
    if thread_ids.is_empty() {
        return Ok(());
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("UPDATE threads SET is_pinned = ");
    qb.push_bind(pinned).push(" WHERE id IN (");
    let mut ids = qb.separated(", ");
    for id in thread_ids {
        ids.push_bind(id);
    }
    qb.push(")").build().execute(pool).await?;
    Ok(())
}

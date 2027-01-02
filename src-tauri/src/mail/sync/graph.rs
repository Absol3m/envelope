//! Synchronisation Microsoft Graph d'un compte : les changements se suivent dossier par dossier
//! (`mailFolders/{id}/messages/delta`, <https://learn.microsoft.com/graph/delta-query-messages>).
//!
//! Premier passage dans un dossier : ses `INITIAL_WINDOW` messages les plus récents, tout de suite ; puis le parcours
//! complet des changements (qui énumère d'abord tout le dossier) avance comme l'historique, par lots, au plus
//! `BACKFILL_BUDGET` à la fois. Tant qu'il n'est pas fini, chaque passe relit les messages récents du dossier (nouveaux
//! messages, lu, suivi). Parcours fini : le lien `deltaLink` gardé ne rend plus que les changements. Lien gardé : page
//! suivante du parcours en cours dans `folders.backfill_token` (comme la page suivante de l'historique Gmail), lien des
//! changements dans `folders.delta_link`.
//!
//! Identifiants immuables : un message déplacé disparaît d'un dossier (`@removed`) et apparaît dans l'autre avec le même
//! identifiant ; les disparitions sont appliquées après les apparitions, pour que le message passe d'une ligne à l'autre
//! sans être retéléchargé.

use std::collections::HashSet;
use std::time::Instant;

use envelope_core::kinds::SyncStatus;

use super::state::{self, Pass};
use super::{Ctx, FolderRec, Store, BACKFILL_BUDGET, INITIAL_WINDOW, POLL};
use crate::error::Result;
use crate::mail::account::{self, Account};
use crate::mail::graph::{Client, Item, Paged};
/// Messages récents relus à chaque passe tant que le premier parcours d'un dossier n'est pas fini.
const RECENT: usize = 50;

pub(super) async fn session_loop(ctx: &Ctx, acct: Account, failures: &mut u32) -> Result<()> {
    ctx.set_status(SyncStatus::Syncing, None).await;
    let cred = account::resolve_credential(&acct).await?;
    let client = Client::new(&acct, &cred)?;
    client.check().await?;
    *failures = 0; // connexion OK
    loop {
        if !pass(&client, ctx).await? {
            ctx.wait(POLL).await;
        } // sinon historique : un lot de plus, puis on repasse par les nouveautés
    }
}

/// Lien gardé du parcours des changements d'un dossier.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    /// Parcours en cours (page suivante).
    Next(String),
    /// Parcours fini : changements depuis.
    Delta(String),
}

impl Link {
    /// Lien qui suit une page : la suivante, ou celui des changements à venir.
    fn after(page: &Paged<Item>) -> Option<Link> {
        match (&page.next, &page.delta) {
            (Some(n), _) => Some(Link::Next(n.clone())),
            (None, Some(d)) => Some(Link::Delta(d.clone())),
            (None, None) => None,
        }
    }
}

async fn load_link(store: &Store, folder: i64) -> Result<Option<Link>> {
    let (next, delta): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT backfill_token, delta_link FROM folders WHERE id = ?")
            .bind(folder)
            .fetch_one(&store.pool)
            .await?;
    Ok(match (next, delta) {
        (Some(next), _) => Some(Link::Next(next)),
        (None, Some(delta)) => Some(Link::Delta(delta)),
        (None, None) => None,
    })
}

async fn save_link(store: &Store, folder: i64, link: &Link) -> Result<()> {
    let (next, delta) = match link {
        Link::Next(l) => (Some(l), None),
        Link::Delta(l) => (None, Some(l)),
    };
    sqlx::query("UPDATE folders SET backfill_token = ?, delta_link = ? WHERE id = ?")
        .bind(next)
        .bind(delta)
        .bind(folder)
        .execute(&store.pool)
        .await?;
    Ok(())
}

/// Disparitions d'une page, à appliquer après les apparitions de la passe : (dossier, message).
type Removed = Vec<(i64, String)>;

/// Range une page de changements d'un dossier ; rend le nombre de nouvelles lignes.
async fn apply_page(
    pass: &mut Pass<'_, Client>,
    folder: i64,
    items: &[Item],
    lazy: bool,
    mut fresh: Option<&mut Vec<super::FreshMail>>,
    removed: &mut Removed,
) -> Result<usize> {
    let mut count = 0;
    for item in items {
        if item.removed.is_some() {
            removed.push((folder, item.id.clone()));
        } else {
            count += pass.apply(&item.meta(), lazy, fresh.as_deref_mut()).await?;
        }
    }
    Ok(count)
}

/// Retire les lignes des messages sortis de leur dossier (ceux déplacés ont déjà leur ligne ailleurs).
async fn apply_removed(store: &Store, removed: Removed, touched: &mut HashSet<i64>) -> Result<()> {
    for (folder, id) in removed {
        let threads: Vec<Option<i64>> = sqlx::query_scalar(
            "DELETE FROM messages WHERE folder_id = ? AND remote_id = ? RETURNING thread_id",
        )
        .bind(folder)
        .bind(&id)
        .fetch_all(&store.pool)
        .await?;
        touched.extend(threads.into_iter().flatten());
    }
    Ok(())
}

/// Passe complète ; `true` s'il reste de l'historique.
async fn pass(client: &Client, ctx: &Ctx) -> Result<bool> {
    ctx.begin_pass().await;
    let folders = state::sync_mailboxes(ctx, client.boxes().await?).await?;
    let mut touched = HashSet::new();
    let mut fresh = Vec::new();
    let new_messages = sync_messages(client, ctx, &folders, &mut touched, &mut fresh).await?;
    ctx.refresh_unread(&folders).await?;
    ctx.finish_pass(&touched, fresh, new_messages).await?;
    backfill(client, ctx, &folders).await
}

/// Messages de chaque dossier : premier passage, messages récents (parcours en cours) ou changements. Rend le nombre
/// de nouvelles lignes.
pub(super) async fn sync_messages(
    client: &Client,
    store: &Store,
    folders: &[FolderRec],
    touched: &mut HashSet<i64>,
    fresh: &mut Vec<super::FreshMail>,
) -> Result<usize> {
    let mut removed = Removed::new();
    let mut new_messages = 0;
    let mut pass = Pass::new(client, store, folders, touched);
    for f in folders {
        let Some(id) = f.remote_id.as_deref() else {
            continue;
        };
        match load_link(store, f.id).await? {
            // Premier passage : les plus récents, sans notification (c'est l'historique), puis le parcours commence.
            None => {
                let items = client.recent(id, INITIAL_WINDOW as usize).await?;
                new_messages +=
                    apply_page(&mut pass, f.id, &items, false, None, &mut removed).await?;
                save_link(store, f.id, &Link::Next(Client::delta_start(id))).await?;
            }
            Some(Link::Next(_)) => {
                let items = client.recent(id, RECENT).await?;
                new_messages +=
                    apply_page(&mut pass, f.id, &items, false, Some(fresh), &mut removed).await?;
            }
            Some(Link::Delta(mut link)) => loop {
                let page: Paged<Item> = client.get(&link).await?;
                new_messages += apply_page(
                    &mut pass,
                    f.id,
                    &page.value,
                    false,
                    Some(fresh),
                    &mut removed,
                )
                .await?;
                match Link::after(&page) {
                    Some(Link::Next(next)) => link = next,
                    Some(delta) => {
                        save_link(store, f.id, &delta).await?;
                        break;
                    }
                    None => break, // réponse sans suite : le même lien resservira
                }
            },
        }
    }
    drop(pass);
    apply_removed(store, removed, touched).await?;
    Ok(new_messages)
}

/// Fait avancer les parcours en cours, au plus `BACKFILL_BUDGET` ; `true` s'il en reste.
async fn backfill(client: &Client, ctx: &Ctx, folders: &[FolderRec]) -> Result<bool> {
    let started = Instant::now();
    let mut touched = HashSet::new();
    let stop = || started.elapsed() >= BACKFILL_BUDGET || ctx.pending_request();
    let ran = advance(client, ctx, folders, &mut touched, stop).await?;
    let more = enumerating(ctx).await?;
    if !ran {
        return Ok(false); // rien à rapatrier (cas courant) : ni requête ni événement
    }
    ctx.end_backfill(&touched, folders, more).await?;
    Ok(more)
}

/// Pages des parcours en cours, jusqu'à ce que `stop` le dise ; `true` si au moins une a été lue.
pub(super) async fn advance(
    client: &Client,
    store: &Store,
    folders: &[FolderRec],
    touched: &mut HashSet<i64>,
    stop: impl Fn() -> bool,
) -> Result<bool> {
    let mut removed = Removed::new();
    let mut ran = false;
    let mut pass = Pass::new(client, store, folders, touched);
    'folders: for f in folders {
        let mut link = load_link(store, f.id).await?;
        while let Some(Link::Next(next)) = &link {
            if stop() {
                break 'folders;
            }
            let page: Paged<Item> = client.get(next).await?;
            apply_page(&mut pass, f.id, &page.value, true, None, &mut removed).await?;
            link = Link::after(&page);
            match &link {
                Some(l) => save_link(store, f.id, l).await?,
                None => break,
            }
            ran = true;
        }
    }
    drop(pass);
    apply_removed(store, removed, touched).await?;
    Ok(ran)
}

/// Un dossier du compte a-t-il encore son premier parcours en cours ?
async fn enumerating(store: &Store) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM folders WHERE account_id = ? AND backfill_token IS NOT NULL)",
    )
    .bind(&store.account_id)
    .fetch_one(&store.pool)
    .await?)
}

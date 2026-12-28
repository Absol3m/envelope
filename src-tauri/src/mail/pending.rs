//! Actions faites hors ligne (#13) : lu / non lu, suivi, déplacer, copier, supprimer.
//!
//! En ligne, une action va au serveur d'abord, puis en base (`actions`). Serveur injoignable (`AppError::is_offline`) :
//! elle est appliquée en base tout de suite et gardée ici, dans l'ordre, puis rejouée au début de la synchro suivante
//! (`drain`), avant que la passe ne relise le serveur. Tant qu'un compte a des actions en attente, les suivantes
//! attendent derrière elles (l'ordre compte : lire puis déplacer).
//!
//! Une action que le serveur refuse (dossier supprimé ailleurs, droits) est retentée à la passe suivante, puis
//! abandonnée au bout de `MAX_REFUSALS` refus : la synchro qui suit remet alors l'affichage d'accord avec le serveur
//! (le message réapparaît où il est), et l'interface est prévenue (`actions:dropped`).

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter};

use crate::clock::now;
use crate::error::Result;
use crate::mail::actions::{self, ServerDestination};
use crate::mail::remote::{Flag, Msg, Place, Remote};

/// Refus du serveur avant d'abandonner une action.
const MAX_REFUSALS: i64 = 3;

/// Destination d'un déplacement : un dossier connu au moment de l'action, ou un rôle à trouver (voire créer) sur le
/// serveur au moment de le rejouer (boîte neuve dont la synchro ne connaît pas encore l'archive).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Dest {
    Place(Place),
    Role(ServerDestination),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    Flag { flag: Flag, on: bool },
    Move { to: Dest },
    Copy { to: Place },
    Destroy,
}

/// Ce qu'une action demande au serveur pour les messages d'un dossier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub at: Place,
    pub msgs: Vec<Msg>,
    pub op: Op,
    /// UIDVALIDITY du dossier au moment de l'action (IMAP) : si elle a changé, les UID ne désignent plus ces messages
    /// et l'action n'a plus d'objet.
    pub uid_validity: Option<i64>,
}

impl Step {
    /// Exécute l'étape sur le serveur.
    pub async fn run(
        &self,
        remote: &mut Remote,
        pool: &SqlitePool,
        account_id: &str,
    ) -> Result<()> {
        if let Some(expected) = self.uid_validity {
            if remote
                .validity(&self.at)
                .await?
                .is_some_and(|now| now != expected)
            {
                tracing::info!(folder = %self.at.path, "UIDVALIDITY changed: queued action dropped");
                return Ok(());
            }
        }
        match &self.op {
            Op::Flag { flag, on } => remote.set_flag(&self.at, &self.msgs, *flag, *on).await,
            Op::Move { to } => {
                let to = match to {
                    Dest::Place(p) => p.clone(),
                    Dest::Role(role) => {
                        match actions::destination(pool, account_id, *role).await? {
                            Some(p) => p,
                            None => {
                                remote
                                    .role_folder(role.roles()[0], role.default_name())
                                    .await?
                            }
                        }
                    }
                };
                actions::ensure_elsewhere(&to, &self.at)?;
                remote.move_to(&self.at, &self.msgs, &to).await
            }
            Op::Copy { to } => remote.copy_to(&self.at, &self.msgs, to).await,
            Op::Destroy => remote.destroy(&self.at, &self.msgs).await,
        }
    }
}

/// Le compte a-t-il des actions en attente ? Les nouvelles passent alors derrière.
pub async fn waiting(pool: &SqlitePool, account_id: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pending_actions WHERE account_id = ?)")
            .bind(account_id)
            .fetch_one(pool)
            .await?,
    )
}

/// Garde ces étapes, dans l'ordre, pour la prochaine synchro.
pub async fn enqueue(pool: &SqlitePool, account_id: &str, steps: &[Step]) -> Result<()> {
    let mut tx = pool.begin().await?;
    for step in steps {
        sqlx::query("INSERT INTO pending_actions (account_id, step, created_at) VALUES (?, ?, ?)")
            .bind(account_id)
            .bind(serde_json::to_string(step)?)
            .bind(now())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Exécute des étapes en ligne ; dès que le serveur ne répond plus, la suite (celle en cours comprise) est gardée pour
/// la prochaine synchro. Un refus du serveur, lui, remonte tel quel.
pub async fn run_or_queue(pool: &SqlitePool, account_id: &str, steps: &[Step]) -> Result<()> {
    if waiting(pool, account_id).await? {
        return enqueue(pool, account_id, steps).await;
    }
    let mut remote = match Remote::open(pool, account_id).await {
        Ok(r) => r,
        Err(e) if e.is_offline() => return enqueue(pool, account_id, steps).await,
        Err(e) => return Err(e),
    };
    for (i, step) in steps.iter().enumerate() {
        match step.run(&mut remote, pool, account_id).await {
            Ok(()) => {}
            Err(e) if e.is_offline() => return enqueue(pool, account_id, &steps[i..]).await,
            Err(e) => {
                // Un refus (NO) laisse la session utilisable ; toute autre erreur la ferme.
                if e.is_refusal() {
                    remote.release();
                }
                return Err(e);
            }
        }
    }
    remote.release();
    Ok(())
}

/// Action abandonnée, pour l'interface (`actions:dropped`) : erreur codée (`AppError::to_wire`).
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Dropped {
    account_id: String,
    error: String,
}

/// Rejoue les actions en attente du compte (début de chaque passe de synchro). Ne fait jamais échouer la synchro : le
/// serveur injoignable, tout reste en file ; refusée trop souvent, l'action est abandonnée.
pub async fn drain(app: &AppHandle, pool: &SqlitePool, account_id: &str) {
    if let Err(e) = try_drain(app, pool, account_id).await {
        tracing::warn!(account = %account_id, "queued actions: {e}");
    }
}

async fn try_drain(app: &AppHandle, pool: &SqlitePool, account_id: &str) -> Result<()> {
    let rows: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT id, step, refusals FROM pending_actions WHERE account_id = ? ORDER BY id",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut remote = Remote::open(pool, account_id).await?;
    for (id, step, refusals) in rows {
        let result = match serde_json::from_str::<Step>(&step) {
            Ok(step) => step.run(&mut remote, pool, account_id).await,
            Err(e) => Err(e.into()), // illisible (version précédente) : traité comme un refus, abandonné ensuite
        };
        match result {
            Ok(()) => remove(pool, id).await?,
            Err(e) if e.is_offline() => return Ok(()), // le reste attend la prochaine passe
            Err(e) => {
                tracing::warn!(account = %account_id, "queued action refused: {e}");
                let wire = e.to_wire();
                if refusals + 1 >= MAX_REFUSALS {
                    remove(pool, id).await?;
                    let _ = app.emit(
                        "actions:dropped",
                        Dropped {
                            account_id: account_id.to_string(),
                            error: wire,
                        },
                    );
                } else {
                    sqlx::query(
                        "UPDATE pending_actions SET refusals = refusals + 1, last_error = ? WHERE id = ?",
                    )
                    .bind(&wire)
                    .bind(id)
                    .execute(pool)
                    .await?;
                }
                // Après une erreur, la session peut être dans un état douteux : on repart d'une connexion neuve.
                remote = Remote::open(pool, account_id).await?;
            }
        }
    }
    remote.release();
    Ok(())
}

async fn remove(pool: &SqlitePool, id: i64) -> Result<()> {
    sqlx::query("DELETE FROM pending_actions WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(op: Op) -> Step {
        Step {
            at: Place {
                path: "INBOX".into(),
                remote_id: None,
            },
            msgs: vec![Msg {
                uid: 7,
                remote_id: None,
            }],
            op,
            uid_validity: Some(3),
        }
    }

    #[test]
    fn etape_relue_a_l_identique() {
        for op in [
            Op::Flag {
                flag: Flag::Seen,
                on: true,
            },
            Op::Move {
                to: Dest::Role(ServerDestination::Archive),
            },
            Op::Copy {
                to: Place {
                    path: "Factures".into(),
                    remote_id: Some("mb1".into()),
                },
            },
            Op::Destroy,
        ] {
            let s = step(op);
            let back: Step = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
            assert_eq!(back, s);
        }
    }

    #[tokio::test]
    async fn file_dans_l_ordre_et_par_compte() {
        let pool = crate::db::init_memory().await.unwrap();
        sqlx::query("INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('a','a@x.fr','a','i','s'),('b','b@x.fr','b','i','s')")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!waiting(&pool, "a").await.unwrap());
        let steps = [
            step(Op::Destroy),
            step(Op::Flag {
                flag: Flag::Flagged,
                on: false,
            }),
        ];
        enqueue(&pool, "a", &steps).await.unwrap();
        assert!(waiting(&pool, "a").await.unwrap());
        assert!(!waiting(&pool, "b").await.unwrap());
        let kept: Vec<String> = sqlx::query_scalar(
            "SELECT step FROM pending_actions WHERE account_id = 'a' ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let kept: Vec<Step> = kept
            .iter()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(kept, steps);
    }

    /// Tant que la file du compte n'est pas vide, une nouvelle action passe derrière sans contacter le serveur (ni
    /// lire le trousseau : le compte d'essai n'a pas de secret, l'ouvrir échouerait).
    #[tokio::test]
    async fn file_non_vide_l_action_passe_derriere() {
        let pool = crate::db::init_memory().await.unwrap();
        sqlx::query("INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('a','a@x.fr','a','i','s')")
            .execute(&pool)
            .await
            .unwrap();
        enqueue(&pool, "a", &[step(Op::Destroy)]).await.unwrap();
        run_or_queue(
            &pool,
            "a",
            &[step(Op::Flag {
                flag: Flag::Seen,
                on: true,
            })],
        )
        .await
        .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pending_actions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
    }
}

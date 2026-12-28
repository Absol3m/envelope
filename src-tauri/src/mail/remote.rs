//! Interface commune vers le serveur d'un compte (#12) : ce que les actions de l'utilisateur demandent au serveur
//! (drapeaux, déplacer, copier, supprimer, vider, relire un message, brouillons), l'envoi et l'essai de connexion,
//! quel que soit le protocole.
//!
//! Un enum plutôt qu'un trait objet : l'ensemble des protocoles est fermé et connu ici, chaque opération dit pour
//! chacun ce qu'elle fait (pas de `async-trait`, pas d'allocation par appel). La synchro, dont la forme diffère trop
//! d'un protocole à l'autre (UID et IDLE contre états et `*/changes`), a une boucle par protocole (`sync::imap`,
//! `sync::jmap`) autour d'un tronc commun.
//!
//! Un message se désigne par son dossier (`Place`) et son `uid` local ; JMAP y ajoute l'identifiant du serveur
//! (`remote_id`), IMAP s'en passe (le chemin et l'UID suffisent).

use std::collections::{BTreeMap, HashMap};

use envelope_core::kinds::Protocol;
use envelope_core::role::FolderRole;
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::error::{AppError, Result};
use crate::mail::account::{self, Account, Credential};
use crate::mail::smtp::{self, OutgoingMessage, Sealed};
use crate::mail::{imap, jmap, sessions};

/// Dossier tel que le serveur le désigne : chemin IMAP, ou boîte JMAP (`remote_id`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub path: String,
    pub remote_id: Option<String>,
}

/// Message tel que le serveur le désigne : UID IMAP, ou identifiant JMAP (`remote_id`, avec un `uid` local).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Msg {
    pub uid: i64,
    pub remote_id: Option<String>,
}

/// Drapeau d'un message que l'utilisateur change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Flag {
    Seen,
    Flagged,
}

impl Flag {
    fn imap(self) -> &'static str {
        match self {
            Flag::Seen => "\\Seen",
            Flag::Flagged => "\\Flagged",
        }
    }
}

/// Connexion au serveur d'un compte, le temps d'une opération. `release()` la rend réutilisable (IMAP : remise en
/// réserve, voir `sessions`) ; abandonnée autrement (erreur, `?`), elle est fermée.
pub enum Remote {
    Imap(sessions::Lease),
    Jmap(jmap::Client),
}

impl Remote {
    /// Serveur du compte (identifiants lus au trousseau seulement s'il faut se connecter).
    pub async fn open(pool: &SqlitePool, account_id: &str) -> Result<Self> {
        let acct = account::get(pool, account_id).await?;
        match acct.protocol {
            Protocol::Imap => Ok(Self::Imap(sessions::acquire(pool, account_id).await?)),
            Protocol::Jmap => {
                let cred = account::resolve_credential(&acct).await?;
                Ok(Self::Jmap(jmap::Client::open(&acct, &cred).await?))
            }
        }
    }

    /// `open` pour un appelant qui a déjà le compte et ses identifiants.
    pub async fn open_with(account: &Account, cred: &Credential) -> Result<Self> {
        match account.protocol {
            Protocol::Imap => Ok(Self::Imap(sessions::acquire_with(account, cred).await?)),
            Protocol::Jmap => Ok(Self::Jmap(jmap::Client::open(account, cred).await?)),
        }
    }

    /// Opération menée à son terme : la connexion peut resservir.
    pub fn release(self) {
        match self {
            Self::Imap(lease) => lease.release(),
            Self::Jmap(_) => {} // HTTP : rien à garder ouvert (le client garde sa session en cache)
        }
    }

    /// UIDVALIDITY actuelle du dossier (IMAP) ; `None` en JMAP, dont les identifiants ne changent pas.
    pub async fn validity(&mut self, at: &Place) -> Result<Option<i64>> {
        match self {
            Self::Imap(s) => Ok(s.select(&at.path).await?.uid_validity.map(i64::from)),
            Self::Jmap(_) => Ok(None),
        }
    }

    /// Pose ou retire un drapeau.
    pub async fn set_flag(&mut self, at: &Place, msgs: &[Msg], flag: Flag, on: bool) -> Result<()> {
        match self {
            Self::Imap(s) => {
                s.select(&at.path).await?;
                store_flag(s, &uid_set(msgs), flag.imap(), on).await
            }
            Self::Jmap(c) => c.set_keyword(msgs, flag, on).await,
        }
    }

    /// Déplace vers `to` (même compte).
    pub async fn move_to(&mut self, at: &Place, msgs: &[Msg], to: &Place) -> Result<()> {
        match self {
            Self::Imap(s) => {
                s.select(&at.path).await?;
                let uids = uid_set(msgs);
                // `UID MOVE` (RFC 6851) si le serveur le connaît, sinon COPY + \Deleted + EXPUNGE.
                if s.capabilities().await?.has_str("MOVE") {
                    s.uid_mv(&uids, &to.path).await?;
                } else {
                    s.uid_copy(&uids, &to.path).await?;
                    store_flag(s, &uids, "\\Deleted", true).await?;
                    expunge(s, &uids).await?;
                }
                Ok(())
            }
            Self::Jmap(c) => c.move_to(msgs, at, Some(to)).await,
        }
    }

    /// Copie vers `to` sans retirer d'ici (Gmail : ajouter un libellé ; JMAP : une boîte de plus).
    pub async fn copy_to(&mut self, at: &Place, msgs: &[Msg], to: &Place) -> Result<()> {
        match self {
            Self::Imap(s) => {
                s.select(&at.path).await?;
                s.uid_copy(uid_set(msgs), &to.path).await?;
                Ok(())
            }
            Self::Jmap(c) => c.add_to(msgs, to).await,
        }
    }

    /// Supprime définitivement ces messages de ce dossier.
    pub async fn destroy(&mut self, at: &Place, msgs: &[Msg]) -> Result<()> {
        match self {
            Self::Imap(s) => {
                s.select(&at.path).await?;
                let uids = uid_set(msgs);
                store_flag(s, &uids, "\\Deleted", true).await?;
                expunge(s, &uids).await
            }
            Self::Jmap(c) => c.move_to(msgs, at, None).await,
        }
    }

    /// Vide le dossier (corbeille, spam).
    pub async fn empty(&mut self, at: &Place) -> Result<()> {
        match self {
            Self::Imap(s) => {
                if s.select(&at.path).await?.exists > 0 {
                    store_flag(s, "1:*", "\\Deleted", true).await?;
                    expunge(s, "1:*").await?;
                }
                Ok(())
            }
            Self::Jmap(c) => c.empty(at).await,
        }
    }

    /// Dossier de ce rôle sur le serveur, créé sous `default_name` s'il n'existe pas (boîte neuve).
    pub async fn role_folder(&mut self, role: FolderRole, default_name: &str) -> Result<Place> {
        match self {
            Self::Imap(s) => Ok(Place {
                path: imap::find_or_create(s, role, default_name).await?,
                remote_id: None,
            }),
            Self::Jmap(c) => c.role_mailbox(role, default_name).await,
        }
    }

    /// Dépose une nouvelle version de brouillon dans `at` ; rend le message déposé et la validité du dossier (IMAP).
    pub async fn append_draft(&mut self, at: &Place, raw: &[u8]) -> Result<(Msg, Option<i64>)> {
        match self {
            Self::Imap(s) => {
                let validity = s.select(&at.path).await?.uid_validity.map(i64::from);
                s.append(&at.path, Some("(\\Draft \\Seen)"), None, raw)
                    .await?;
                // La nouvelle version a le plus grand UID du dossier (liste complète, fiable : la recherche, elle, ne
                // l'est pas aussitôt).
                let uid = s
                    .uid_search("ALL")
                    .await?
                    .into_iter()
                    .max()
                    .map(i64::from)
                    .ok_or_else(|| {
                        AppError::Invalid(msg!(
                            "draft.not_in_folder",
                            "draft saved but not found in the folder"
                        ))
                    })?;
                Ok((
                    Msg {
                        uid,
                        remote_id: None,
                    },
                    validity,
                ))
            }
            Self::Jmap(c) => {
                let id = c
                    .import(raw, jmap::mailbox_id(at)?, &["$draft", "$seen"])
                    .await?;
                Ok((
                    Msg {
                        uid: 0,
                        remote_id: Some(id),
                    },
                    None,
                ))
            }
        }
    }

    /// Supprime des versions remplacées d'un brouillon, rangées par chemin de dossier.
    pub async fn destroy_drafts(&mut self, by_path: &BTreeMap<String, Vec<Msg>>) -> Result<()> {
        match self {
            Self::Imap(_) => {
                for (path, msgs) in by_path.iter().filter(|(_, m)| !m.is_empty()) {
                    let at = Place {
                        path: path.clone(),
                        remote_id: None,
                    };
                    self.destroy(&at, msgs).await?;
                }
                Ok(())
            }
            // Un brouillon n'est que dans « Brouillons » : détruit en entier.
            Self::Jmap(c) => {
                let ids = by_path
                    .values()
                    .flatten()
                    .filter_map(|m| m.remote_id.clone())
                    .collect::<Vec<_>>();
                if ids.is_empty() {
                    return Ok(());
                }
                c.destroy(ids).await
            }
        }
    }

    /// Messages bruts, par `uid` ; un message absent du serveur manque simplement à la réponse.
    pub async fn fetch_raw(&mut self, at: &Place, msgs: &[Msg]) -> Result<HashMap<i64, Vec<u8>>> {
        match self {
            Self::Imap(s) => {
                s.select(&at.path).await?;
                let mut out = HashMap::new();
                let mut stream = s.uid_fetch(uid_set(msgs), "(UID BODY.PEEK[])").await?;
                while let Some(item) = stream.try_next().await? {
                    if let (Some(uid), Some(raw)) = (item.uid, item.body()) {
                        out.insert(i64::from(uid), raw.to_vec());
                    }
                }
                Ok(out)
            }
            Self::Jmap(c) => c.fetch_raw(msgs).await,
        }
    }
}

#[cfg(test)]
impl Remote {
    /// Session IMAP d'un essai sur un vrai serveur.
    pub fn imap(&mut self) -> &mut imap::ImapSession {
        match self {
            Self::Imap(s) => s,
            Self::Jmap(_) => panic!("compte IMAP attendu"),
        }
    }
}

/// Liste d'UID au format IMAP (`3,7,12`).
fn uid_set(msgs: &[Msg]) -> String {
    imap::uid_set(&msgs.iter().map(|m| m.uid).collect::<Vec<_>>())
}

async fn store_flag(
    session: &mut imap::ImapSession,
    uids: &str,
    flag: &str,
    on: bool,
) -> Result<()> {
    let op = if on { "+FLAGS.SILENT" } else { "-FLAGS.SILENT" };
    session
        .uid_store(uids, format!("{op} ({flag})"))
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    Ok(())
}

/// Efface les messages marqués `\Deleted` de cet ensemble d'UID.
async fn expunge(session: &mut imap::ImapSession, uids: &str) -> Result<()> {
    session
        .uid_expunge(uids)
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    Ok(())
}

/// Message à envoyer : ordinaire (construit ici), ou déjà construit, signé ou chiffré.
#[derive(Clone, Copy)]
pub enum Outgoing<'a> {
    Plain(&'a OutgoingMessage),
    Sealed(&'a Sealed),
}

/// Envoie le message par le protocole du compte ; rend sa forme brute (copie dans « Envoyés » quand le serveur ne la
/// range pas lui-même). Serveur injoignable : `AppError::Unreachable` (le message peut attendre en boîte d'envoi).
pub async fn send(account: &Account, cred: &Credential, out: Outgoing<'_>) -> Result<Vec<u8>> {
    match account.protocol {
        Protocol::Imap => match out {
            Outgoing::Plain(m) => smtp::send(account, cred, m).await,
            Outgoing::Sealed(s) => smtp::send_sealed(account, cred, s).await,
        },
        Protocol::Jmap => {
            let sealed = match out {
                Outgoing::Plain(m) => Sealed::of(&smtp::build_message(account, m)?),
                Outgoing::Sealed(s) => s.clone(),
            };
            jmap::Client::open(account, cred)
                .await?
                .submit(account, &sealed)
                .await?;
            Ok(sealed.raw)
        }
    }
}

/// Essai des identifiants et des serveurs, sans rien changer (création d'un compte).
pub async fn test(account: &Account, cred: &Credential) -> Result<()> {
    match account.protocol {
        Protocol::Imap => {
            let imap_check = async {
                let mut session = imap::connect(account, cred).await?; // hôte, TLS, authentification
                let _ = session.logout().await;
                Ok::<_, AppError>(())
            };
            // Les deux serveurs sont indépendants : essais en parallèle.
            tokio::try_join!(imap_check, smtp::test(account, cred)).map(drop)
        }
        Protocol::Jmap => jmap::Client::open_fresh(account, cred).await.map(drop), // vérifie vraiment les identifiants
    }
}

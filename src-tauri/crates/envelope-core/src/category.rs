//! Boîte intelligente : catégorie d'un message, tirée de ses en-têtes à l'arrivée, sans IA ni service extérieur.
//!
//! - **Notifications** : message automatique (`Auto-Submitted`, RFC 3834, autre que `no`) ou expéditeur machine
//!   (partie locale `noreply`, `notifications`, `alert`, `mailer-daemon`…).
//! - **Lettres d'information** : message de liste de diffusion (`List-Id`, `List-Unsubscribe`, `Precedence: bulk|list`).
//! - **Prioritaire** : tout le reste, dont les messages écrits par quelqu'un et les nôtres.
//!
//! La conversation prend la catégorie de son dernier message : y répondre la rend prioritaire.
//! Port côté interface (démo) : `classify` de `src/lib/categories.ts`, rejoué par le contrat de la liste.

use serde::{Deserialize, Serialize};

/// Catégorie d'un message ou d'une conversation (`messages.category`, `threads.category`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum Category {
    Priority,
    Newsletters,
    Notifications,
}

/// Fragments d'une partie locale d'expéditeur machine (comparés en minuscules, « contient »). Même liste dans le
/// remplissage de la migration 0039 (vérifié par un test de l'application) et dans `src/lib/categories.ts`.
pub const MACHINE_SENDERS: [&str; 15] = [
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "do_not_reply",
    "ne-pas-repondre",
    "nepasrepondre",
    "ne_pas_repondre",
    "notification",
    "notify",
    "alert",
    "mailer-daemon",
    "postmaster",
    "bounce",
];

/// Ce qu'il faut savoir d'un message pour le classer.
#[derive(Debug, Default, Clone, Copy)]
pub struct Signals<'a> {
    pub from_addr: &'a str,
    /// `List-Id`, `List-Unsubscribe` ou `Precedence: bulk|list` présent.
    pub list: bool,
    /// `Auto-Submitted` présent et différent de `no`.
    pub auto_submitted: bool,
}

pub fn classify(s: Signals<'_>) -> Category {
    let local = s
        .from_addr
        .rsplit_once('@')
        .map_or(s.from_addr, |(l, _)| l)
        .to_ascii_lowercase();
    if s.auto_submitted || MACHINE_SENDERS.iter().any(|m| local.contains(m)) {
        Category::Notifications
    } else if s.list {
        Category::Newsletters
    } else {
        Category::Priority
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(from_addr: &str, list: bool, auto_submitted: bool) -> Category {
        classify(Signals {
            from_addr,
            list,
            auto_submitted,
        })
    }

    #[test]
    fn classe_par_en_tetes_puis_expediteur() {
        assert_eq!(c("alice@x.fr", false, false), Category::Priority);
        assert_eq!(c("news@x.fr", true, false), Category::Newsletters);
        assert_eq!(c("No-Reply@x.fr", false, false), Category::Notifications);
        assert_eq!(
            c("notifications@github.com", true, false),
            Category::Notifications
        );
        assert_eq!(c("alice@x.fr", false, true), Category::Notifications);
        // Le domaine ne compte pas : seule la partie locale dit « machine ».
        assert_eq!(c("alice@noreply.x.fr", false, false), Category::Priority);
    }
}

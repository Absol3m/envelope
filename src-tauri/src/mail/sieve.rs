//! Règles locales traduites en script Sieve (RFC 5228), pour que le serveur les applique même application fermée.
//!
//! Seul ce qui se traduit **sans écart** part sur le serveur : expéditeur, destinataire et objet (`de:`, `à:`,
//! `objet:` → `header :contains`), et les actions marquer lu, suivre (`imap4flags`) et déplacer (`fileinto`).
//! Une règle à texte libre, à date, à `dans:`, à pièce jointe ou à « suivi » reste locale : une approximation côté
//! serveur pourrait classer à tort (le texte libre local cherche des débuts de mots sans accents, Sieve des
//! sous-chaînes). « non lu » est vrai à l'arrivée : ignoré.
//!
//! Même ordre et même arrêt que `rules::apply` : les règles dans l'ordre, chacune ajoute ses drapeaux, la première
//! qui déplace termine (`stop`). Le script est du texte écrit ici (une bibliothèque Sieve sous licence compatible
//! manque) : chaînes échappées selon la RFC 5228 §2.4.2, aucun nom de règle hors commentaire nettoyé.

use envelope_core::search::{parse_search, SearchSpec};
use serde::Serialize;
use sqlx::SqlitePool;
use ts_rs::TS;

use crate::error::{AppError, Result};
use crate::mail::managesieve::{Link, Sieve, PORT};
use crate::mail::sync::decode_mutf7;
use crate::mail::{account, actions};
use crate::rules::{self, MoveTo, Rule};

/// Nom du script sur le serveur.
pub const SCRIPT_NAME: &str = "envelope";

/// Chaîne Sieve entre guillemets : `\` et `"` échappés (RFC 5228 §2.4.2) ; les fins de ligne y sont permises mais
/// n'ont rien à faire dans un critère : remplacées par une espace.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Pourquoi une règle reste locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "SieveKept")]
#[serde(rename_all = "lowercase")]
pub enum Kept {
    /// Critère sans équivalent exact côté serveur (texte libre, date, dossier, pièce jointe, suivi).
    Condition,
    /// Dossier de destination inconnu pour ce compte (synchro pas encore faite).
    Destination,
}

/// Tests Sieve de la condition, ou `None` si elle ne se traduit pas sans écart.
fn tests(spec: &SearchSpec) -> Option<Vec<String>> {
    // Déstructuration complète : un nouveau critère de recherche oblige à décider s'il se traduit.
    let SearchSpec {
        text,
        from,
        to,
        subject,
        before,
        after,
        folders,
        anywhere,
        attachment,
        unread: _,
        starred,
    } = spec;
    let untranslatable = !text.trim().is_empty()
        || before.is_some()
        || after.is_some()
        || !folders.is_empty()
        || *anywhere
        || *attachment
        || *starred;
    if untranslatable {
        return None;
    }
    let header = |names: &str, v: &String| format!("header :contains {names} {}", quoted(v));
    let tests: Vec<String> = (from.iter().map(|v| header("\"from\"", v)))
        .chain(to.iter().map(|v| header("[\"to\", \"cc\"]", v)))
        .chain(subject.iter().map(|v| header("\"subject\"", v)))
        .collect();
    // Rien que « non lu » : toujours vrai à l'arrivée, mais une règle sans critère traduisible n'en est pas une.
    (!tests.is_empty()).then_some(tests)
}

/// Script Sieve d'un compte : son texte, les extensions qu'il demande, les règles restées locales.
#[derive(Debug)]
pub struct Script {
    pub text: String,
    pub requires: Vec<&'static str>,
    pub kept: Vec<SieveKeptRule>,
}

/// Script des règles actives qui concernent ce compte ; `folder` donne le chemin (UTF-8) du dossier de destination.
pub fn script(
    rules: &[Rule],
    account_id: &str,
    folder: impl Fn(MoveTo) -> Option<String>,
) -> Script {
    let mut body = String::new();
    let mut kept = Vec::new();
    let (mut flags, mut moves) = (false, false);
    for r in rules.iter().filter(|r| r.applies_to(account_id)) {
        let keep = |reason| SieveKeptRule {
            name: r.name.clone(),
            reason,
        };
        let Some(tests) = tests(&parse_search(&r.query)) else {
            kept.push(keep(Kept::Condition));
            continue;
        };
        let dest = match r.move_to {
            Some(m) => match folder(m) {
                Some(path) => Some(path),
                None => {
                    kept.push(keep(Kept::Destination));
                    continue;
                }
            },
            None => None,
        };
        let name: String = r.name.chars().filter(|c| !c.is_control()).collect();
        body.push_str(&format!("# {name}\n"));
        let cond = match tests.as_slice() {
            [one] => one.clone(),
            many => format!("allof ({})", many.join(", ")),
        };
        body.push_str(&format!("if {cond} {{\n"));
        if r.mark_read {
            body.push_str("  addflag \"\\\\Seen\";\n");
            flags = true;
        }
        if r.star {
            body.push_str("  addflag \"\\\\Flagged\";\n");
            flags = true;
        }
        if let Some(path) = dest {
            body.push_str(&format!("  fileinto {};\n  stop;\n", quoted(&path)));
            moves = true;
        }
        body.push_str("}\n");
    }
    let requires: Vec<&'static str> = [(moves, "fileinto"), (flags, "imap4flags")]
        .into_iter()
        .filter_map(|(on, ext)| on.then_some(ext))
        .collect();
    let mut text = String::from("# Envelope : règles de l'application, installées sur le serveur. Écrasé à chaque installation.\n");
    if !requires.is_empty() {
        let list: Vec<String> = requires.iter().map(|e| quoted(e)).collect();
        text.push_str(&format!("require [{}];\n", list.join(", ")));
    }
    text.push_str(&body);
    Script {
        text,
        requires,
        kept,
    }
}

/// Règle restée locale, et pourquoi.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct SieveKeptRule {
    pub name: String,
    pub reason: Kept,
}

/// Filtres du serveur pour un compte.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SieveState {
    /// Notre script est installé et actif.
    pub installed: bool,
    /// Un autre script est actif : l'installer le remplacerait, ce qui est refusé (filtres posés ailleurs, répondeur…).
    pub other_active: Option<String>,
    /// Règles qui ne partent pas sur le serveur.
    pub kept: Vec<SieveKeptRule>,
}

/// Script du compte d'après ses règles et ses dossiers (chemins décodés : Sieve parle UTF-8). Seules les
/// destinations des règles du compte sont cherchées.
async fn script_for(pool: &SqlitePool, account_id: &str) -> Result<Script> {
    let rules = rules::list(pool).await?;
    let mut paths = Vec::new();
    for m in MoveTo::ALL {
        if rules
            .iter()
            .any(|r| r.applies_to(account_id) && r.move_to == Some(m))
        {
            let path = actions::destination(pool, account_id, m.destination())
                .await?
                .map(|p| p.path);
            paths.push((m, path.map(|p| decode_mutf7(&p))));
        }
    }
    Ok(script(&rules, account_id, |m| {
        paths
            .iter()
            .find(|(k, _)| *k == m)
            .and_then(|(_, p)| p.clone())
    }))
}

async fn open(pool: &SqlitePool, account_id: &str) -> Result<Sieve> {
    let acct = account::get(pool, account_id).await?;
    if !acct.may_offer_sieve() {
        return Err(AppError::Invalid(msg!(
            "sieve.unsupported",
            "this provider doesn't offer server filters (ManageSieve)"
        )));
    }
    let cred = account::resolve_credential(&acct).await?;
    Sieve::open(
        &acct.imap_host,
        PORT,
        &cred,
        Link::StartTls,
        crate::tls::client_config()?,
    )
    .await
}

type Scripts = [io_managesieve::rfc5804::listscripts::ManagesieveScript];

/// Le script actif s'il n'est pas le nôtre.
fn other_active(scripts: &Scripts) -> Option<String> {
    scripts
        .iter()
        .find(|s| s.active && s.name != SCRIPT_NAME)
        .map(|s| s.name.clone())
}

fn ours_active(scripts: &Scripts) -> bool {
    scripts.iter().any(|s| s.active && s.name == SCRIPT_NAME)
}

pub async fn state(pool: &SqlitePool, account_id: &str) -> Result<SieveState> {
    let mut sieve = open(pool, account_id).await?;
    let scripts = sieve.list().await?;
    Ok(SieveState {
        installed: ours_active(&scripts),
        other_active: other_active(&scripts),
        kept: script_for(pool, account_id).await?.kept,
    })
}

/// Dépose le script et l'active, sauf si un autre script est actif ; le serveur le compile (refus = erreur).
async fn install_on(sieve: &mut Sieve, script: Script) -> Result<SieveState> {
    if let Some(name) = other_active(&sieve.list().await?) {
        return Err(AppError::Invalid(msg!(
            "sieve.other_active",
            "another filter script is active on the server (“{name}”): installing would replace it",
            name = name
        )));
    }
    if let Some(ext) = script
        .requires
        .iter()
        .find(|ext| !sieve.extensions.iter().any(|e| e == *ext))
    {
        return Err(AppError::Invalid(msg!(
            "sieve.missing_extension",
            "the server doesn't support the Sieve extension “{ext}”",
            ext = ext
        )));
    }
    sieve.put(SCRIPT_NAME, &script.text).await?;
    sieve.activate(Some(SCRIPT_NAME)).await?;
    Ok(SieveState {
        installed: true,
        other_active: None,
        kept: script.kept,
    })
}

pub async fn install(pool: &SqlitePool, account_id: &str) -> Result<SieveState> {
    let script = script_for(pool, account_id).await?;
    let mut sieve = open(pool, account_id).await?;
    install_on(&mut sieve, script).await
}

/// Désactive puis supprime notre script (les autres ne sont pas touchés) ; rend l'état sans les règles locales.
async fn remove_on(sieve: &mut Sieve) -> Result<SieveState> {
    let scripts = sieve.list().await?;
    if ours_active(&scripts) {
        sieve.activate(None).await?;
    }
    if scripts.iter().any(|s| s.name == SCRIPT_NAME) {
        sieve.delete(SCRIPT_NAME).await?;
    }
    Ok(SieveState {
        installed: false,
        other_active: other_active(&scripts),
        kept: Vec::new(),
    })
}

pub async fn remove(pool: &SqlitePool, account_id: &str) -> Result<SieveState> {
    let mut sieve = open(pool, account_id).await?;
    let state = remove_on(&mut sieve).await?;
    Ok(SieveState {
        kept: script_for(pool, account_id).await?.kept,
        ..state
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, query: &str, mark_read: bool, star: bool, move_to: Option<MoveTo>) -> Rule {
        Rule {
            id: 0,
            name: name.into(),
            enabled: true,
            account_id: None,
            query: query.into(),
            mark_read,
            star,
            move_to,
        }
    }

    #[test]
    fn traduit_expediteur_objet_et_actions_dans_l_ordre() {
        let rules = [
            rule(
                "Factures",
                "de:compta objet:facture",
                true,
                false,
                Some(MoveTo::Archive),
            ),
            rule("Chef", "from:boss@x.fr", false, true, None),
            rule(
                "Liste",
                "to:liste@x.fr non-lu",
                false,
                false,
                Some(MoveTo::Junk),
            ),
        ];
        let Script {
            text: s,
            requires,
            kept,
        } = script(&rules, "a", |m| Some(format!("{m:?}")));
        assert!(kept.is_empty());
        assert_eq!(requires, ["fileinto", "imap4flags"]);
        assert_eq!(
            s,
            "# Envelope : règles de l'application, installées sur le serveur. Écrasé à chaque installation.\n\
             require [\"fileinto\", \"imap4flags\"];\n\
             # Factures\n\
             if allof (header :contains \"from\" \"compta\", header :contains \"subject\" \"facture\") {\n  addflag \"\\\\Seen\";\n  fileinto \"Archive\";\n  stop;\n}\n\
             # Chef\n\
             if header :contains \"from\" \"boss@x.fr\" {\n  addflag \"\\\\Flagged\";\n}\n\
             # Liste\n\
             if header :contains [\"to\", \"cc\"] \"liste@x.fr\" {\n  fileinto \"Junk\";\n  stop;\n}\n"
        );
    }

    #[test]
    fn ce_qui_ne_se_traduit_pas_reste_local() {
        let rules = [
            rule("Texte", "budget", true, false, None),
            rule("Date", "de:a avant:2026-01", true, false, None),
            rule("PJ", "de:a pj", true, false, None),
            rule("Suivi", "de:a suivi", true, false, None),
            rule("Non lu seul", "non-lu", true, false, None),
            rule("Sans dossier", "de:a", false, false, Some(MoveTo::Trash)),
        ];
        let Script {
            text: s,
            requires,
            kept,
        } = script(&rules, "a", |_| None);
        assert!(!s.contains("if "), "{s}");
        assert!(!s.contains("require") && requires.is_empty(), "{s}");
        assert_eq!(kept.len(), 6);
        assert_eq!(kept[5].name, "Sans dossier");
        assert_eq!(kept[5].reason, Kept::Destination);
    }

    #[test]
    fn regles_d_un_autre_compte_ou_desactivees_ignorees() {
        let mut other = rule("Autre", "de:a", true, false, None);
        other.account_id = Some("b".into());
        let mut off = rule("Éteinte", "de:a", true, false, None);
        off.enabled = false;
        let Script { text: s, kept, .. } = script(&[other, off], "a", |_| None);
        assert!(!s.contains("if ") && kept.is_empty());
    }

    #[test]
    fn chaines_et_noms_echappes() {
        let rules = [rule(
            "Nom\n} discard; #",
            r#"de:"a\"b\\c""#,
            true,
            false,
            None,
        )];
        let s = script(&rules, "a", |_| None).text;
        assert!(s.contains("# Nom} discard; #\n"), "{s}"); // commentaire sur une seule ligne
        assert!(!s.contains("\ndiscard"));
        assert_eq!(quoted("a\"b\\c\nd"), r#""a\"b\\c d""#);
    }

    /// Installation réelle : Dovecot (Pigeonhole) compile le script, l'active, puis on le retire.
    /// `ENVELOPE_TEST_SIEVE=127.0.0.1:4190 cargo test -p envelope sieve_reel -- --ignored` (scripts/imap-test-server.sh).
    #[tokio::test]
    #[ignore = "demande un serveur ManageSieve : ENVELOPE_TEST_SIEVE=hôte:port (scripts/imap-test-server.sh)"]
    async fn sieve_reel() {
        let addr = std::env::var("ENVELOPE_TEST_SIEVE").expect("ENVELOPE_TEST_SIEVE");
        let (host, port) = addr.rsplit_once(':').unwrap();
        let cred = account::Credential::Password {
            user: format!("u{}", uuid::Uuid::new_v4().simple()),
            password: "pass".into(),
        };
        let mut s = Sieve::open(
            host,
            port.parse().unwrap(),
            &cred,
            Link::Cleartext,
            crate::tls::client_config().unwrap(),
        )
        .await
        .unwrap();
        let rules = [
            rule(
                "Factures",
                r#"de:compta objet:"facture \"pro\"""#,
                true,
                false,
                Some(MoveTo::Archive),
            ),
            rule("Chef", "from:boss@x.fr", false, true, None),
        ];
        let make = || script(&rules, "a", |_| Some("Archives/Été".into()));
        assert!(make().kept.is_empty());
        install_on(&mut s, make()).await.unwrap();
        let listed = s.list().await.unwrap();
        assert!(ours_active(&listed) && other_active(&listed).is_none());
        // Réinstaller remplace le nôtre sans conflit.
        install_on(&mut s, make()).await.unwrap();
        // Un script invalide est refusé par le serveur.
        assert!(s.put("casse", "if true {").await.is_err());
        // Un autre script actif bloque l'installation.
        s.put("autre", "keep;").await.unwrap();
        s.activate(Some("autre")).await.unwrap();
        assert!(install_on(&mut s, make()).await.is_err());
        s.activate(Some(SCRIPT_NAME)).await.unwrap();
        let st = remove_on(&mut s).await.unwrap();
        assert!(!st.installed && st.other_active.is_none(), "{st:?}");
        assert!(s
            .list()
            .await
            .unwrap()
            .iter()
            .all(|x| x.name != SCRIPT_NAME));
    }
}

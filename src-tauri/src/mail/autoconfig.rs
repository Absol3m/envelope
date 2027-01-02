//! Détection automatique des serveurs d'un compte, dans l'esprit de Thunderbird.
//!
//! Ordre : table intégrée → autoconfig publié par le domaine → base ISPDB de Mozilla →
//! enregistrements SRV (RFC 6186, RFC 8314 ; après l'ISPDB, qui donne aussi l'identifiant et l'OAuth2, ce que
//! le SRV ne dit pas) → enregistrement MX (fournisseur qui héberge le domaine) →
//! hypothèse `imap.<domaine>`.
//! Les fichiers `config-v1.1.xml` sont une entrée non fiable : hôtes, ports et domaine validés.
//! Vie privée : l'interrogation d'ISPDB révèle le domaine (pas l'adresse) à Mozilla, comme Thunderbird.

use std::time::Duration;

use crate::error::{AppError, Result};
use crate::mail::account::{
    self, Discovered, DiscoverySource, PasswordPolicy, Security, ServerConfig,
};
use crate::mail::oauth::OAuthProvider;
use envelope_core::kinds::Provider;
use hickory_resolver::proto::rr::{RData, RecordType};

const ISPDB: &str = "https://autoconfig.thunderbird.net/v1.1";
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY: usize = 256 * 1024;

fn http() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let client = crate::tls::http_builder()?
        .timeout(FETCH_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

/// Domaine (en minuscules) d'une adresse, validé comme nom d'hôte avant toute requête réseau.
pub(crate) fn email_domain(email: &str) -> Result<String> {
    email
        .rsplit_once('@')
        .map(|(_, d)| d.trim().to_lowercase())
        .filter(|d| valid_hostname(d) && d.contains('.'))
        .ok_or_else(|| {
            AppError::Invalid(msg!(
                "address.invalid",
                "invalid address: {email}",
                email = email
            ))
        })
}

/// Détecte les serveurs pour `email` (le domaine est validé avant toute requête réseau).
pub async fn detect(email: &str) -> Result<Discovered> {
    let email = email.trim();
    let domain = email_domain(email)?;

    if let Some(found) = builtin(&domain, email, DiscoverySource::Builtin) {
        return Ok(found);
    }
    // Autoconfig du domaine (deux emplacements usuels) et ISPDB, en parallèle ; priorité à l'ordre.
    let urls = [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
        format!("{ISPDB}/{domain}"),
    ];
    // SRV et MX partent avec : réponses DNS rapides, et le repli ne paie pas deux attentes successives.
    let resolver = resolver();
    let (a, b, c, srv, mx) = tokio::join!(
        fetch_config(&urls[0], true, &domain, email),
        fetch_config(&urls[1], true, &domain, email),
        fetch_config(&urls[2], false, &domain, email),
        srv_discover(resolver.as_ref(), &domain, email),
        mx_registrable_domain(resolver.as_ref(), &domain),
    );
    if let Some(d) = a.or(b) {
        return Ok(with_source(d, DiscoverySource::Autoconfig));
    }
    if let Some(d) = c {
        return Ok(with_source(d, DiscoverySource::Ispdb));
    }
    if let Some(d) = srv {
        return Ok(d);
    }
    // Domaine personnalisé hébergé chez un fournisseur : on regarde où pointe le MX.
    if let Some(mx_domain) = mx {
        if let Some(found) = builtin(&mx_domain, email, DiscoverySource::Mx) {
            return Ok(found);
        }
        if let Some(d) =
            fetch_config(&format!("{ISPDB}/{mx_domain}"), false, &mx_domain, email).await
        {
            return Ok(with_source(d, DiscoverySource::Mx));
        }
    }
    Ok(account::guess(&domain, email))
}

fn with_source(mut d: Discovered, source: DiscoverySource) -> Discovered {
    d.source = source;
    d
}

fn builtin(domain: &str, email: &str, source: DiscoverySource) -> Option<Discovered> {
    let (provider, imap, smtp) = account::known_provider(domain)?;
    let oauth = OAuthProvider::of(provider);
    Some(Discovered {
        provider,
        imap,
        smtp,
        username: email.into(),
        oauth,
        source,
        password: PasswordPolicy::of(provider, oauth),
    })
}

/// Fournisseur connu de la table intégrée qui héberge `host` (« imap.mail.me.com » → iCloud), sinon générique :
/// un serveur trouvé par autoconfig, ISPDB ou SRV hérite ainsi de ses règles (copie dans « Envoyés », mot de passe).
fn provider_of_host(host: &str) -> Provider {
    account::known_provider(&registrable_domain(host)).map_or(Provider::Generic, |(p, _, _)| p)
}

async fn fetch_config(
    url: &str,
    send_email: bool,
    domain: &str,
    email: &str,
) -> Option<Discovered> {
    let client = match http() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("server auto-detection unavailable: {e}");
            return None;
        }
    };
    let mut req = client.get(url);
    if send_email {
        req = req.query(&[("emailaddress", email)]);
    }
    let resp = req.send().await.ok()?.error_for_status().ok()?;
    if resp.content_length().is_some_and(|n| n as usize > MAX_BODY) {
        return None;
    }
    let body = resp.bytes().await.ok()?;
    if body.len() > MAX_BODY {
        return None;
    }
    parse_config(std::str::from_utf8(&body).ok()?, domain, email)
}

/// Lit un `config-v1.1.xml` : meilleur serveur IMAP et SMTP (SSL > STARTTLS > clair).
pub fn parse_config(xml: &str, domain: &str, email: &str) -> Option<Discovered> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let provider = doc
        .descendants()
        .find(|n| n.has_tag_name("emailProvider"))?;
    let local = email.rsplit_once('@').map_or(email, |(l, _)| l);

    let pick = |kind: &str| -> Option<(ServerConfig, String, bool)> {
        provider
            .children()
            .filter(|n| {
                (n.has_tag_name("incomingServer") || n.has_tag_name("outgoingServer"))
                    && n.attribute("type") == Some(kind)
            })
            .filter_map(|n| {
                let text = |tag: &str| {
                    n.children()
                        .find(|c| c.has_tag_name(tag))
                        .and_then(|c| c.text())
                        .map(str::trim)
                };
                let host = text("hostname").filter(|h| valid_hostname(h))?;
                let port: u16 = text("port")?.parse().ok().filter(|p| *p != 0)?;
                let security = match text("socketType")? {
                    "SSL" => Security::Tls,
                    "STARTTLS" => Security::Starttls,
                    "plain" => Security::None,
                    _ => return None,
                };
                let username = text("username")
                    .unwrap_or("%EMAILADDRESS%")
                    .replace("%EMAILADDRESS%", email)
                    .replace("%EMAILLOCALPART%", local)
                    .replace("%EMAILDOMAIN%", domain);
                let oauth = text("authentication") == Some("OAuth2");
                Some((
                    ServerConfig {
                        host: host.to_lowercase(),
                        port,
                        security,
                    },
                    username,
                    oauth,
                ))
            })
            .max_by_key(|(s, _, _)| match s.security {
                Security::Tls => 2,
                Security::Starttls => 1,
                Security::None => 0,
            })
    };
    let (imap, username, imap_oauth) = pick("imap")?;
    let (smtp, _, _) = pick("smtp")?;
    // OAuth2 proposé seulement pour les fournisseurs dont nous savons faire le flux.
    let oauth = imap_oauth
        .then(|| oauth_provider_for_host(&imap.host))
        .flatten();
    // Un domaine perso hébergé chez Google ou Microsoft est un compte Gmail / Outlook (copie dans « Envoyés »…).
    let provider = oauth.map_or_else(|| provider_of_host(&imap.host), OAuthProvider::provider);
    Some(Discovered {
        provider,
        imap,
        smtp,
        username,
        oauth,
        source: DiscoverySource::Autoconfig,
        password: PasswordPolicy::of(provider, oauth),
    })
}

fn oauth_provider_for_host(host: &str) -> Option<OAuthProvider> {
    if host.ends_with("gmail.com") || host.ends_with("google.com") {
        Some(OAuthProvider::Google)
    } else if host.ends_with("office365.com") || host.ends_with("outlook.com") {
        Some(OAuthProvider::Microsoft)
    } else {
        None
    }
}

/// Résolveur système ; à défaut (configuration illisible, p. ex. adresse IPv6 à zone sous macOS),
/// Cloudflare : le domaine (pas l'adresse) est alors visible de ce résolveur public.
fn resolver() -> Option<hickory_resolver::TokioResolver> {
    use hickory_resolver::config::{ResolverConfig, CLOUDFLARE};
    use hickory_resolver::net::runtime::TokioRuntimeProvider;
    use hickory_resolver::TokioResolver;
    match TokioResolver::builder_tokio() {
        Ok(builder) => builder,
        Err(_) => TokioResolver::builder_with_config(
            ResolverConfig::udp_and_tcp(&CLOUDFLARE),
            TokioRuntimeProvider::default(),
        ),
    }
    .build()
    .ok()
}

/// Réponses d'une requête DNS, bornée par `FETCH_TIMEOUT` ; `None` sans résolveur, en cas d'échec ou d'attente.
async fn dns_answers(
    resolver: Option<&hickory_resolver::TokioResolver>,
    name: String,
    kind: hickory_resolver::proto::rr::RecordType,
) -> Option<Vec<RData>> {
    let lookup = tokio::time::timeout(FETCH_TIMEOUT, resolver?.lookup(name, kind))
        .await
        .ok()?
        .ok()?;
    Some(lookup.answers().iter().map(|r| r.data.clone()).collect())
}

/// Nom d'hôte d'un enregistrement, sans point final, en minuscules (vide pour la racine « . »).
fn dns_host(name: &hickory_resolver::proto::rr::Name) -> String {
    name.to_utf8().trim_end_matches('.').to_ascii_lowercase()
}

/// Domaine du premier MX (par préférence), réduit à son domaine enregistrable.
async fn mx_registrable_domain(
    resolver: Option<&hickory_resolver::TokioResolver>,
    domain: &str,
) -> Option<String> {
    let answers = dns_answers(resolver, format!("{domain}."), RecordType::MX).await?;
    let host = answers
        .iter()
        .filter_map(|r| match r {
            RData::MX(mx) => Some(mx),
            _ => None,
        })
        .min_by_key(|mx| mx.preference)
        .map(|mx| dns_host(&mx.exchange))?;
    Some(registrable_domain(&host)).filter(|d| valid_hostname(d))
}

/// Enregistrement SRV lu (RFC 2782).
struct SrvRecord {
    priority: u16,
    weight: u16,
    port: u16,
    /// Sans point final, en minuscules ; vide pour « . » (service non offert).
    target: String,
}

/// Serveurs annoncés par les enregistrements SRV du domaine (RFC 6186) : IMAP et soumission SMTP, TLS direct
/// préféré à STARTTLS (RFC 8314). Les deux sont nécessaires, sinon on passe à l'étape suivante. La cible vient
/// du DNS, non authentifié : le certificat reste vérifié au nom de la cible et le formulaire l'affiche avant
/// l'ajout du compte. Une cible connue de la table intégrée lui emprunte fournisseur et OAuth2.
async fn srv_discover(
    resolver: Option<&hickory_resolver::TokioResolver>,
    domain: &str,
    email: &str,
) -> Option<Discovered> {
    let (imaps, imap, submissions, submission) = tokio::join!(
        srv_target(resolver, "imaps", domain),
        srv_target(resolver, "imap", domain),
        srv_target(resolver, "submissions", domain),
        srv_target(resolver, "submission", domain),
    );
    let server = |tls: Option<(String, u16)>, starttls: Option<(String, u16)>| {
        let (security, (host, port)) = tls
            .map(|t| (Security::Tls, t))
            .or_else(|| starttls.map(|t| (Security::Starttls, t)))?;
        Some(ServerConfig {
            host,
            port,
            security,
        })
    };
    let imap = server(imaps, imap)?;
    let smtp = server(submissions, submission)?;
    let provider = provider_of_host(&imap.host);
    let oauth = OAuthProvider::of(provider);
    Some(Discovered {
        provider,
        oauth,
        imap,
        smtp,
        username: email.into(),
        source: DiscoverySource::Srv,
        password: PasswordPolicy::of(provider, oauth),
    })
}

/// Meilleure cible SRV d'un service (`_<service>._tcp.<domaine>`).
async fn srv_target(
    resolver: Option<&hickory_resolver::TokioResolver>,
    service: &str,
    domain: &str,
) -> Option<(String, u16)> {
    let answers = dns_answers(
        resolver,
        format!("_{service}._tcp.{domain}."),
        RecordType::SRV,
    )
    .await?;
    let records: Vec<SrvRecord> = answers
        .iter()
        .filter_map(|r| match r {
            RData::SRV(s) => Some(SrvRecord {
                priority: s.priority,
                weight: s.weight,
                port: s.port,
                target: dns_host(&s.target),
            }),
            _ => None,
        })
        .collect();
    best_srv(&records)
}

/// Cible à contacter parmi des enregistrements SRV : plus petite priorité, puis plus grand poids (ordre
/// déterministe plutôt que le tirage pondéré de la RFC 2782 : un seul serveur est retenu pour le compte).
/// Une cible « . » (vide ici) signifie que le service n'est pas offert (RFC 2782) : écartée comme invalide.
fn best_srv(records: &[SrvRecord]) -> Option<(String, u16)> {
    records
        .iter()
        .filter(|r| r.port != 0 && valid_hostname(&r.target))
        .min_by_key(|r| (r.priority, std::cmp::Reverse(r.weight)))
        .map(|r| (r.target.clone(), r.port))
}

/// Domaine enregistrable (« mx1.mail.ovh.net » → « ovh.net », « mail.example.co.uk » → « example.co.uk »),
/// d'après la liste des suffixes publics ; l'hôte lui-même si aucun suffixe connu ne correspond.
pub fn registrable_domain(host: &str) -> String {
    // Un nom d'hôte DNS tient en 253 octets : au-delà (texte venu d'un message), on ne cherche pas.
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.len() > 253 {
        return host;
    }
    psl::domain_str(&host).unwrap_or(&host).to_string()
}

/// Nom d'hôte DNS plausible (évite l'injection dans les URL et les cibles de connexion).
fn valid_hostname(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<clientConfig version="1.1"><emailProvider id="example.org">
  <incomingServer type="imap"><hostname>imap.example.org</hostname><port>143</port>
    <socketType>STARTTLS</socketType><username>%EMAILLOCALPART%</username><authentication>password-cleartext</authentication></incomingServer>
  <incomingServer type="imap"><hostname>IMAP.example.org</hostname><port>993</port>
    <socketType>SSL</socketType><username>%EMAILLOCALPART%</username><authentication>password-cleartext</authentication></incomingServer>
  <incomingServer type="pop3"><hostname>pop.example.org</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
  <outgoingServer type="smtp"><hostname>smtp.example.org</hostname><port>587</port>
    <socketType>STARTTLS</socketType><username>%EMAILADDRESS%</username></outgoingServer>
</emailProvider></clientConfig>"#;

    #[test]
    fn parses_config_and_prefers_ssl() {
        let d = parse_config(XML, "example.org", "alice@example.org").expect("config");
        assert_eq!(d.imap.host, "imap.example.org");
        assert_eq!(d.imap.port, 993);
        assert_eq!(d.imap.security, Security::Tls);
        assert_eq!(d.smtp.port, 587);
        assert_eq!(d.smtp.security, Security::Starttls);
        assert_eq!(d.username, "alice");
        assert!(d.oauth.is_none());
    }

    #[test]
    fn rejects_hostile_or_incomplete_config() {
        let bad = XML
            .replace("imap.example.org", "evil.com/../x")
            .replace("IMAP.example.org", "a b");
        assert!(parse_config(&bad, "example.org", "a@example.org").is_none());
        assert!(parse_config("<nope/>", "example.org", "a@example.org").is_none());
        assert!(parse_config("pas du xml", "example.org", "a@example.org").is_none());
    }

    #[test]
    fn oauth_flag_only_for_known_providers() {
        let xml = XML
            .replace("password-cleartext", "OAuth2")
            .replace("imap.example.org", "imap.gmail.com")
            .replace("IMAP.example.org", "imap.gmail.com");
        let d = parse_config(&xml, "example.org", "a@example.org").expect("config");
        assert_eq!(d.oauth, Some(OAuthProvider::Google));
    }

    #[test]
    fn provider_and_password_policy_follow_the_server_found() {
        // ISPDB d'un domaine hébergé par iCloud : fournisseur reconnu par l'hôte, mot de passe d'application.
        let xml = XML
            .replace("imap.example.org", "imap.mail.me.com")
            .replace("IMAP.example.org", "imap.mail.me.com");
        let d = parse_config(&xml, "example.org", "a@example.org").expect("config");
        assert_eq!(d.provider, Provider::Icloud);
        assert_eq!(d.password, PasswordPolicy::App);
        let generic = parse_config(XML, "example.org", "a@example.org").expect("config");
        assert_eq!(generic.password, PasswordPolicy::Account);
        // Microsoft : plus aucun mot de passe, même sur un domaine perso (OAuth2 annoncé).
        let ms = XML
            .replace("password-cleartext", "OAuth2")
            .replace("imap.example.org", "outlook.office365.com")
            .replace("IMAP.example.org", "outlook.office365.com");
        let d = parse_config(&ms, "example.org", "a@example.org").expect("config");
        assert_eq!(d.password, PasswordPolicy::Refused);
        for (domain, policy) in [
            ("icloud.com", PasswordPolicy::App),
            ("yahoo.fr", PasswordPolicy::App),
            ("gmail.com", PasswordPolicy::App),
            ("hotmail.fr", PasswordPolicy::Refused),
            ("orange.fr", PasswordPolicy::Account),
        ] {
            let d = builtin(domain, "a@x.fr", DiscoverySource::Builtin).expect(domain);
            assert_eq!(d.password, policy, "{domain}");
        }
    }

    #[test]
    fn registrable_domains() {
        assert_eq!(registrable_domain("aspmx.l.google.com"), "google.com");
        assert_eq!(registrable_domain("mx1.mail.ovh.net"), "ovh.net");
        assert_eq!(registrable_domain("mail.example.co.uk"), "example.co.uk");
        assert_eq!(registrable_domain("MX.Mail.Example.COM."), "example.com");
        // Ce que l'ancienne approximation (deux ou trois derniers libellés) se trompait à reconnaître :
        assert_eq!(registrable_domain("smtp.example.com.au"), "example.com.au");
        assert_eq!(
            registrable_domain("imap.exemple.gouv.fr"),
            "exemple.gouv.fr"
        );
        assert_eq!(registrable_domain("a.b.exemple.asso.fr"), "exemple.asso.fr");
        assert_eq!(registrable_domain("localhost"), "localhost");
        // Suffixes de la rubrique privée : chaque sous-domaine est un site distinct (comparaison des liens).
        assert_eq!(registrable_domain("monsite.github.io"), "monsite.github.io");
        assert_eq!(
            registrable_domain("a.b.monsite.github.io"),
            "monsite.github.io"
        );
        assert_eq!(registrable_domain("github.io"), "github.io");
    }

    #[test]
    fn mx_of_hosted_domains_resolves_to_builtin() {
        let d = builtin(
            &registrable_domain("mta-gw.infomaniak.ch"),
            "a@example.net",
            DiscoverySource::Mx,
        )
        .expect("infomaniak");
        assert_eq!(d.imap.host, "mail.infomaniak.com");
        assert_eq!(d.username, "a@example.net");
        assert!(builtin(
            &registrable_domain("mx1.mail.ovh.net"),
            "a@x.fr",
            DiscoverySource::Mx
        )
        .is_some());
    }

    #[test]
    fn srv_picks_lowest_priority_then_highest_weight() {
        let r = |priority, weight, port, target: &str| SrvRecord {
            priority,
            weight,
            port,
            target: target.into(),
        };
        let records = [
            r(10, 50, 993, "backup.example.org"),
            r(0, 10, 993, "imap2.example.org"),
            r(0, 60, 993, "imap1.example.org"),
        ];
        assert_eq!(best_srv(&records), Some(("imap1.example.org".into(), 993)));
        // Service non offert, port nul, cible hostile : rien à retenir.
        assert_eq!(best_srv(&[r(0, 0, 0, "")]), None);
        assert_eq!(best_srv(&[r(0, 0, 0, "imap.example.org")]), None);
        assert_eq!(
            best_srv(&[r(0, 0, 993, "evil.com/x"), r(5, 0, 143, "imap.example.org")]),
            Some(("imap.example.org".into(), 143))
        );
        assert_eq!(best_srv(&[]), None);
    }

    #[test]
    fn hostname_validation() {
        assert!(valid_hostname("imap.example.org"));
        assert!(!valid_hostname("a/b.com"));
        assert!(!valid_hostname("-x.com"));
        assert!(!valid_hostname(""));
    }

    /// Vérification manuelle sur le réseau : `cargo test -p envelope -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_detection() {
        for email in [
            "a@mailbox.org",
            "a@gmx.fr",
            "a@laposte.net",
            "a@zoho.com",
            "a@fastmail.fm",
            "a@perdu-introuvable-xyz.fr",
        ] {
            match detect(email).await {
                Ok(d) => println!(
                    "{email:32} {:10?} {}:{} {:?} / {}:{} {:?} user={} oauth={:?}",
                    d.source,
                    d.imap.host,
                    d.imap.port,
                    d.imap.security,
                    d.smtp.host,
                    d.smtp.port,
                    d.smtp.security,
                    d.username,
                    d.oauth
                ),
                Err(e) => println!("{email}: ERREUR {e}"),
            }
        }
        // Chemin SRV seul (ces domaines publient aussi un autoconfig, qui passe avant dans `detect`).
        for domain in ["fastmail.com", "posteo.de"] {
            let d = srv_discover(resolver().as_ref(), domain, &format!("a@{domain}")).await;
            println!("SRV {domain:12} {d:?}");
        }
        // Chemin MX seul (domaines hébergés chez Google et OVH).
        for domain in ["gitlab.com", "ovh.com"] {
            let mx = mx_registrable_domain(resolver().as_ref(), domain).await;
            println!("MX {domain:12} {mx:?}");
        }
    }
}

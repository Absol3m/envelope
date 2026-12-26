//! Configuration TLS commune (IMAP, SMTP, appels HTTPS) : **le système vérifie les certificats**.
//!
//! `rustls-platform-verifier` délègue à l'API native de chaque OS (Security.framework sur macOS,
//! CryptoAPI sur Windows, magasin de certificats du système sous Linux). Les autorités ajoutées
//! par l'utilisateur ou l'entreprise sont donc prises en compte, la révocation et les règles du
//! système aussi, et on n'embarque ni ne maintient aucune liste d'autorités.

use std::sync::{Arc, OnceLock};

use rustls_platform_verifier::BuilderVerifierExt;
use tokio_rustls::rustls::crypto::CryptoProvider;
use tokio_rustls::rustls::ClientConfig;

use crate::error::{AppError, Result};

/// Installe le fournisseur cryptographique de rustls (un seul par processus ; sans effet s'il est déjà installé).
/// `ring` est déclaré obsolète par rustls 0.23.48 faute d'échange de clés post-quantique ; migrer vers aws-lc-rs touche
/// IMAP, SMTP et HTTPS sur les trois systèmes (compilation C) : suivi dans une issue, d'ici là l'avertissement n'est
/// levé qu'ici.
#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    tokio_rustls::rustls::crypto::ring::default_provider()
}

pub fn install_crypto_provider() {
    let _ = ring_provider().install_default();
}

/// Le même fournisseur, pour construire une configuration (`builder_with_provider`, que rustls préfère à `builder`).
pub fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(ring_provider())
}

/// Configuration TLS client, construite une fois.
pub fn client_config() -> Result<Arc<ClientConfig>> {
    static CFG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(cfg) = CFG.get() {
        return Ok(cfg.clone());
    }
    install_crypto_provider();
    let cfg = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| {
            AppError::Invalid(msg!(
                "tls.verifier_unavailable",
                "certificate verification unavailable: {detail}",
                detail = e
            ))
        })?
        .with_platform_verifier()
        .map_err(|e| {
            AppError::Invalid(msg!(
                "tls.verifier_unavailable",
                "certificate verification unavailable: {detail}",
                detail = e
            ))
        })?
        .with_no_client_auth();
    Ok(CFG.get_or_init(|| Arc::new(cfg)).clone())
}

/// Client HTTP soumis aux mêmes règles de vérification (jamais de racines embarquées).
pub fn http_builder() -> Result<reqwest::ClientBuilder> {
    Ok(reqwest::Client::builder().use_preconfigured_tls(client_config()?.as_ref().clone()))
}

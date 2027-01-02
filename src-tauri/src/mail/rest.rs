//! Appels REST aux API de courrier des fournisseurs (API Gmail, Microsoft Graph) : adresse de base (celle du
//! fournisseur, ou d'un serveur d'essai), jeton OAuth marqué sensible, adresses vérifiées (les liens de page viennent du
//! serveur), réponses bornées, erreurs traduites.

use reqwest::header::{HeaderValue, AUTHORIZATION};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{AppError, Result};
use crate::mail::account::{Account, Credential};
use crate::mail::remote::Place;

/// Service appelé : adresse par défaut et messages d'erreur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Gmail,
    Graph,
}

impl Service {
    fn label(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail",
            Self::Graph => "Microsoft Graph",
        }
    }

    fn base(self) -> &'static str {
        match self {
            Self::Gmail => "https://gmail.googleapis.com/gmail/v1/users/me",
            Self::Graph => "https://graph.microsoft.com/v1.0/me",
        }
    }

    /// En-tête `Prefer` de chaque requête. Graph : identifiants immuables (un message garde le sien quand il change
    /// de dossier), pages de 100 éléments (10 par défaut pour les changements).
    fn prefer(self) -> Option<&'static str> {
        match self {
            Self::Gmail => None,
            Self::Graph => Some("IdType=\"ImmutableId\", odata.maxpagesize=100"),
        }
    }

    /// Cause connue d'un refus, reconnue au corps de la réponse (jamais montré).
    fn known_refusal(self, status: StatusCode, body: &str) -> Option<AppError> {
        match (self, status) {
            // L'API n'est pas activée dans le projet Google Cloud de l'application.
            (Self::Gmail, StatusCode::FORBIDDEN)
                if body.contains("accessNotConfigured") || body.contains("SERVICE_DISABLED") =>
            {
                Some(AppError::Auth(msg!(
                    "gmail.api_disabled",
                    "the Gmail API isn't enabled in the Google Cloud project of your OAuth application: enable it in the console, then try again"
                )))
            }
            (Self::Graph, StatusCode::FORBIDDEN) => Some(AppError::Auth(msg!(
                "graph.mail_denied",
                "Microsoft refused access to the mail: the OAuth application needs the Mail.ReadWrite and Mail.Send permissions"
            ))),
            _ => None,
        }
    }
}

pub struct Rest {
    service: Service,
    base: String,
    auth: HeaderValue,
}

impl Rest {
    /// Client du compte : jeton OAuth obligatoire ; adresse de l'API : celle du compte (`jmap_url`, serveur d'essai)
    /// ou celle du fournisseur.
    pub fn new(service: Service, account: &Account, cred: &Credential) -> Result<Self> {
        let Credential::OAuth { access_token, .. } = cred else {
            return Err(AppError::Auth(msg!(
                "api.oauth_required",
                "{service} needs the account to be connected with its provider (OAuth)",
                service = service.label()
            )));
        };
        let base = account.jmap_url.as_deref().unwrap_or(service.base());
        Self::with(service, base, access_token)
    }

    /// Client sur cette adresse avec ce jeton.
    pub fn with(service: Service, base: &str, token: &str) -> Result<Self> {
        let base = base.trim_end_matches('/').to_string();
        if crate::tls::secure_url(&base).is_none() {
            return Err(crate::dav::insecure(&base));
        }
        Ok(Self {
            service,
            base,
            auth: crate::dav::Auth::Bearer(token.to_string()).header()?,
        })
    }

    pub fn request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        let mut req = crate::mail::jmap::http_client()?
            .request(method, under(&self.base, path)?)
            .header(AUTHORIZATION, self.auth.clone());
        if let Some(p) = self.service.prefer() {
            req = req.header("Prefer", p);
        }
        Ok(req)
    }

    /// Envoie la requête ; une réponse en échec devient l'erreur qui la décrit.
    pub async fn send(&self, req: RequestBuilder) -> Result<Response> {
        let resp = req.send().await.map_err(crate::dav::net_error)?;
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        Err(self.failed(status, &body))
    }

    /// Corps JSON de la réponse, borné.
    pub async fn json<T: DeserializeOwned>(&self, req: RequestBuilder) -> Result<T> {
        let mut resp = self.send(req).await?;
        let body = read_capped(&mut resp, MAX_JSON)
            .await?
            .ok_or_else(too_large)?;
        serde_json::from_slice(&body).map_err(|_| self.unexpected())
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.json(self.request(Method::GET, path)?).await
    }

    pub async fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T> {
        self.json(self.request(Method::POST, path)?.json(body))
            .await
    }

    /// Requête dont la réponse n'a pas de corps utile.
    pub async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<()> {
        let mut req = self.request(method, path)?;
        if let Some(b) = body {
            req = req.json(b);
        }
        self.send(req).await.map(drop)
    }

    pub fn unexpected(&self) -> AppError {
        AppError::Invalid(msg!(
            "api.unexpected",
            "unexpected answer from {service}",
            service = self.service.label()
        ))
    }

    /// Élément inconnu du service (réponse 404, ou élément absent d'une réponse).
    pub fn not_found(&self) -> AppError {
        AppError::NotFound(msg!(
            "api.not_found",
            "{service} doesn't know this item (anymore)",
            service = self.service.label()
        ))
    }

    /// Erreur d'une réponse en échec. Le corps ne sert qu'à reconnaître une cause connue : il n'est jamais montré.
    fn failed(&self, status: StatusCode, body: &str) -> AppError {
        if let Some(e) = self.service.known_refusal(status, body) {
            return e;
        }
        let service = self.service.label();
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => AppError::Auth(msg!(
                "api.refused",
                "{service} refused the account's authorization: reconnect the account",
                service = service
            )),
            StatusCode::NOT_FOUND => self.not_found(),
            s if s == StatusCode::TOO_MANY_REQUESTS || s.is_server_error() => {
                AppError::Unreachable(msg!(
                    "api.busy",
                    "{service} is busy or unavailable ({status}): it will be retried",
                    service = service,
                    status = s
                ))
            }
            s => AppError::Invalid(msg!(
                "api.http",
                "{service} answered {status}",
                service = service,
                status = s
            )),
        }
    }
}

/// Réponse JSON ordinaire : au plus 16 Mio.
const MAX_JSON: usize = 16 * 1024 * 1024;

/// Corps de la réponse, au plus `limit` octets ; `None` au-delà (rien n'est gardé).
pub async fn read_capped(resp: &mut Response, limit: usize) -> Result<Option<Vec<u8>>> {
    crate::dav::read_capped(resp, limit)
        .await
        .map_err(crate::dav::net_error)
}

pub fn too_large() -> AppError {
    AppError::Invalid(msg!("api.too_large", "the server's answer is too large"))
}

/// Une réponse 404 devient `None` (élément disparu).
pub fn found<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(AppError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Adresse vérifiée : un chemin sous `base`, ou un lien venu du serveur (page suivante, changements) qui doit rester
/// sous `base`.
pub fn under(base: &str, path_or_link: &str) -> Result<reqwest::Url> {
    let url = if path_or_link.starts_with("http") {
        path_or_link.to_string()
    } else {
        format!("{base}{path_or_link}")
    };
    match crate::tls::secure_url(&url) {
        Some(u) if url.starts_with(base) => Ok(u),
        _ => Err(crate::dav::insecure(&url)),
    }
}

/// Identifiant venu du serveur, placé dans un chemin.
pub fn segment(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// Identifiant distant d'un dossier (un dossier seulement local n'en a pas).
pub fn folder_id(place: &Place) -> Result<&str> {
    place.remote_id.as_deref().ok_or_else(|| {
        AppError::Invalid(msg!(
            "api.unknown_folder",
            "this folder isn't known to the server"
        ))
    })
}

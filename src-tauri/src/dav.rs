//! Transport WebDAV des carnets (CardDAV) et, ensuite, des agendas (CalDAV) : le protocole est celui de `libdav`
//! (découverte RFC 6764, PROPFIND, REPORT, ETag), HTTP passe par notre reqwest, dont les certificats sont vérifiés
//! par le système (`tls.rs`). Toute adresse visitée (y compris celles qu'un serveur désigne par redirection) doit être
//! en HTTPS, ou en HTTP vers la machine locale (serveur d'essai) ; les réponses sont bornées en taille.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use http::header::AUTHORIZATION;
use http::{HeaderValue, Request, Response, Uri};
use http_body_util::Full;
use libdav::dav::WebDavClient;

use crate::error::{AppError, Result};
use crate::mail::account::{Account, Credential};

/// Réponse lue au plus (un carnet de milliers de fiches avec photos tient dans quelques dizaines de Mio).
const MAX_BODY: usize = 64 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Identifiants présentés au serveur.
#[derive(Clone)]
pub enum Auth {
    Basic { user: String, password: String },
    Bearer(String),
}

impl Auth {
    /// Identifiants d'un compte de courrier : jeton OAuth, jeton d'API JMAP (`jmap_bearer`), sinon identifiant et
    /// mot de passe (`user` remplace l'identifiant du courrier s'il est donné).
    pub fn from_mail(account: &Account, cred: Credential, user: Option<&str>) -> Auth {
        match cred {
            Credential::OAuth { access_token, .. } => Auth::Bearer(access_token),
            Credential::Password { password, .. } if account.jmap_bearer => Auth::Bearer(password),
            Credential::Password {
                user: own,
                password,
            } => Auth::Basic {
                user: user.map_or(own, str::to_string),
                password,
            },
        }
    }

    /// En-tête `Authorization`, marqué sensible (jamais écrit dans un journal).
    pub fn header(&self) -> Result<HeaderValue> {
        let text = match self {
            Auth::Basic { user, password } => {
                format!("Basic {}", STANDARD.encode(format!("{user}:{password}")))
            }
            Auth::Bearer(token) => format!("Bearer {token}"),
        };
        let mut value = HeaderValue::from_str(&text).map_err(|_| {
            AppError::Invalid(msg!(
                "dav.bad_credentials",
                "these credentials can't be sent to the server"
            ))
        })?;
        value.set_sensitive(true);
        Ok(value)
    }
}

/// Erreur de transport vue par libdav.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("{0}")]
    Net(#[from] reqwest::Error),
    #[error("refused address (HTTPS required): {0}")]
    Insecure(String),
    #[error("answer too large")]
    TooLarge,
}

/// Client HTTP donné à libdav : ajoute les identifiants, refuse les adresses non sûres, lit des réponses bornées.
/// Les redirections ne sont pas suivies ici : libdav les suit lui-même (découverte), en repassant par ce contrôle.
#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    auth: HeaderValue,
}

impl tower_service::Service<Request<String>> for Http {
    type Response = Response<Full<Bytes>>;
    type Error = HttpError;
    type Future =
        Pin<Box<dyn Future<Output = std::result::Result<Self::Response, HttpError>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<std::result::Result<(), HttpError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<String>) -> Self::Future {
        let (client, auth) = (self.client.clone(), self.auth.clone());
        Box::pin(async move {
            let uri = req.uri().to_string();
            if crate::tls::secure_url(&uri).is_none() {
                return Err(HttpError::Insecure(uri));
            }
            let (parts, body) = req.into_parts();
            let mut resp = client
                .request(parts.method, &uri)
                .headers(parts.headers)
                .header(AUTHORIZATION, auth)
                .body(body)
                .send()
                .await?;
            let buf = read_body(&mut resp).await?;
            let mut out = Response::new(Full::new(Bytes::from(buf)));
            *out.status_mut() = resp.status();
            *out.headers_mut() = std::mem::take(resp.headers_mut());
            Ok(out)
        })
    }
}

/// Corps d'une réponse, lu au plus jusqu'à `MAX_BODY`.
pub async fn read_body(resp: &mut reqwest::Response) -> std::result::Result<Vec<u8>, HttpError> {
    read_capped(resp, MAX_BODY)
        .await?
        .ok_or(HttpError::TooLarge)
}

/// Corps d'une réponse, au plus `limit` octets ; `None` au-delà (rien n'est gardé).
pub async fn read_capped(
    resp: &mut reqwest::Response,
    limit: usize,
) -> std::result::Result<Option<Vec<u8>>, reqwest::Error> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() + chunk.len() > limit {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Some(buf))
}

fn http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let client = crate::tls::http_builder()?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

pub type Client = WebDavClient<Http>;

/// Client WebDAV pour cette adresse de départ.
pub fn client(base: &str, auth: &Auth) -> Result<Client> {
    let uri: Uri = crate::tls::secure_url(base)
        .and_then(|u| u.as_str().parse().ok())
        .ok_or_else(|| insecure(base))?;
    Ok(WebDavClient::new(
        uri,
        Http {
            client: http_client()?.clone(),
            auth: auth.header()?,
        },
    ))
}

pub fn insecure(url: &str) -> AppError {
    AppError::Invalid(msg!(
        "dav.insecure_url",
        "the server address must use HTTPS: {url}",
        url = url
    ))
}

pub type DavError = libdav::dav::WebDavError<HttpError>;

/// Statut HTTP d'un refus du serveur, s'il en est un.
pub fn status(e: &DavError) -> Option<http::StatusCode> {
    match e {
        libdav::dav::WebDavError::BadStatusCode(s) => Some(*s),
        _ => None,
    }
}

/// Erreur d'une requête libdav, rendue lisible : identifiants refusés, serveur injoignable, autre.
pub fn error(e: DavError) -> AppError {
    use libdav::dav::{RequestError, WebDavError};
    match e {
        WebDavError::Request(RequestError::Client(HttpError::Net(net))) => net_error(net),
        WebDavError::Request(RequestError::Client(HttpError::Insecure(url))) => insecure(&url),
        WebDavError::BadStatusCode(s)
            if s == http::StatusCode::UNAUTHORIZED || s == http::StatusCode::FORBIDDEN =>
        {
            AppError::Auth(msg!("dav.refused", "the server refused the credentials"))
        }
        other => failed(other),
    }
}

/// Erreur réseau : coupure, nom introuvable ou délai dépassé → « injoignable » (la synchro suivante réessaiera).
pub fn net_error(e: reqwest::Error) -> AppError {
    if e.is_connect() || e.is_timeout() {
        AppError::Unreachable(msg!(
            "dav.unreachable",
            "the server can't be reached: {detail}",
            detail = e
        ))
    } else {
        AppError::Http(e)
    }
}

/// Réponse inattendue du serveur.
pub fn failed(detail: impl std::fmt::Display) -> AppError {
    AppError::Invalid(msg!(
        "dav.failed",
        "the server answered with an error: {detail}",
        detail = detail
    ))
}

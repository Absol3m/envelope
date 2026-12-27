//! Grosses pièces jointes envoyées par lien (#10) : les fichiers choisis sont déposés chez un service que
//! l'utilisateur a configuré, et le message ne porte que le lien.
//!
//! Services : Nextcloud (WebDAV + partage OCS, connexion par « Login Flow v2 »), TransferNow, Smash et
//! Filemail (clé d'API), OneDrive et Google Drive (OAuth2, avec l'application déjà enregistrée pour la
//! messagerie). Un lot de fichiers = un lien : dossier partagé (Nextcloud, OneDrive, Drive) ou transfert.
//!
//! Les fichiers ne transitent jamais par l'interface : sélecteur natif ouvert par la commande, lecture par
//! morceaux (jamais un fichier entier en mémoire), progression par canal (`tauri::ipc::Channel`), annulation
//! par identifiant (`Uploads`, dans l'état de l'application).

mod filemail;
mod gdrive;
mod nextcloud;
mod onedrive;
mod smash;
mod transfernow;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::error::{AppError, Result};
use crate::mail::oauth::{self, OAuthProvider};
use crate::mail::secrets::{self, Secret};

/// Nature d'un service de dépôt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase", type_name = "TEXT")]
#[ts(export, rename = "ShareKind")]
pub enum Kind {
    Nextcloud,
    Transfernow,
    Smash,
    Filemail,
    Onedrive,
    Gdrive,
}

impl Kind {
    /// Nom propre du service (repris tel quel par l'interface : `src/lib/share.ts`, vérifié par un test).
    fn name(self) -> &'static str {
        match self {
            Kind::Nextcloud => "Nextcloud",
            Kind::Transfernow => "TransferNow",
            Kind::Smash => "Smash",
            Kind::Filemail => "Filemail",
            Kind::Onedrive => "OneDrive",
            Kind::Gdrive => "Google Drive",
        }
    }
    /// Application OAuth2 et autorisations (OneDrive, Drive) ; les autres ont une clé ou un mot de passe.
    fn oauth(self) -> Option<(OAuthProvider, &'static str)> {
        match self {
            Kind::Onedrive => Some((OAuthProvider::Microsoft, onedrive::SCOPE)),
            Kind::Gdrive => Some((OAuthProvider::Google, gdrive::SCOPE)),
            _ => None,
        }
    }
    fn uses_api_key(self) -> bool {
        matches!(self, Kind::Transfernow | Kind::Smash | Kind::Filemail)
    }
    /// Le lien a-t-il une fin de validité ? OneDrive et Drive : non, il vit tant que le dossier existe.
    fn link_expires(self) -> bool {
        self.oauth().is_none()
    }
}

/// Service configuré (sans son secret, qui reste dans le trousseau).
#[derive(Debug, Clone, Serialize, sqlx::FromRow, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ShareService {
    pub id: String,
    pub kind: Kind,
    /// Ce qui l'identifie pour l'utilisateur : compte, serveur.
    pub label: String,
    /// Adresse du service : celle du serveur Nextcloud ; vide pour les autres (adresse publique du service).
    #[ts(skip)]
    #[serde(skip)]
    pub url: Option<String>,
    #[ts(skip)]
    #[serde(skip)]
    pub username: Option<String>,
    pub region: Option<String>,
    /// Durée de validité demandée au service (sans effet chez OneDrive et Drive).
    pub expiry_days: i64,
}

/// Lien obtenu pour un lot de fichiers.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SharedLink {
    pub url: String,
    /// Nom des fichiers déposés.
    pub names: Vec<String>,
    #[ts(type = "number")]
    pub size: u64,
    /// Fin de validité annoncée (secondes Unix), si le service en a une.
    #[ts(type = "number | null")]
    pub expires_at: Option<i64>,
}

/// Progression d'un dépôt (canal de la commande `share_upload`).
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, rename = "ShareProgress")]
pub struct Progress {
    pub names: Vec<String>,
    #[ts(type = "number")]
    pub sent: u64,
    #[ts(type = "number")]
    pub total: u64,
}

const SECRET_PREFIX: &str = "share-";
fn secret_id(id: &str) -> String {
    format!("{SECRET_PREFIX}{id}")
}

/// Durée de validité demandée (jours) : bornes et valeur par défaut (reprises par `src/lib/share.ts`).
const MAX_EXPIRY_DAYS: i64 = 365;
const DEFAULT_EXPIRY_DAYS: i64 = 14;
fn check_expiry(days: i64) -> Result<i64> {
    if (1..=MAX_EXPIRY_DAYS).contains(&days) {
        Ok(days)
    } else {
        Err(AppError::Invalid(msg!(
            "share.expiry",
            "link validity must be between 1 and {max} days",
            max = MAX_EXPIRY_DAYS
        )))
    }
}

const COLUMNS: &str = "id, kind, label, url, username, region, expiry_days";

pub async fn list(db: &SqlitePool) -> Result<Vec<ShareService>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM share_services ORDER BY created_at"
    )))
    .fetch_all(db)
    .await?)
}

async fn get(db: &SqlitePool, id: &str) -> Result<ShareService> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM share_services WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound(msg!("share.not_found", "file sharing service not found")))
}

/// Enregistre un service et son secret (le secret d'abord : pas de service sans secret).
async fn insert(db: &SqlitePool, s: &ShareService, secret: Secret) -> Result<()> {
    secrets::store(&secret_id(&s.id), secret).await?;
    sqlx::query(
        "INSERT INTO share_services (id, kind, label, url, username, region, expiry_days, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&s.id)
    .bind(s.kind)
    .bind(&s.label)
    .bind(&s.url)
    .bind(&s.username)
    .bind(&s.region)
    .bind(s.expiry_days)
    .bind(crate::clock::now())
    .execute(db)
    .await?;
    Ok(())
}

fn new_service(kind: Kind, label: String, expiry_days: i64) -> Result<ShareService> {
    Ok(ShareService {
        id: uuid::Uuid::new_v4().to_string(),
        kind,
        label,
        url: None,
        username: None,
        region: None,
        expiry_days: check_expiry(expiry_days)?,
    })
}

/// Service à clé d'API (TransferNow, Smash, Filemail). Smash : la région de la clé est obligatoire.
pub async fn add_key(
    db: &SqlitePool,
    kind: Kind,
    label: String,
    api_key: String,
    region: Option<String>,
    expiry_days: i64,
) -> Result<ShareService> {
    let api_key = api_key.trim().to_string();
    if !kind.uses_api_key() || api_key.is_empty() {
        return Err(AppError::Invalid(msg!(
            "share.api_key",
            "an API key is required"
        )));
    }
    let region = match kind {
        Kind::Smash => Some(smash::check_region(region.as_deref().unwrap_or(""))?),
        _ => None,
    };
    let label = match label.trim() {
        "" => kind.name().to_string(),
        l => l.to_string(),
    };
    let s = ShareService {
        region,
        ..new_service(kind, label, expiry_days)?
    };
    insert(db, &s, Secret::Password(api_key)).await?;
    Ok(s)
}

/// Nextcloud : connexion dans le navigateur (mot de passe d'application créé par le serveur).
pub async fn add_nextcloud(
    db: &SqlitePool,
    server: &str,
    expiry_days: i64,
    open_browser: impl FnOnce(&str) -> Result<()>,
) -> Result<ShareService> {
    check_expiry(expiry_days)?; // avant le détour par le navigateur
    let login = nextcloud::login(server, open_browser).await?;
    let s = ShareService {
        url: Some(login.server.clone()),
        username: Some(login.user.clone()),
        ..new_service(Kind::Nextcloud, login.label(), expiry_days)?
    };
    insert(db, &s, Secret::Password(login.app_password)).await?;
    Ok(s)
}

/// OneDrive, Google Drive : autorisation OAuth2 limitée aux fichiers déposés par l'application.
pub async fn add_cloud(
    db: &SqlitePool,
    kind: Kind,
    open_browser: impl FnOnce(&str) -> Result<()>,
) -> Result<ShareService> {
    let (provider, scope) = kind
        .oauth()
        .ok_or_else(|| AppError::Invalid(msg!("share.kind", "unsupported sharing service")))?;
    let auth = oauth::authorize_scoped(provider, scope, open_browser).await?;
    let label = auth.email.unwrap_or_else(|| kind.name().to_string());
    let s = new_service(kind, label, DEFAULT_EXPIRY_DAYS)?;
    insert(db, &s, Secret::OAuth(auth.tokens)).await?;
    Ok(s)
}

pub async fn remove(db: &SqlitePool, id: &str) -> Result<()> {
    sqlx::query("DELETE FROM share_services WHERE id = ?")
        .bind(id)
        .execute(db)
        .await?;
    secrets::delete(&secret_id(id)).await
}

pub async fn set_expiry(db: &SqlitePool, id: &str, days: i64) -> Result<()> {
    sqlx::query("UPDATE share_services SET expiry_days = ? WHERE id = ?")
        .bind(check_expiry(days)?)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// Adresses
// ---------------------------------------------------------------------------------------------------

/// Adresse acceptée pour un échange avec un service : HTTPS, ou HTTP vers la machine locale seulement
/// (serveur d'essai). S'applique à l'adresse saisie (Nextcloud) comme à celles que le service désigne
/// lui-même (serveur de fichiers, session de dépôt, partie signée).
pub fn checked_url(kind: Kind, url: &str) -> Result<Url> {
    let parsed = Url::parse(url).ok().filter(|u| {
        let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1"));
        u.host_str().is_some()
            && u.username().is_empty()
            && (u.scheme() == "https" || (local && u.scheme() == "http"))
    });
    parsed.ok_or_else(|| unexpected(kind))
}

/// `base` + segments, chacun encodé (un nom de fichier ne peut pas sortir de son dossier).
pub fn join(base: &Url, segments: &[&str]) -> Url {
    let mut url = base.clone();
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(segments);
    }
    url
}

/// Adresse de l'API d'un service : celle du serveur (Nextcloud), de la région (Smash), sinon l'adresse
/// publique ; une adresse enregistrée sur le service la remplace (serveur d'essai).
fn endpoint(service: &ShareService) -> Result<Url> {
    let url = match (&service.url, service.kind) {
        (Some(u), _) => u.clone(),
        (None, Kind::Smash) => smash::base(service.region.as_deref().unwrap_or(""))?,
        (None, Kind::Transfernow) => transfernow::BASE.into(),
        (None, Kind::Filemail) => filemail::BASE.into(),
        (None, Kind::Onedrive) => onedrive::BASE.into(),
        (None, Kind::Gdrive) => gdrive::BASE.into(),
        (None, Kind::Nextcloud) => return Err(unexpected(Kind::Nextcloud)),
    };
    checked_url(service.kind, &url)
}

// ---------------------------------------------------------------------------------------------------
// Dépôt
// ---------------------------------------------------------------------------------------------------

/// Fichier local à déposer.
pub struct LocalFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

impl LocalFile {
    pub async fn open(path: PathBuf) -> Result<Self> {
        let size = tokio::fs::metadata(&path).await?.len();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "file".into());
        if size == 0 {
            return Err(AppError::Invalid(msg!(
                "share.empty_file",
                "{name} is empty",
                name = name
            )));
        }
        Ok(Self { path, name, size })
    }

    /// Octets `[start, start + len)` du fichier. Un morceau à la fois : jamais le fichier entier en mémoire.
    pub async fn read(&self, start: u64, len: u64) -> Result<Vec<u8>> {
        let mut f = tokio::fs::File::open(&self.path).await?;
        f.seek(std::io::SeekFrom::Start(start)).await?;
        let mut buf = Vec::with_capacity(len as usize);
        f.take(len).read_to_end(&mut buf).await?;
        if buf.len() as u64 != len {
            // Fichier raccourci pendant l'envoi.
            return Err(AppError::Invalid(msg!(
                "share.file_changed",
                "{name} changed during the upload",
                name = self.name
            )));
        }
        Ok(buf)
    }
}

/// Morceaux `(début, longueur)` d'un fichier de `size` octets (non vide).
pub fn chunks(size: u64, chunk: u64) -> impl Iterator<Item = (u64, u64)> {
    (0..size.div_ceil(chunk)).map(move |i| {
        let start = i * chunk;
        (start, chunk.min(size - start))
    })
}

/// Ce qu'un service reçoit pour déposer un lot.
pub struct Job<'a> {
    pub http: &'a reqwest::Client,
    pub service: &'a ShareService,
    /// Adresse de l'API du service (`endpoint`).
    pub base: Url,
    /// Clé d'API, mot de passe d'application ou jeton d'accès.
    pub secret: &'a str,
    pub files: &'a [LocalFile],
    /// Nom du dossier ou titre du transfert (unique : jamais d'écrasement d'un dépôt précédent).
    pub batch: String,
    pub total: u64,
    sent: AtomicU64,
    report: &'a (dyn Fn(u64) + Sync),
    cancel: &'a AtomicBool,
}

impl<'a> Job<'a> {
    fn new(
        http: &'a reqwest::Client,
        service: &'a ShareService,
        secret: &'a str,
        files: &'a [LocalFile],
        report: &'a (dyn Fn(u64) + Sync),
        cancel: &'a AtomicBool,
    ) -> Result<Self> {
        Ok(Self {
            http,
            service,
            base: endpoint(service)?,
            secret,
            files,
            batch: batch_name(),
            total: files.iter().map(|f| f.size).sum(),
            sent: Default::default(),
            report,
            cancel,
        })
    }

    pub fn kind(&self) -> Kind {
        self.service.kind
    }
    /// Adresse de l'API + chemin (constant, sans donnée de l'utilisateur ; sinon `join`).
    pub fn api(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str().trim_end_matches('/'))
    }

    /// Requête envoyée, réponse en succès (ou erreur lisible).
    pub async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        checked(self.kind(), req.send().await?).await
    }
    /// Requête envoyée, réponse JSON lue.
    pub async fn json<T: serde::de::DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T> {
        Ok(self.send(req).await?.json().await?)
    }
    /// Requête envoyée, corps de la réponse lu et ignoré (la connexion reste réutilisable).
    pub async fn ok(&self, req: reqwest::RequestBuilder) -> Result<()> {
        let _ = self.send(req).await?.bytes().await;
        Ok(())
    }

    /// `n` octets de plus sont partis ; refuse de continuer si l'utilisateur a annulé.
    pub fn advance(&self, n: u64) -> Result<()> {
        let sent = self.sent.fetch_add(n, Ordering::Relaxed) + n;
        (self.report)(sent);
        self.check_cancel()
    }
    pub fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(AppError::Invalid(msg!(
                "share.cancelled",
                "upload cancelled"
            )))
        } else {
            Ok(())
        }
    }
    pub fn expires_at(&self) -> i64 {
        crate::clock::now() + self.service.expiry_days * 86_400
    }
    pub fn link(&self, url: String) -> SharedLink {
        SharedLink {
            url,
            names: self.files.iter().map(|f| f.name.clone()).collect(),
            size: self.total,
            expires_at: self.kind().link_expires().then(|| self.expires_at()),
        }
    }

    /// Envoi d'un fichier par plages (`Content-Range`) à une session de dépôt (OneDrive, Drive). `308`
    /// (Drive : morceau reçu, la suite est attendue) compte comme un succès.
    pub async fn put_ranges(
        &self,
        file: &LocalFile,
        session: &Url,
        chunk: u64,
        bearer: bool,
    ) -> Result<()> {
        for (start, len) in chunks(file.size, chunk) {
            self.check_cancel()?;
            let bytes = file.read(start, len).await?;
            let mut req = self
                .http
                .put(session.clone())
                .header(
                    "Content-Range",
                    format!("bytes {start}-{}/{}", start + len - 1, file.size),
                )
                .body(bytes);
            if bearer {
                req = req.bearer_auth(self.secret);
            }
            let resp = req.send().await?;
            if resp.status().as_u16() != 308 {
                checked(self.kind(), resp).await?;
            }
            self.advance(len)?;
        }
        Ok(())
    }
}

/// Réponse en erreur → message lisible (statut et début du corps, jamais d'en-tête : la clé n'y est pas).
async fn checked(kind: Kind, resp: reqwest::Response) -> Result<reqwest::Response> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let detail: String = body.chars().take(300).collect();
    let e = msg!(
        "share.refused",
        "{service} refused the request ({status}): {detail}",
        service = kind.name(),
        status = status,
        detail = detail
    );
    Err(
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            AppError::Auth(e)
        } else {
            AppError::Invalid(e)
        },
    )
}

/// Réponse acceptée mais pas celle attendue (format changé chez le service, adresse refusée).
pub fn unexpected(kind: Kind) -> AppError {
    AppError::Invalid(msg!(
        "share.unexpected",
        "unexpected response from {service}",
        service = kind.name()
    ))
}

/// Client HTTP des dépôts. Distinct de celui d'OAuth (`mail::oauth`) : pas de délai global (un morceau peut
/// prendre longtemps sur une ligne lente), seulement à la connexion ; certificats vérifiés par le système.
fn http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let client = crate::tls::http_builder()?
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

/// Dépôts en cours (état de l'application) : drapeau d'annulation par identifiant donné par l'interface.
#[derive(Default)]
pub struct Uploads(Mutex<HashMap<String, Arc<AtomicBool>>>);

impl Uploads {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<AtomicBool>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Enregistre un dépôt ; le drapeau est retiré quand le garde disparaît, quelle que soit l'issue.
    fn start(&self, id: &str) -> Running<'_> {
        let flag = Arc::new(AtomicBool::new(false));
        self.map().insert(id.to_string(), flag.clone());
        Running {
            uploads: self,
            id: id.to_string(),
            flag,
        }
    }
    pub fn cancel(&self, id: &str) {
        if let Some(flag) = self.map().get(id) {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

struct Running<'a> {
    uploads: &'a Uploads,
    id: String,
    flag: Arc<AtomicBool>,
}
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.uploads.map().remove(&self.id);
    }
}

/// Dépose `paths` chez le service `service_id` et renvoie le lien.
pub async fn upload(
    db: &SqlitePool,
    uploads: &Uploads,
    service_id: &str,
    upload_id: &str,
    paths: Vec<PathBuf>,
    progress: impl Fn(Progress) + Sync,
) -> Result<SharedLink> {
    let service = get(db, service_id).await?;
    let mut files = Vec::with_capacity(paths.len());
    for p in paths {
        files.push(LocalFile::open(p).await?);
    }
    let secret = match service.kind.oauth() {
        Some((provider, _)) => oauth::fresh_access_token(provider, &secret_id(&service.id)).await?,
        None => secrets::password(&secret_id(&service.id)).await?,
    };
    let running = uploads.start(upload_id);
    let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
    let total = files.iter().map(|f| f.size).sum();
    let report = |sent: u64| {
        progress(Progress {
            names: names.clone(),
            sent,
            total,
        })
    };
    report(0);
    let job = Job::new(
        http_client()?,
        &service,
        &secret,
        &files,
        &report,
        &running.flag,
    )?;
    match service.kind {
        Kind::Nextcloud => nextcloud::upload(&job).await,
        Kind::Transfernow => transfernow::upload(&job).await,
        Kind::Smash => smash::upload(&job).await,
        Kind::Filemail => filemail::upload(&job).await,
        Kind::Onedrive => onedrive::upload(&job).await,
        Kind::Gdrive => gdrive::upload(&job).await,
    }
}

/// Nom du dossier (ou titre du transfert) d'un lot : date et suffixe aléatoire, sans rien de l'utilisateur.
fn batch_name() -> String {
    let date = chrono::Utc::now().format("%Y-%m-%d");
    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    format!("Envelope {date} {suffix}")
}

#[cfg(test)]
pub(crate) mod testing {
    //! Serveur HTTP minimal pour rejouer les échanges d'un service sans compte réel : chaque requête est
    //! enregistrée, la réponse vient d'une fonction du test.
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug, Clone)]
    pub struct Request {
        pub method: String,
        pub path: String,
        pub headers: Vec<(String, String)>,
        pub body: Vec<u8>,
    }
    impl Request {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
        pub fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
        }
    }

    pub struct Reply {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }
    pub fn json(status: u16, v: serde_json::Value) -> Reply {
        Reply {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: v.to_string(),
        }
    }
    pub fn empty(status: u16) -> Reply {
        Reply {
            status,
            headers: vec![],
            body: String::new(),
        }
    }

    pub struct Server {
        pub base: String,
        pub log: Arc<Mutex<Vec<Request>>>,
    }

    pub async fn serve(
        handler: impl Fn(&Request, &str) -> Reply + Send + Sync + 'static,
    ) -> Server {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Arc<Mutex<Vec<Request>>> = Default::default();
        let (handler, log2, base2) = (Arc::new(handler), log.clone(), base.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let (handler, log, base) = (handler.clone(), log2.clone(), base2.clone());
                tokio::spawn(async move {
                    loop {
                        let Some(req) = read_request(&mut sock).await else {
                            return;
                        };
                        log.lock().unwrap().push(req.clone());
                        let r = handler(&req, &base);
                        let mut out = format!(
                            "HTTP/1.1 {} X\r\nContent-Length: {}\r\n",
                            r.status,
                            r.body.len()
                        );
                        for (k, v) in &r.headers {
                            out.push_str(&format!("{k}: {v}\r\n"));
                        }
                        out.push_str("\r\n");
                        out.push_str(&r.body);
                        if sock.write_all(out.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Server { base, log }
    }

    async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<Request> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let mut first = lines.next()?.split_whitespace();
        let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        let len: usize = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(0);
        let mut body = buf[head_end + 4..].to_vec();
        while body.len() < len {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        Some(Request {
            method,
            path,
            headers,
            body,
        })
    }

    /// Lot de fichiers temporaires et tâche prête à envoyer.
    pub struct Fixture {
        pub dir: std::path::PathBuf,
        pub files: Vec<super::LocalFile>,
        pub cancel: std::sync::atomic::AtomicBool,
    }

    impl Fixture {
        pub async fn new(sizes: &[usize]) -> Self {
            let dir = std::env::temp_dir().join(format!("envelope-share-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut files = Vec::new();
            for (i, size) in sizes.iter().enumerate() {
                let p = dir.join(format!("fichier {i}.bin"));
                std::fs::write(&p, (0..*size).map(|b| (b % 251) as u8).collect::<Vec<_>>())
                    .unwrap();
                files.push(super::LocalFile::open(p).await.unwrap());
            }
            Self {
                dir,
                files,
                cancel: Default::default(),
            }
        }

        /// Tâche vers le serveur d'essai (adresse enregistrée sur le service), lot au nom fixe.
        pub fn job<'a>(
            &'a self,
            http: &'a reqwest::Client,
            service: &'a super::ShareService,
            report: &'a (dyn Fn(u64) + Sync),
        ) -> super::Job<'a> {
            let mut job =
                super::Job::new(http, service, "SECRET", &self.files, report, &self.cancel)
                    .unwrap();
            job.batch = "Envelope lot".into();
            job
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Service d'essai qui pointe vers `base` (serveur local).
    pub fn service(kind: super::Kind, base: &str) -> super::ShareService {
        super::ShareService {
            id: "s1".into(),
            kind,
            label: "test".into(),
            url: Some(base.into()),
            username: Some("alice".into()),
            region: Some("eu-west-3".into()),
            expiry_days: 7,
        }
    }

    /// Octets attendus du fichier `i` de la fixture, `[start, start + len)`.
    pub fn bytes(start: usize, len: usize) -> Vec<u8> {
        (start..start + len).map(|b| (b % 251) as u8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morceaux_couvrent_le_fichier() {
        assert_eq!(chunks(10, 10).collect::<Vec<_>>(), vec![(0, 10)]);
        assert_eq!(
            chunks(25, 10).collect::<Vec<_>>(),
            vec![(0, 10), (10, 10), (20, 5)]
        );
    }

    #[test]
    fn adresses_https_seulement_hors_machine_locale() {
        let ok = |u: &str| checked_url(Kind::Filemail, u).is_ok();
        assert!(ok("https://8888.filemail.com/savefile.ashx"));
        assert!(ok("http://127.0.0.1:8089/x") && ok("http://localhost/x"));
        assert!(!ok("http://8888.filemail.com/savefile.ashx"));
        assert!(
            !ok("https://u:p@exemple.fr/") && !ok("ftp://exemple.fr/") && !ok("pas une adresse")
        );
    }

    #[test]
    fn duree_de_validite_bornee() {
        assert!(check_expiry(0).is_err());
        assert!(check_expiry(366).is_err());
        assert_eq!(check_expiry(30).unwrap(), 30);
    }

    #[tokio::test]
    async fn lecture_par_morceaux_et_annulation() {
        let fx = testing::Fixture::new(&[25]).await;
        let f = &fx.files[0];
        assert_eq!(f.name, "fichier 0.bin");
        assert_eq!(f.read(20, 5).await.unwrap(), testing::bytes(20, 5));
        assert!(
            f.read(20, 10).await.is_err(),
            "lecture au-delà de la fin refusée"
        );

        let service = testing::service(Kind::Transfernow, "http://127.0.0.1:1");
        let seen = std::sync::Mutex::new(Vec::new());
        let report = |n: u64| seen.lock().unwrap().push(n);
        let http = reqwest::Client::new();
        let job = fx.job(&http, &service, &report);
        job.advance(10).unwrap();
        fx.cancel.store(true, Ordering::Relaxed);
        assert!(job.advance(15).is_err());
        assert_eq!(*seen.lock().unwrap(), vec![10, 25]);
    }
}

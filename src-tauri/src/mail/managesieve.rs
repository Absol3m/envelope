//! Client ManageSieve (RFC 5804) : installe le script des règles (`sieve.rs`) sur le serveur du compte.
//!
//! Le protocole vient d'une bibliothèque (io-managesieve, sans entrées-sorties : elle dit quoi lire et écrire) ; cette
//! couche ne fait que fournir la connexion : TCP, puis TLS par `tls.rs` (certificats vérifiés par le système) à la
//! demande de STARTTLS, obligatoire — jamais d'identifiants en clair. TCP et nom TLS : mêmes fonctions que l'IMAP.

use std::sync::Arc;
use std::time::Duration;

use io_managesieve::coroutine::{
    ManagesieveCoroutine, ManagesieveCoroutineState, ManagesieveYield,
};
use io_managesieve::rfc5804::deletescript::ManagesieveScriptDelete;
use io_managesieve::rfc5804::listscripts::{ManagesieveScript, ManagesieveScriptList};
use io_managesieve::rfc5804::putscript::ManagesieveScriptPut;
use io_managesieve::rfc5804::setactive::ManagesieveScriptActivate;
use io_managesieve::session::{
    ManagesieveSessionOpen, ManagesieveSessionOpenError, ManagesieveSessionOpenOptions,
    ManagesieveSessionOpenYield, ManagesieveSessionTransport,
};
use io_sasl::mechanism::Sasl;
use io_sasl::rfc4616::plain::SaslPlainCreds;
use io_sasl::xoauth2::SaslXoauth2Creds;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::TlsConnector;

use crate::error::{AppError, Result};
use crate::mail::account::Credential;
use crate::mail::imap::{tcp_connect, tls_name, Io};

/// Port IANA de ManageSieve.
pub const PORT: u16 = 4190;
const TIMEOUT: Duration = Duration::from_secs(20);

/// Erreur du serveur ou de l'échange, pour l'utilisateur (le détail vient de la bibliothèque, en anglais).
fn failed(detail: impl std::fmt::Display) -> AppError {
    AppError::Invalid(msg!(
        "sieve.failed",
        "server filters (ManageSieve): {detail}",
        detail = detail
    ))
}

/// Session ManageSieve ouverte et authentifiée.
pub struct Sieve {
    stream: Box<dyn Io>,
    /// Extensions Sieve annoncées par le serveur (`fileinto`, `imap4flags`…).
    pub extensions: Vec<String>,
}

/// Comment joindre le serveur : STARTTLS (le cas normal), ou en clair pour le serveur d'essai local.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Link {
    StartTls,
    #[cfg(test)]
    Cleartext,
}

async fn timed<T>(f: impl std::future::Future<Output = std::io::Result<T>>) -> Result<T> {
    tokio::time::timeout(TIMEOUT, f)
        .await
        .map_err(|_| failed("timeout"))?
        .map_err(failed)
}

impl Sieve {
    /// Se connecte à `host:port`, passe en TLS (STARTTLS) et s'authentifie.
    pub async fn open(
        host: &str,
        port: u16,
        cred: &Credential,
        link: Link,
        tls: Arc<ClientConfig>,
    ) -> Result<Self> {
        let sasl = match cred {
            Credential::Password { user, password } => Sasl::Plain(SaslPlainCreds {
                authzid: None,
                authcid: user.clone(),
                passwd: password.clone().into(),
            }),
            Credential::OAuth { user, access_token } => Sasl::Xoauth2(SaslXoauth2Creds {
                username: user.clone(),
                token: access_token.clone().into(),
            }),
        };
        let opts = ManagesieveSessionOpenOptions {
            starttls: link == Link::StartTls,
            allow_cleartext_auth: link != Link::StartTls,
        };
        let transport = ManagesieveSessionTransport::Tcp {
            host: host.to_string(),
            port,
        };
        let mut session = ManagesieveSessionOpen::new(transport, Some(sasl), opts);
        // TCP nu jusqu'à STARTTLS, puis TLS.
        let mut conn: Option<Conn> = None;
        let mut buf = vec![0u8; 8192];
        let mut read: Option<usize> = None;
        let data = loop {
            match session.resume(read.take().map(|n| &buf[..n])) {
                ManagesieveCoroutineState::Yielded(
                    ManagesieveSessionOpenYield::WantsTcpConnect { host, port },
                ) => {
                    conn = Some(Conn::Tcp(tcp_connect(&host, port).await?));
                }
                ManagesieveCoroutineState::Yielded(
                    ManagesieveSessionOpenYield::WantsTlsUpgrade,
                ) => {
                    let Some(Conn::Tcp(t)) = conn.take() else {
                        return Err(failed("not connected"));
                    };
                    let tls =
                        timed(TlsConnector::from(tls.clone()).connect(tls_name(host)?, t)).await?;
                    conn = Some(Conn::Tls(Box::new(tls)));
                }
                ManagesieveCoroutineState::Yielded(ManagesieveSessionOpenYield::WantsWrite(
                    bytes,
                )) => {
                    timed(Conn::get(&mut conn)?.write_all(&bytes)).await?;
                }
                ManagesieveCoroutineState::Yielded(ManagesieveSessionOpenYield::WantsRead) => {
                    read = Some(timed(Conn::get(&mut conn)?.read(&mut buf)).await?);
                }
                ManagesieveCoroutineState::Yielded(other) => {
                    return Err(failed(format!("unexpected request {other:?}")));
                }
                ManagesieveCoroutineState::Complete(result) => {
                    break result.map_err(|e| match e {
                        ManagesieveSessionOpenError::Authenticate(e) => AppError::Auth(msg!(
                            "sieve.refused",
                            "server filters (ManageSieve): sign-in refused: {detail}",
                            detail = e
                        )),
                        e => failed(e),
                    })?
                }
            }
        };
        let stream = match conn {
            Some(Conn::Tls(s)) => s,
            Some(Conn::Tcp(t)) => Box::new(t),
            None => return Err(failed("not connected")),
        };
        Ok(Self {
            stream,
            extensions: data
                .capabilities
                .sieve()
                .into_iter()
                .map(str::to_string)
                .collect(),
        })
    }

    /// Mène une commande jusqu'à sa réponse.
    async fn run<C>(&mut self, mut command: C) -> Result<C::Return>
    where
        C: ManagesieveCoroutine<Yield = ManagesieveYield>,
    {
        let mut buf = vec![0u8; 8192];
        let mut read: Option<usize> = None;
        loop {
            match command.resume(read.take().map(|n| &buf[..n])) {
                ManagesieveCoroutineState::Yielded(ManagesieveYield::WantsWrite(bytes)) => {
                    timed(self.stream.write_all(&bytes)).await?;
                }
                ManagesieveCoroutineState::Yielded(ManagesieveYield::WantsRead) => {
                    read = Some(timed(self.stream.read(&mut buf)).await?);
                }
                ManagesieveCoroutineState::Complete(r) => return Ok(r),
            }
        }
    }

    pub async fn list(&mut self) -> Result<Vec<ManagesieveScript>> {
        self.run(ManagesieveScriptList::new())
            .await?
            .map_err(failed)
    }

    /// Dépose (ou remplace) le script ; le serveur le compile et refuse un script invalide.
    pub async fn put(&mut self, name: &str, script: &str) -> Result<()> {
        self.run(ManagesieveScriptPut::new(name, script.as_bytes()))
            .await?
            .map(drop)
            .map_err(failed)
    }

    /// Rend ce script actif ; `None` : plus aucun.
    pub async fn activate(&mut self, name: Option<&str>) -> Result<()> {
        self.run(ManagesieveScriptActivate::new(name))
            .await?
            .map_err(failed)
    }

    pub async fn delete(&mut self, name: &str) -> Result<()> {
        self.run(ManagesieveScriptDelete::new(name))
            .await?
            .map_err(failed)
    }
}

/// Connexion en cours d'ouverture : TCP avant STARTTLS, TLS après.
enum Conn {
    Tcp(TcpStream),
    Tls(Box<dyn Io>),
}

impl Conn {
    fn get(conn: &mut Option<Conn>) -> Result<&mut (dyn Io + 'static)> {
        match conn {
            Some(Conn::Tcp(t)) => Ok(t),
            Some(Conn::Tls(s)) => Ok(s.as_mut()),
            None => Err(failed("not connected")),
        }
    }
}

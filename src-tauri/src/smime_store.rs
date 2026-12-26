//! Certificats S/MIME à nous : import d'un fichier PKCS#12 (certificat, chaîne, clé privée), annuaire, suppression.
//! La clé privée n'est jamais en base : elle vit dans le trousseau du système (comme les clés OpenPGP), en PKCS#8 base64 ;
//! si l'utilisateur le demande, elle y est **chiffrée** par le mot de passe du fichier, redemandé à l'usage et gardé
//! quelques minutes en mémoire (même cache que les phrases secrètes OpenPGP).

use base64::Engine;
use der::Decode;
use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
use pkcs8::{EncryptedPrivateKeyInfoRef, PrivateKeyInfoRef};
use rsa::pkcs8::DecodePrivateKey;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use x509_cert::Certificate;
use zeroize::Zeroizing;

use crate::error::{AppError, Result};
use crate::mail::secrets::{self, KeyKind};

/// Taille maximale d'un fichier PKCS#12 lu : borne contre un fichier forgé.
pub const MAX_P12: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, sqlx::FromRow, ts_rs::TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct SmimeCertInfo {
    pub fingerprint: String,
    pub subject: String,
    #[sqlx(json)]
    pub emails: Vec<String>,
    pub has_secret: bool,
    /// La clé est chiffrée par le mot de passe du fichier : il faut le saisir pour déchiffrer ou signer.
    pub protected: bool,
    pub not_before: i64,
    pub not_after: i64,
}

const COLUMNS: &str = "fingerprint, subject, emails, has_secret, protected, not_before, not_after";

pub fn invalid_p12() -> AppError {
    AppError::Invalid(msg!(
        "smime.invalid_p12",
        "this is not a readable PKCS#12 file"
    ))
}

fn bad_password() -> AppError {
    AppError::Invalid(msg!(
        "smime.bad_password",
        "wrong password for this PKCS#12 file"
    ))
}

fn unsupported_key() -> AppError {
    AppError::Invalid(msg!(
        "smime.unsupported_key",
        "only RSA certificates are supported for now"
    ))
}

/// Contenu d'un fichier PKCS#12 : certificat, intermédiaires et clé (PKCS#8, jamais journalisée).
struct Bundle {
    leaf: Vec<u8>,
    chain: Vec<Vec<u8>>,
    key: Zeroizing<Vec<u8>>,
}

fn open_p12(data: &[u8], password: &str) -> Result<Bundle> {
    let store = KeyStore::from_pkcs12(data, password, Pkcs12ImportPolicy::Strict).map_err(|e| {
        // La somme de contrôle (MAC) ne correspond que si le mot de passe est faux.
        if e.to_string().contains("MAC") {
            bad_password()
        } else {
            invalid_p12()
        }
    })?;
    let (_, chain) = store.private_key_chain().ok_or_else(invalid_p12)?;
    let mut certs = chain.certs().iter().map(|c| c.as_der().to_vec());
    let leaf = certs.next().ok_or_else(invalid_p12)?;
    Ok(Bundle {
        leaf,
        chain: certs.collect(),
        key: Zeroizing::new(chain.key().as_der().to_vec()),
    })
}

fn fingerprint_of(der: &[u8]) -> String {
    hex::encode_upper(Sha256::digest(der))
}

fn unix(t: &x509_cert::time::Time) -> i64 {
    i64::try_from(t.to_unix_duration().as_secs()).unwrap_or(0)
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<SmimeCertInfo>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM smime_certs ORDER BY added_at DESC"
    )))
    .fetch_all(pool)
    .await?)
}

/// Importe un fichier PKCS#12. `protect` : la clé est gardée chiffrée par `password` dans le trousseau.
pub async fn import_p12(
    pool: &SqlitePool,
    data: Vec<u8>,
    password: String,
    protect: bool,
) -> Result<SmimeCertInfo> {
    if data.len() > MAX_P12 {
        return Err(invalid_p12());
    }
    // Calcul (KDF du fichier, analyse) hors de l'exécuteur.
    let (bundle, cert, sealed) = tokio::task::spawn_blocking(move || -> Result<_> {
        let bundle = open_p12(&data, &password)?;
        // Seules les clés RSA servent pour l'instant (déchiffrement) : on refuse le reste dès l'import.
        rsa::PrivateKey::from_pkcs8_der(&bundle.key).map_err(|_| unsupported_key())?;
        let cert = Certificate::from_der(&bundle.leaf).map_err(|_| invalid_p12())?;
        let key_bytes: Zeroizing<Vec<u8>> = Zeroizing::new(if protect {
            let info =
                PrivateKeyInfoRef::try_from(bundle.key.as_slice()).map_err(|_| invalid_p12())?;
            info.encrypt(password.as_bytes())
                .map_err(|_| invalid_p12())?
                .as_bytes()
                .to_vec()
        } else {
            bundle.key.to_vec()
        });
        let sealed = base64::engine::general_purpose::STANDARD.encode(&key_bytes);
        Ok((bundle, cert, sealed))
    })
    .await
    .map_err(crate::smime::interrupted)??;

    let fp = fingerprint_of(&bundle.leaf);
    let emails = crate::smime::cert_emails(&cert);
    let validity = &cert.tbs_certificate.validity;
    let chain: Vec<String> = bundle
        .chain
        .iter()
        .map(|c| base64::engine::general_purpose::STANDARD.encode(c))
        .collect();
    secrets::store_key_secret(KeyKind::Smime, &fp, sealed).await?;
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO smime_certs (fingerprint, der, chain, subject, emails, has_secret, protected, not_before, not_after, added_at) \
         VALUES (?,?,?,?,?,1,?,?,?,?) \
         ON CONFLICT(fingerprint) DO UPDATE SET der = excluded.der, chain = excluded.chain, subject = excluded.subject, \
         emails = excluded.emails, has_secret = 1, protected = excluded.protected \
         RETURNING {COLUMNS}"
    )))
    .bind(&fp)
    .bind(&bundle.leaf)
    .bind(serde_json::to_string(&chain)?)
    .bind(cert.tbs_certificate.subject.to_string())
    .bind(serde_json::to_string(&emails)?)
    .bind(protect)
    .bind(unix(&validity.not_before))
    .bind(unix(&validity.not_after))
    .bind(crate::clock::now())
    .fetch_one(pool)
    .await?)
}

/// Nos clés privées RSA **désignées par ces destinataires**, avec le mot de passe connu (saisi à l'instant, sinon gardé
/// en mémoire) pour celles que le trousseau garde chiffrées. Une clé qu'on ne peut pas ouvrir reste dans la liste,
/// verrouillée : c'est ce qui permet de demander le mot de passe. La correspondance se fait sur les certificats publics
/// de la base : aucune lecture du trousseau ni dérivation lente pour un message qui ne nous est pas adressé.
pub async fn own_keys(
    pool: &SqlitePool,
    typed: Option<&str>,
    recipients: &[cms::enveloped_data::RecipientIdentifier],
) -> Result<Vec<crate::smime::OwnKey>> {
    let rows: Vec<(String, Vec<u8>, bool)> =
        sqlx::query_as("SELECT fingerprint, der, protected FROM smime_certs WHERE has_secret = 1")
            .fetch_all(pool)
            .await?;
    let mut sealed = Vec::new();
    for (fingerprint, der, protected) in rows {
        let Ok(cert) = Certificate::from_der(&der) else {
            continue;
        };
        if !recipients
            .iter()
            .any(|rid| crate::smime::is_recipient(&cert, rid))
        {
            continue;
        }
        if let Some(b64) = secrets::load_key_secret(KeyKind::Smime, &fingerprint).await? {
            let pass = typed
                .map(str::to_string)
                .or_else(|| crate::pgp_store::cached_passphrase(&fingerprint));
            sealed.push((fingerprint, cert, protected, b64, pass));
        }
    }
    // Dérivation du mot de passe (volontairement lente) et analyse hors de l'exécuteur.
    tokio::task::spawn_blocking(move || {
        sealed
            .into_iter()
            .map(|(fingerprint, cert, protected, b64, pass)| {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .ok()
                    .map(Zeroizing::new);
                let secret = bytes.and_then(|bytes| {
                    if protected {
                        let p = pass.as_deref()?;
                        let doc = EncryptedPrivateKeyInfoRef::try_from(bytes.as_slice())
                            .ok()?
                            .decrypt(p.as_bytes())
                            .ok()?;
                        let key = rsa::PrivateKey::from_pkcs8_der(doc.as_bytes()).ok()?;
                        // Le mot de passe a ouvert la clé : on le garde quelques minutes.
                        crate::pgp_store::remember_passphrase(&fingerprint, p);
                        Some(key)
                    } else {
                        rsa::PrivateKey::from_pkcs8_der(&bytes).ok()
                    }
                });
                crate::smime::OwnKey { cert, secret }
            })
            .collect()
    })
    .await
    .map_err(crate::smime::interrupted)
}

/// Supprime toutes les clés privées S/MIME (réinitialisation de l'application) : trousseau et annuaire.
pub async fn delete_all(pool: &SqlitePool) -> Result<()> {
    let fingerprints: Vec<String> = sqlx::query_scalar("SELECT fingerprint FROM smime_certs")
        .fetch_all(pool)
        .await?;
    for fp in fingerprints {
        secrets::delete_key_secret(KeyKind::Smime, &fp).await?;
    }
    sqlx::query("DELETE FROM smime_certs").execute(pool).await?;
    crate::pgp_store::forget_passphrases();
    Ok(())
}

pub async fn delete(pool: &SqlitePool, fingerprint: &str) -> Result<()> {
    secrets::delete_key_secret(KeyKind::Smime, fingerprint).await?;
    sqlx::query("DELETE FROM smime_certs WHERE fingerprint = ?")
        .bind(fingerprint)
        .execute(pool)
        .await?;
    crate::pgp_store::forget_passphrases();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/smime");
        std::fs::read(dir.join(name)).unwrap()
    }

    #[test]
    fn fichier_pkcs12_moderne_et_ancien() {
        for name in ["modern.p12", "legacy.p12"] {
            let b = open_p12(&fixture(name), "secret").unwrap();
            assert!(rsa::PrivateKey::from_pkcs8_der(&b.key).is_ok(), "{name}");
            let cert = Certificate::from_der(&b.leaf).unwrap();
            assert_eq!(
                crate::smime::cert_emails(&cert),
                vec!["alice@example.org".to_string()]
            );
            assert_eq!(fingerprint_of(&b.leaf).len(), 64);
        }
    }

    fn own_key(secret_locked: bool) -> crate::smime::OwnKey {
        let b = open_p12(&fixture("modern.p12"), "secret").unwrap();
        crate::smime::OwnKey {
            cert: Certificate::from_der(&b.leaf).unwrap(),
            secret: (!secret_locked).then(|| rsa::PrivateKey::from_pkcs8_der(&b.key).unwrap()),
        }
    }

    fn cms_of(name: &str) -> Vec<u8> {
        match crate::smime::shape(&fixture(name)) {
            Some(crate::smime::Shape::Encrypted { cms }) => cms,
            other => panic!("pas chiffré : {other:?}"),
        }
    }

    #[test]
    fn dechiffre_avec_notre_cle() {
        let d = crate::smime::decrypt(&cms_of("rsa_encrypted.eml"), &[own_key(false)]).unwrap();
        assert!(String::from_utf8_lossy(&d).contains("Bonjour Bob"));
    }

    #[test]
    fn cle_verrouillee_ou_etrangere() {
        let cms = cms_of("rsa_encrypted.eml");
        assert_eq!(
            crate::smime::decrypt(&cms, &[own_key(true)]).err(),
            Some(crate::openpgp::DecryptError::Passphrase)
        );
        assert_eq!(
            crate::smime::decrypt(&cms, &[]).err(),
            Some(crate::openpgp::DecryptError::NoKey)
        );
        assert_eq!(
            crate::smime::decrypt(b"junk", &[own_key(false)]).err(),
            Some(crate::openpgp::DecryptError::Failed)
        );
    }

    #[test]
    fn signe_puis_chiffre_est_verifie_a_l_ouverture() {
        let raw = {
            let mut r = b"From: alice@example.org\r\n".to_vec();
            r.extend(fixture("rsa_signed_encrypted.eml"));
            r
        };
        let Some(crate::smime::Step::Decrypt { cms, envelope, .. }) =
            crate::smime::analyse(&raw, Vec::new, rustls::pki_types::UnixTime::now())
        else {
            panic!("pas chiffré");
        };
        let ca = {
            use base64::Engine;
            let pem = String::from_utf8(fixture("ca.pem")).unwrap();
            let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
            let der = rustls::pki_types::CertificateDer::from(
                base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .unwrap(),
            );
            vec![webpki::anchor_from_trusted_cert(&der).unwrap().to_owned()]
        };
        let now = rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
            1_800_000_000,
        ));
        let r = crate::smime::open_encrypted(&cms, &[own_key(false)], &envelope, || ca, now);
        assert!(r.encrypted && r.error.is_none());
        assert_eq!(
            r.signature.map(|s| s.state),
            Some(crate::smime::SmimeState::Valid)
        );
        assert!(r.body_text.unwrap_or_default().contains("Bonjour Bob"));
    }

    #[test]
    fn mauvais_mot_de_passe_et_fichier_illisible() {
        let p = fixture("modern.p12");
        assert!(
            matches!(open_p12(&p, "nope"), Err(AppError::Invalid(m)) if m.code == "smime.bad_password")
        );
        assert!(
            matches!(open_p12(b"not a p12", "secret"), Err(AppError::Invalid(m)) if m.code == "smime.invalid_p12")
        );
    }

    #[test]
    fn cle_chiffree_par_le_mot_de_passe_se_relit() {
        let b = open_p12(&fixture("modern.p12"), "secret").unwrap();
        let info = PrivateKeyInfoRef::try_from(b.key.as_slice()).unwrap();
        let sealed = info.encrypt(b"secret").unwrap();
        assert_ne!(sealed.as_bytes(), b.key.as_slice());
        let enc = EncryptedPrivateKeyInfoRef::try_from(sealed.as_bytes()).unwrap();
        assert_eq!(enc.decrypt(b"secret").unwrap().as_bytes(), b.key.as_slice());
        assert!(enc.decrypt(b"wrong").is_err());
    }
}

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
    /// Notre certificat a été importé sans ses intermédiaires (export du Trousseau macOS, par exemple) : nos signatures
    /// ne joignent pas la chaîne et paraissent « non fiables » chez qui ne l'a pas. Calculé à la lecture, jamais stocké.
    #[sqlx(skip)]
    pub incomplete_chain: bool,
}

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
pub(crate) struct Bundle {
    pub(crate) leaf: Vec<u8>,
    pub(crate) chain: Vec<Vec<u8>>,
    pub(crate) key: Zeroizing<Vec<u8>>,
}

pub(crate) fn open_p12(data: &[u8], password: &str) -> Result<Bundle> {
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

/// Colonne `chain` : certificats intermédiaires (DER) en base64, liste JSON.
fn encode_chain(chain: &[Vec<u8>]) -> Result<String> {
    let b64: Vec<String> = chain
        .iter()
        .map(|c| base64::engine::general_purpose::STANDARD.encode(c))
        .collect();
    Ok(serde_json::to_string(&b64)?)
}

fn decode_chain(json: &str) -> Vec<Certificate> {
    serde_json::from_str::<Vec<String>>(json)
        .unwrap_or_default()
        .iter()
        .filter_map(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
        .filter_map(|d| Certificate::from_der(&d).ok())
        .collect()
}

fn fingerprint_of(der: &[u8]) -> String {
    hex::encode_upper(Sha256::digest(der))
}

fn unix(t: &x509_cert::time::Time) -> i64 {
    i64::try_from(t.to_unix_duration().as_secs()).unwrap_or(0)
}

/// Colonnes de [`SmimeCertRow`] : celles de [`SmimeCertInfo`] et, pour nos seuls certificats importés sans intermédiaire,
/// le certificat lui-même (de quoi voir s'il est auto-émis) ; rien de plus lu pour l'annuaire des correspondants.
const ROW_COLUMNS: &str =
    "fingerprint, subject, emails, has_secret, protected, not_before, not_after, \
                           CASE WHEN has_secret AND chain = '[]' THEN der END AS lone_der";

#[derive(sqlx::FromRow)]
struct SmimeCertRow {
    #[sqlx(flatten)]
    info: SmimeCertInfo,
    lone_der: Option<Vec<u8>>,
}

impl From<SmimeCertRow> for SmimeCertInfo {
    /// Ni intermédiaire joint ni certificat auto-émis : le destinataire ne peut pas remonter à une racine qu'il connaît.
    /// (Heuristique sur les noms ; compléter la chaîne : #147.)
    fn from(r: SmimeCertRow) -> Self {
        let incomplete_chain = r.lone_der.is_some_and(|der| {
            Certificate::from_der(&der)
                .is_ok_and(|c| c.tbs_certificate.issuer != c.tbs_certificate.subject)
        });
        SmimeCertInfo {
            incomplete_chain,
            ..r.info
        }
    }
}

pub async fn list(pool: &SqlitePool) -> Result<Vec<SmimeCertInfo>> {
    let rows: Vec<SmimeCertRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW_COLUMNS} FROM smime_certs ORDER BY added_at DESC"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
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
    // Sans mot de passe, rien pour protéger la clé (et un mot de passe vide n'est jamais redemandé) : trousseau seul.
    let protect = protect && !password.is_empty();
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
    secrets::store_key_secret(KeyKind::Smime, &fp, sealed).await?;
    let row: SmimeCertRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO smime_certs (fingerprint, der, chain, subject, emails, has_secret, protected, not_before, not_after, added_at) \
         VALUES (?,?,?,?,?,1,?,?,?,?) \
         ON CONFLICT(fingerprint) DO UPDATE SET der = excluded.der, chain = excluded.chain, subject = excluded.subject, \
         emails = excluded.emails, has_secret = 1, protected = excluded.protected \
         RETURNING {ROW_COLUMNS}"
    )))
    .bind(&fp)
    .bind(&bundle.leaf)
    .bind(encode_chain(&bundle.chain)?)
    .bind(cert.tbs_certificate.subject.to_string())
    .bind(serde_json::to_string(&emails)?)
    .bind(protect)
    .bind(unix(&validity.not_before))
    .bind(unix(&validity.not_after))
    .bind(crate::clock::now())
    .fetch_one(pool)
    .await?;
    Ok(row.into())
}

/// Ouvre une clé privée lue dans le trousseau (PKCS#8 base64, chiffrée par le mot de passe si `protected`). `None` :
/// mot de passe manquant ou faux, ou clé illisible. Un mot de passe qui l'a ouverte est gardé quelques minutes.
fn open_key(
    fingerprint: &str,
    protected: bool,
    b64: &str,
    pass: Option<&str>,
) -> Option<rsa::PrivateKey> {
    let bytes = Zeroizing::new(base64::engine::general_purpose::STANDARD.decode(b64).ok()?);
    if !protected {
        return rsa::PrivateKey::from_pkcs8_der(&bytes).ok();
    }
    let p = pass?;
    let doc = EncryptedPrivateKeyInfoRef::try_from(bytes.as_slice())
        .ok()?
        .decrypt(p.as_bytes())
        .ok()?;
    let key = rsa::PrivateKey::from_pkcs8_der(doc.as_bytes()).ok()?;
    crate::pgp_store::remember_passphrase(fingerprint, p);
    Some(key)
}

/// Mot de passe à essayer pour la clé `fingerprint` : saisi à l'instant, sinon gardé en mémoire.
fn password_for(fingerprint: &str, typed: Option<&str>) -> Option<String> {
    typed
        .map(str::to_string)
        .or_else(|| crate::pgp_store::cached_passphrase(fingerprint))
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
            let pass = password_for(&fingerprint, typed);
            sealed.push((fingerprint, cert, protected, b64, pass));
        }
    }
    // Dérivation du mot de passe (volontairement lente) et analyse hors de l'exécuteur.
    tokio::task::spawn_blocking(move || {
        sealed
            .into_iter()
            .map(
                |(fingerprint, cert, protected, b64, pass)| crate::smime::OwnKey {
                    secret: open_key(&fingerprint, protected, &b64, pass.as_deref()),
                    cert,
                },
            )
            .collect()
    })
    .await
    .map_err(crate::smime::interrupted)
}

/// Garde dans l'annuaire le certificat d'une signature valide (`certs` : celui du signataire, puis les autres joints),
/// pour pouvoir chiffrer à son titulaire. Un certificat déjà connu (le nôtre compris) n'est pas modifié ; le cas courant
/// (message rouvert) ne coûte qu'une lecture.
pub async fn remember_signer(pool: &SqlitePool, certs: &[Vec<u8>]) -> Result<()> {
    let Some((leaf, chain)) = certs.split_first() else {
        return Ok(());
    };
    let fingerprint = fingerprint_of(leaf);
    let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM smime_certs WHERE fingerprint = ?")
        .bind(&fingerprint)
        .fetch_optional(pool)
        .await?;
    let Ok(cert) = Certificate::from_der(leaf) else {
        return Ok(());
    };
    let emails = crate::smime::cert_emails(&cert);
    if known.is_some() || emails.is_empty() {
        return Ok(());
    }
    let validity = &cert.tbs_certificate.validity;
    sqlx::query(
        "INSERT INTO smime_certs (fingerprint, der, chain, subject, emails, has_secret, protected, not_before, not_after, added_at) \
         VALUES (?,?,?,?,?,0,0,?,?,?) ON CONFLICT(fingerprint) DO NOTHING",
    )
    .bind(fingerprint)
    .bind(leaf)
    .bind(encode_chain(chain)?)
    .bind(cert.tbs_certificate.subject.to_string())
    .bind(serde_json::to_string(&emails)?)
    .bind(unix(&validity.not_before))
    .bind(unix(&validity.not_after))
    .bind(crate::clock::now())
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct CertRow {
    fingerprint: String,
    der: Vec<u8>,
    chain: String,
    protected: bool,
}

/// Certificat en cours de validité pour `email` (le plus durable s'il y en a plusieurs) ; `own` : seulement ceux dont
/// on a la clé privée.
async fn cert_for(pool: &SqlitePool, email: &str, own: bool) -> Result<Option<CertRow>> {
    Ok(sqlx::query_as(
        "SELECT fingerprint, der, chain, protected FROM smime_certs \
         WHERE EXISTS (SELECT 1 FROM json_each(smime_certs.emails) WHERE value = ?1) \
           AND not_before <= ?2 AND not_after > ?2 AND (?3 = 0 OR has_secret = 1) \
         ORDER BY has_secret DESC, not_after DESC LIMIT 1",
    )
    .bind(email.to_lowercase())
    .bind(crate::clock::now())
    .bind(own)
    .fetch_optional(pool)
    .await?)
}

/// Empreinte du certificat qui servirait à chiffrer pour `email` (aperçu du composer).
pub async fn recipient_fingerprint(pool: &SqlitePool, email: &str) -> Result<Option<String>> {
    Ok(cert_for(pool, email, false).await?.map(|r| r.fingerprint))
}

/// Certificat pour chiffrer à `email`.
pub async fn recipient_cert(pool: &SqlitePool, email: &str) -> Result<Option<Certificate>> {
    Ok(cert_for(pool, email, false)
        .await?
        .and_then(|r| Certificate::from_der(&r.der).ok()))
}

/// Notre certificat pour une adresse, sa chaîne et sa clé privée ouverte (`None` : pas demandée, ou verrouillée).
pub struct Own {
    pub cert: Certificate,
    pub chain: Vec<Certificate>,
    pub key: Option<rsa::PrivateKey>,
}

/// Notre certificat pour `email` ; `with_key` : ouvrir aussi la clé (seulement pour signer : le trousseau n'est pas lu
/// pour un message seulement chiffré).
pub async fn own_cert(
    pool: &SqlitePool,
    email: &str,
    with_key: bool,
    typed: Option<&str>,
) -> Result<Option<Own>> {
    let Some(row) = cert_for(pool, email, true).await? else {
        return Ok(None);
    };
    let cert = Certificate::from_der(&row.der).map_err(|_| invalid_p12())?;
    let mut key = None;
    if with_key {
        if let Some(b64) = secrets::load_key_secret(KeyKind::Smime, &row.fingerprint).await? {
            let pass = password_for(&row.fingerprint, typed);
            let (fp, protected) = (row.fingerprint.clone(), row.protected);
            key = tokio::task::spawn_blocking(move || {
                open_key(&fp, protected, &b64, pass.as_deref())
            })
            .await
            .map_err(crate::smime::interrupted)?;
        }
    }
    Ok(Some(Own {
        cert,
        chain: decode_chain(&row.chain),
        key,
    }))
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
    use crate::smime::testkit::{alice, ca, fixture};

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
        let a = alice();
        crate::smime::OwnKey {
            cert: a.cert,
            secret: a.key.filter(|_| !secret_locked),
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
        let now = rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
            1_800_000_000,
        ));
        let r = crate::smime::open_encrypted(&cms, &[own_key(false)], &envelope, ca, now);
        assert!(r.encrypted && r.error.is_none());
        assert_eq!(
            r.signature.map(|s| s.state),
            Some(crate::smime::SmimeState::Valid)
        );
        assert!(r.body_text.unwrap_or_default().contains("Bonjour Bob"));
    }

    #[tokio::test]
    async fn annuaire_releve_le_signataire_sans_toucher_a_nos_certificats() {
        use der::Encode;
        let pool = crate::db::init_memory().await.unwrap();
        let b = open_p12(&fixture("modern.p12"), "secret").unwrap();
        let ca = Certificate::from_der(&b.chain[0])
            .unwrap()
            .to_der()
            .unwrap();
        crate::smime_store::remember_signer(&pool, &[b.leaf.clone(), ca])
            .await
            .unwrap();
        let fp = fingerprint_of(&b.leaf);
        assert_eq!(
            recipient_fingerprint(&pool, "Alice@Example.org")
                .await
                .unwrap(),
            Some(fp.clone())
        );
        assert!(recipient_fingerprint(&pool, "bob@example.org")
            .await
            .unwrap()
            .is_none());
        // Un correspondant n'est pas un certificat à nous : rien pour signer.
        assert!(own_cert(&pool, "alice@example.org", false, None)
            .await
            .unwrap()
            .is_none());
        // Déjà connu comme le nôtre : la ligne n'est pas rétrogradée.
        sqlx::query("UPDATE smime_certs SET has_secret = 1 WHERE fingerprint = ?")
            .bind(&fp)
            .execute(&pool)
            .await
            .unwrap();
        remember_signer(&pool, std::slice::from_ref(&b.leaf))
            .await
            .unwrap();
        let own = own_cert(&pool, "alice@example.org", false, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(own.chain.len(), 1, "la chaîne relevée est gardée");
        // Expiré : plus proposé.
        sqlx::query("UPDATE smime_certs SET not_after = 1")
            .execute(&pool)
            .await
            .unwrap();
        assert!(recipient_fingerprint(&pool, "alice@example.org")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn chaine_incomplete_signalee_pour_nos_certificats_seulement() {
        let pool = crate::db::init_memory().await.unwrap();
        let b = open_p12(&fixture("modern.p12"), "secret").unwrap();
        let flags = |pool: SqlitePool| async move {
            list(&pool)
                .await
                .unwrap()
                .into_iter()
                .map(|c| (c.fingerprint, c.incomplete_chain))
                .collect::<Vec<_>>()
        };
        // Certificat final seul, la racine (auto-émise) seule : ni l'un ni l'autre n'est à nous.
        remember_signer(&pool, std::slice::from_ref(&b.leaf))
            .await
            .unwrap();
        remember_signer(&pool, std::slice::from_ref(&b.chain[0]))
            .await
            .unwrap();
        assert!(flags(pool.clone()).await.iter().all(|(_, f)| !f));
        sqlx::query("UPDATE smime_certs SET has_secret = 1")
            .execute(&pool)
            .await
            .unwrap();
        let leaf = fingerprint_of(&b.leaf);
        for (fp, flag) in flags(pool.clone()).await {
            assert_eq!(flag, fp == leaf, "seul le certificat final sans chaîne");
        }
        // Chaîne complétée : plus d'avertissement.
        sqlx::query("UPDATE smime_certs SET chain = ? WHERE fingerprint = ?")
            .bind(encode_chain(&b.chain).unwrap())
            .bind(&leaf)
            .execute(&pool)
            .await
            .unwrap();
        assert!(flags(pool).await.iter().all(|(_, f)| !f));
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

//! Signature et chiffrement S/MIME à l'envoi (RFC 8551, CMS RFC 5652) : réunit l'annuaire (certificats des
//! correspondants, relevés sur leurs signatures valides), notre certificat et sa clé (trousseau), et la construction MIME
//! (`smtp::build_smime`).
//!
//! Comme pour OpenPGP : jamais de chiffrement sans notre propre certificat (notre copie dans « Envoyés » serait
//! illisible), et un certificat manquant fait échouer l'envoi : jamais d'envoi en clair d'un message demandé chiffré ou
//! signé.
//!
//! Les structures CMS sont écrites avec les types de `cms` (sans son module `builder`, qui tirerait l'ancienne crate
//! `rsa` 0.9 et son avis RUSTSEC-2023-0071) ; signature et chiffrement RSA par `rsa` 0.10, contenu par `aes` + `cbc`.
//! Choix d'algorithmes : ceux que tous les clients lisent (Thunderbird, Outlook, Apple Mail) : RSA PKCS#1 v1.5,
//! AES-256-CBC, SHA-256 au moins.

use cms::cert::{CertificateChoices, IssuerAndSerialNumber};
use cms::content_info::{CmsVersion, ContentInfo};
use cms::enveloped_data::{
    EncryptedContentInfo, EnvelopedData, KeyTransRecipientInfo, RecipientIdentifier, RecipientInfo,
    RecipientInfos,
};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo, SignerInfos,
};
use der::asn1::{Null, ObjectIdentifier, OctetString, SetOfVec, UtcTime};
use der::{Any, Encode};
use lettre::Message;
use rsa::traits::PublicKeyParts;
use sha2::{Sha256, Sha384, Sha512};
use sqlx::SqlitePool;
use x509_cert::attr::Attribute;
use x509_cert::spki::AlgorithmIdentifierOwned;
use x509_cert::Certificate;
use zeroize::Zeroizing;

use crate::error::{AppError, Result};
use crate::mail::account::{self, Account};
use crate::mail::smtp::{self, OutgoingMessage};
use crate::smime::{
    digest_of, AES_CBC, ATTR_CONTENT_TYPE, ATTR_MESSAGE_DIGEST, ATTR_SIGNING_TIME,
    ATTR_SMIME_CAPABILITIES, ENVELOPED_DATA, ID_DATA, RSA_ENCRYPTION, SHA256, SHA384, SHA512,
    SIGNED_DATA,
};
use crate::smime_store::{self, Own};

/// Ce qui empêche de signer ou de chiffrer (traduit pour l'utilisateur par `From<SealError> for AppError`).
#[derive(Debug, PartialEq, Eq)]
pub enum SealError {
    /// Le certificat d'un destinataire n'a pas de clé RSA utilisable.
    UnsupportedKey,
    Failed,
}

impl From<der::Error> for SealError {
    fn from(_: der::Error) -> Self {
        SealError::Failed
    }
}

impl From<SealError> for AppError {
    fn from(e: SealError) -> Self {
        match e {
            SealError::UnsupportedKey => AppError::Invalid(msg!(
                "smime.recipient_unsupported",
                "a recipient's S/MIME certificate has no RSA key: it cannot be used to encrypt"
            )),
            SealError::Failed => AppError::Invalid(msg!(
                "smime.seal_failed",
                "could not sign or encrypt the message with S/MIME"
            )),
        }
    }
}

type Sealed<T> = std::result::Result<T, SealError>;

/// Condensat choisi selon la taille de la clé (RFC 8551 : la force du hachage suit celle de la clé) et son nom `micalg`.
fn digest_for(key: &rsa::PrivateKey) -> (ObjectIdentifier, &'static str) {
    match key.size() * 8 {
        b if b >= 4096 => (SHA512, "sha-512"),
        b if b >= 3072 => (SHA384, "sha-384"),
        _ => (SHA256, "sha-256"),
    }
}

fn hash(oid: ObjectIdentifier, data: &[u8]) -> Sealed<Vec<u8>> {
    digest_of(&oid, data).ok_or(SealError::Failed)
}

fn rsa_sign(key: &rsa::PrivateKey, oid: ObjectIdentifier, digest: &[u8]) -> Sealed<Vec<u8>> {
    use rsa::Pkcs1v15Sign;
    let scheme = match oid {
        SHA512 => Pkcs1v15Sign::new::<Sha512>(),
        SHA384 => Pkcs1v15Sign::new::<Sha384>(),
        _ => Pkcs1v15Sign::new::<Sha256>(),
    };
    key.sign(scheme, digest).map_err(|_| SealError::Failed)
}

fn alg(oid: ObjectIdentifier, parameters: Option<Any>) -> AlgorithmIdentifierOwned {
    AlgorithmIdentifierOwned { oid, parameters }
}

/// `rsaEncryption` avec ses paramètres NULL, comme l'écrivent OpenSSL et NSS.
fn rsa_alg() -> Sealed<AlgorithmIdentifierOwned> {
    Ok(alg(RSA_ENCRYPTION, Some(Any::encode_from(&Null)?)))
}

fn attribute<T: der::EncodeValue + der::Tagged>(
    oid: ObjectIdentifier,
    value: &T,
) -> Sealed<Attribute> {
    Ok(Attribute {
        oid,
        values: SetOfVec::try_from(vec![Any::encode_from(value)?])?,
    })
}

fn issuer_serial(cert: &Certificate) -> IssuerAndSerialNumber {
    IssuerAndSerialNumber {
        issuer: cert.tbs_certificate.issuer.clone(),
        serial_number: cert.tbs_certificate.serial_number.clone(),
    }
}

fn content_info(
    content_type: ObjectIdentifier,
    content: &(impl der::EncodeValue + der::Tagged),
) -> Sealed<Vec<u8>> {
    Ok(ContentInfo {
        content_type,
        content: Any::encode_from(content)?,
    }
    .to_der()?)
}

/// Signature détachée (`application/pkcs7-signature`, DER) de `content` et le `micalg` à annoncer. Attributs signés :
/// type de contenu, condensat, date de signature, et nos algorithmes de chiffrement préférés (`smimeCapabilities`) :
/// sans eux, un correspondant pourrait nous chiffrer en 3DES ou RC2, que l'on ne lit pas.
pub fn sign_detached(
    content: &[u8],
    signer: &Own,
    now: std::time::Duration,
) -> Sealed<(Vec<u8>, &'static str)> {
    let key = signer.key.as_ref().ok_or(SealError::Failed)?;
    let (digest_oid, micalg) = digest_for(key);
    let capabilities: Vec<AlgorithmIdentifierOwned> = [AES_CBC[2], AES_CBC[0]]
        .into_iter()
        .map(|oid| alg(oid, None))
        .collect();
    let signed_attrs = SetOfVec::try_from(vec![
        attribute(ATTR_CONTENT_TYPE, &ID_DATA)?,
        attribute(ATTR_SIGNING_TIME, &UtcTime::from_unix_duration(now)?)?,
        attribute(
            ATTR_MESSAGE_DIGEST,
            &OctetString::new(hash(digest_oid, content)?)?,
        )?,
        attribute(ATTR_SMIME_CAPABILITIES, &capabilities)?,
    ])?;
    // La signature porte sur les attributs encodés en SET (RFC 5652 §5.4).
    let signature = rsa_sign(key, digest_oid, &hash(digest_oid, &signed_attrs.to_der()?)?)?;

    let signer_info = SignerInfo {
        version: CmsVersion::V1,
        sid: SignerIdentifier::IssuerAndSerialNumber(issuer_serial(&signer.cert)),
        digest_alg: alg(digest_oid, None),
        signed_attrs: Some(signed_attrs),
        signature_algorithm: rsa_alg()?,
        signature: OctetString::new(signature)?,
        unsigned_attrs: None,
    };
    let certs: Vec<CertificateChoices> = std::iter::once(&signer.cert)
        .chain(&signer.chain)
        .map(|c| CertificateChoices::Certificate(c.clone()))
        .collect();
    let signed = SignedData {
        version: CmsVersion::V1,
        digest_algorithms: SetOfVec::try_from(vec![alg(digest_oid, None)])?,
        encap_content_info: EncapsulatedContentInfo {
            econtent_type: ID_DATA,
            econtent: None,
        },
        certificates: Some(CertificateSet(SetOfVec::try_from(certs)?)),
        crls: None,
        signer_infos: SignerInfos(SetOfVec::try_from(vec![signer_info])?),
    };
    Ok((content_info(SIGNED_DATA, &signed)?, micalg))
}

/// Enveloppe CMS (`application/pkcs7-mime; smime-type=enveloped-data`, DER) de `content` pour ces certificats : clé de
/// contenu AES-256 aléatoire, chiffrée pour chaque destinataire en RSA PKCS#1 v1.5.
pub fn envelope(content: &[u8], recipients: &[Certificate]) -> Sealed<Vec<u8>> {
    use cbc::cipher::{block_padding::Pkcs7, BlockModeEncrypt, KeyIvInit};
    use rand::Rng;
    let mut rng = rand::rng();
    let mut cek = Zeroizing::new([0u8; 32]);
    rng.fill_bytes(cek.as_mut());
    let mut iv = [0u8; 16];
    rng.fill_bytes(&mut iv);

    let mut infos = Vec::with_capacity(recipients.len());
    for cert in recipients {
        let spki = cert.tbs_certificate.subject_public_key_info.to_der()?;
        let key = <rsa::PublicKey as rsa::pkcs8::DecodePublicKey>::from_public_key_der(&spki)
            .map_err(|_| SealError::UnsupportedKey)?;
        let enc_key = key
            .encrypt(&mut rng, rsa::Pkcs1v15Encrypt, cek.as_ref())
            .map_err(|_| SealError::Failed)?;
        infos.push(RecipientInfo::Ktri(KeyTransRecipientInfo {
            version: CmsVersion::V0,
            rid: RecipientIdentifier::IssuerAndSerialNumber(issuer_serial(cert)),
            key_enc_alg: rsa_alg()?,
            enc_key: OctetString::new(enc_key)?,
        }));
    }
    let ciphertext = cbc::Encryptor::<aes::Aes256>::new_from_slices(cek.as_ref(), &iv)
        .map_err(|_| SealError::Failed)?
        .encrypt_padded_vec::<Pkcs7>(content);
    let enveloped = EnvelopedData {
        version: CmsVersion::V0,
        originator_info: None,
        recip_infos: RecipientInfos(SetOfVec::try_from(infos)?),
        encrypted_content: EncryptedContentInfo {
            content_type: ID_DATA,
            content_enc_alg: alg(
                AES_CBC[2],
                Some(Any::encode_from(&OctetString::new(iv.to_vec())?)?),
            ),
            encrypted_content: Some(OctetString::new(ciphertext)?),
        },
        unprotected_attrs: None,
    };
    content_info(ENVELOPED_DATA, &enveloped)
}

/// Construit le message signé et/ou chiffré en S/MIME demandé par `out`. `password` : mot de passe de notre clé saisi à
/// l'instant (sinon celui que l'application a retenu), pour une clé gardée chiffrée.
pub async fn prepare(
    pool: &SqlitePool,
    account: &Account,
    out: &OutgoingMessage,
    password: Option<&str>,
) -> Result<Message> {
    let from = account::sender(account, out.from_email.as_deref())?
        .email
        .to_string()
        .to_lowercase();
    let typed = password.filter(|p| !p.is_empty());
    let own = smime_store::own_cert(pool, &from, out.sign, typed)
        .await?
        .ok_or_else(|| {
            AppError::Invalid(msg!(
                "smime.no_own_cert",
                "no valid S/MIME certificate with its private key for {address}: import one in Settings",
                address = from
            ))
        })?;
    if out.sign && own.key.is_none() {
        return Err(AppError::Invalid(msg!(
            "smime.password_required",
            "the S/MIME key is locked: its password is missing or wrong"
        )));
    }
    let mut recipients = Vec::new();
    if out.encrypt {
        for email in smtp::seal_recipients(out, &from)? {
            let cert = smime_store::recipient_cert(pool, &email)
                .await?
                .ok_or_else(|| {
                    AppError::Invalid(msg!(
                        "smime.no_recipient_cert",
                        "no valid S/MIME certificate for {address}: it is learned from a signed message they sent",
                        address = email
                    ))
                })?;
            recipients.push(cert);
        }
        // Notre propre certificat : on relit ce qu'on a envoyé.
        recipients.push(own.cert.clone());
    }
    // Hors de l'exécuteur : avec de grosses pièces jointes, condensat, chiffrement et base64 portent sur des dizaines de Mo.
    let (account, out) = (account.clone(), out.clone());
    tokio::task::spawn_blocking(move || {
        smtp::build_smime(&account, &out, out.sign.then_some(&own), &recipients)
    })
    .await
    .map_err(crate::smime::interrupted)?
}

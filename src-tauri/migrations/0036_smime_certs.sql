-- Certificats S/MIME à nous (importés d'un fichier PKCS#12) : la partie publique est ici, la clé privée n'y est jamais :
-- elle vit dans le trousseau du système (`mail::secrets`, service « smime »), `has_secret` en garde la trace.
CREATE TABLE smime_certs (
    fingerprint TEXT PRIMARY KEY,              -- SHA-256 du certificat (DER), majuscules, sans séparateurs
    der         BLOB NOT NULL,                 -- certificat de signature/chiffrement
    chain       TEXT NOT NULL DEFAULT '[]',    -- JSON : certificats intermédiaires (DER en base64), pour les joindre aux signatures
    subject     TEXT NOT NULL,
    emails      TEXT NOT NULL DEFAULT '[]',    -- JSON : adresses du certificat, en minuscules
    has_secret  INTEGER NOT NULL DEFAULT 0,
    protected   INTEGER NOT NULL DEFAULT 0,    -- la clé du trousseau est chiffrée par le mot de passe du fichier (demandé à l'usage)
    not_before  INTEGER NOT NULL,
    not_after   INTEGER NOT NULL,
    added_at    INTEGER NOT NULL
);

-- Services de dépôt des grosses pièces jointes, envoyées par lien (#10) : Nextcloud, TransferNow, Smash,
-- Filemail, OneDrive, Google Drive. Le secret (mot de passe d'application, clé d'API, jetons OAuth) est dans
-- le trousseau du système, jamais ici.
CREATE TABLE share_services (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    label       TEXT NOT NULL,
    url         TEXT,
    username    TEXT,
    region      TEXT,
    expiry_days INTEGER NOT NULL DEFAULT 14,
    created_at  INTEGER NOT NULL
);

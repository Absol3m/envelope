-- Comptes de synchronisation des contacts (#14, C2) et, ensuite, de l'agenda (A3) : un serveur CardDAV/CalDAV, Google,
-- JMAP ou Microsoft Graph. Les secrets sont dans le trousseau du système (jamais ici).
CREATE TABLE sync_accounts (
    id               TEXT    PRIMARY KEY,
    -- 'dav' (CardDAV/CalDAV, mot de passe), 'google' (CardDAV de Google, OAuth), 'jmap', 'graph'.
    kind             TEXT    NOT NULL,
    -- Libellé montré (adresse du compte, serveur).
    label            TEXT    NOT NULL,
    -- Adresse de départ : serveur DAV (contexte trouvé par la découverte), ressource de session JMAP.
    url              TEXT,
    username         TEXT,
    -- Compte de courrier dont les identifiants sont repris (JMAP, même mot de passe) ; NULL : secret propre.
    mail_account_id  TEXT    REFERENCES accounts(id) ON DELETE CASCADE,
    last_sync_at     TEXT,
    -- Dernière erreur, codée (`AppError::to_wire`).
    sync_error       TEXT,
    created_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- Carnet distant : le compte qui le synchronise (NULL : carnet sur cet appareil). `remote_url` (0044) en est l'adresse
-- (collection CardDAV, identifiant JMAP ou Graph), `sync_token` le jeton de la dernière synchro.
ALTER TABLE address_books ADD COLUMN sync_account_id TEXT REFERENCES sync_accounts(id) ON DELETE CASCADE;

-- Fiches supprimées sur cet appareil, pas encore sur le serveur.
CREATE TABLE card_tombstones (
    book_id  INTEGER NOT NULL REFERENCES address_books(id) ON DELETE CASCADE,
    href     TEXT    NOT NULL,
    etag     TEXT,
    PRIMARY KEY (book_id, href)
) WITHOUT ROWID;

-- Synchro : fiche retrouvée par son adresse sur le serveur ; fiches à envoyer.
CREATE INDEX cards_book_href ON cards(book_id, href) WHERE href IS NOT NULL;
CREATE INDEX cards_dirty ON cards(book_id) WHERE dirty = 1;

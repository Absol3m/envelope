-- no-transaction
-- Comptes Gmail et Microsoft par l'API du fournisseur (#12) : `protocol` accepte `gmail` (API Gmail) et `graph`
-- (Microsoft Graph). La contrainte CHECK posée par 0041 ne se modifie pas en place : table reconstruite selon la
-- procédure de SQLite (https://www.sqlite.org/lang_altertable.html#otheralter), clés étrangères coupées le temps de la
-- copie (sinon supprimer l'ancienne table effacerait en cascade tout ce qui dépend des comptes). D'où `no-transaction` :
-- `PRAGMA foreign_keys` est sans effet dans une transaction, qui est ouverte ici à la main.
PRAGMA foreign_keys = OFF;

BEGIN;

CREATE TABLE accounts_new (
    id            TEXT PRIMARY KEY,                -- UUID v4
    email         TEXT NOT NULL UNIQUE,
    display_name  TEXT,
    provider      TEXT NOT NULL DEFAULT 'imap',    -- imap | gmail | outlook | ...
    auth_kind     TEXT NOT NULL DEFAULT 'password' CHECK (auth_kind IN ('password','oauth2')),
    username      TEXT NOT NULL,
    imap_host     TEXT NOT NULL,
    imap_port     INTEGER NOT NULL DEFAULT 993,
    imap_security TEXT NOT NULL DEFAULT 'tls' CHECK (imap_security IN ('tls','starttls','none')),
    smtp_host     TEXT NOT NULL,
    smtp_port     INTEGER NOT NULL DEFAULT 465,
    smtp_security TEXT NOT NULL DEFAULT 'tls' CHECK (smtp_security IN ('tls','starttls','none')),
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    last_sync_at  TEXT,
    sync_status   TEXT NOT NULL DEFAULT 'idle',
    sync_error    TEXT,
    signature     TEXT NOT NULL DEFAULT '',
    copy_sent     INTEGER NOT NULL DEFAULT 1,
    protocol      TEXT NOT NULL DEFAULT 'imap' CHECK (protocol IN ('imap','jmap','gmail','graph')),
    jmap_url      TEXT,
    jmap_bearer   INTEGER NOT NULL DEFAULT 0
);

INSERT INTO accounts_new (id, email, display_name, provider, auth_kind, username, imap_host, imap_port, imap_security,
                          smtp_host, smtp_port, smtp_security, created_at, last_sync_at, sync_status, sync_error,
                          signature, copy_sent, protocol, jmap_url, jmap_bearer)
SELECT id, email, display_name, provider, auth_kind, username, imap_host, imap_port, imap_security,
       smtp_host, smtp_port, smtp_security, created_at, last_sync_at, sync_status, sync_error,
       signature, copy_sent, protocol, jmap_url, jmap_bearer
FROM accounts;

DROP TABLE accounts;
ALTER TABLE accounts_new RENAME TO accounts;

-- Déclencheurs partis avec l'ancienne table (0028) : recréés à l'identique.
CREATE TRIGGER accounts_provider_ins BEFORE INSERT ON accounts
WHEN NEW.provider NOT IN ('gmail','outlook','icloud','yahoo','fastmail','infomaniak','ovh','gandi','local','imap')
BEGIN SELECT RAISE(ABORT, 'accounts.provider: unknown value'); END;
CREATE TRIGGER accounts_provider_upd BEFORE UPDATE OF provider ON accounts
WHEN NEW.provider NOT IN ('gmail','outlook','icloud','yahoo','fastmail','infomaniak','ovh','gandi','local','imap')
BEGIN SELECT RAISE(ABORT, 'accounts.provider: unknown value'); END;
CREATE TRIGGER accounts_sync_status_ins BEFORE INSERT ON accounts
WHEN NEW.sync_status NOT IN ('idle','syncing','error')
BEGIN SELECT RAISE(ABORT, 'accounts.sync_status: unknown value'); END;
CREATE TRIGGER accounts_sync_status_upd BEFORE UPDATE OF sync_status ON accounts
WHEN NEW.sync_status NOT IN ('idle','syncing','error')
BEGIN SELECT RAISE(ABORT, 'accounts.sync_status: unknown value'); END;

-- Historique rapatrié par pages désignées par le serveur (API Gmail : `pageToken`) plutôt que par position.
ALTER TABLE folders ADD COLUMN backfill_token TEXT;
-- Microsoft Graph suit les changements dossier par dossier : lien `@odata.nextLink` (parcours en cours) ou
-- `@odata.deltaLink` (parcours fini : la prochaine lecture ne rend que les changements).
ALTER TABLE folders ADD COLUMN delta_link TEXT;

COMMIT;

PRAGMA foreign_keys = ON;

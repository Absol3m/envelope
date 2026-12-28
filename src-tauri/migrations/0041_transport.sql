-- Interface de transport commune (#12) : un compte parle IMAP/SMTP ou JMAP (RFC 8620/8621).
-- `protocol` : fermé par CHECK (colonne neuve, la contrainte s'ajoute sans reconstruire la table).
-- `jmap_url` : adresse de la ressource de session JMAP ; `jmap_bearer` : jeton d'API présenté en `Bearer` (Fastmail)
-- plutôt qu'en `Basic` avec l'identifiant (Stalwart, Cyrus…).
ALTER TABLE accounts ADD COLUMN protocol TEXT NOT NULL DEFAULT 'imap' CHECK (protocol IN ('imap','jmap'));
ALTER TABLE accounts ADD COLUMN jmap_url TEXT;
ALTER TABLE accounts ADD COLUMN jmap_bearer INTEGER NOT NULL DEFAULT 0;

-- Identifiants JMAP : boîte (`Mailbox.id`) et message (`Email.id`). Un message JMAP peut être dans plusieurs boîtes :
-- une ligne par boîte, comme un message Gmail à plusieurs libellés en IMAP, toutes avec le même `remote_id`. Leur `uid`
-- est un numéro local positif (les requêtes qui distinguent serveur et ligne provisoire restent valables).
ALTER TABLE folders ADD COLUMN remote_id TEXT;
ALTER TABLE messages ADD COLUMN remote_id TEXT;
CREATE INDEX idx_messages_remote ON messages(account_id, remote_id) WHERE remote_id IS NOT NULL;
ALTER TABLE draft_versions ADD COLUMN remote_id TEXT;

-- État JMAP d'un compte par type d'objet (`Mailbox`, `Email`) : point de départ de `*/changes`.
CREATE TABLE jmap_state (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('Mailbox','Email')),
    state      TEXT NOT NULL,
    PRIMARY KEY (account_id, kind)
);

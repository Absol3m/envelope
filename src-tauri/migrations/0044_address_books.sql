-- Carnet de contacts (#14) : fiches vCard complètes, rangées dans des carnets (local ici ; CardDAV, JMAP ou Graph
-- ensuite). La vCard est la source de vérité (`cards.vcard`, propriétés inconnues comprises) ; les autres colonnes et
-- tables en sont un index, recalculé à chaque écriture.
CREATE TABLE address_books (
    id          INTEGER PRIMARY KEY,
    -- NULL : carnet local (sur cet appareil).
    account_id  TEXT    REFERENCES accounts(id) ON DELETE CASCADE,
    -- NULL : nom par défaut, traduit par l'interface.
    name        TEXT,
    -- Carnet distant (synchro, C2).
    remote_url  TEXT,
    sync_token  TEXT,
    read_only   INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- Le carnet local par défaut.
INSERT INTO address_books (id, name) VALUES (1, NULL);

CREATE TABLE cards (
    id            INTEGER PRIMARY KEY,
    book_id       INTEGER NOT NULL REFERENCES address_books(id) ON DELETE CASCADE,
    uid           TEXT    NOT NULL,
    is_group      INTEGER NOT NULL DEFAULT 0,
    display_name  TEXT    NOT NULL,
    org           TEXT,
    vcard         TEXT    NOT NULL,
    -- Photo de la vCard, décodée : servie à l'interface sans relire ni analyser la vCard.
    photo_type    TEXT,
    photo         BLOB,
    -- Ressource distante et état de synchro (C2).
    href          TEXT,
    etag          TEXT,
    dirty         INTEGER NOT NULL DEFAULT 0,
    updated_at    TEXT    NOT NULL,
    UNIQUE (book_id, uid)
);

-- Adresses d'une fiche, en minuscules (autocomplétion, fiche de l'expéditeur, doublons).
CREATE TABLE card_emails (
    card_id  INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    pos      INTEGER NOT NULL,
    email    TEXT    NOT NULL,
    PRIMARY KEY (card_id, pos)
) WITHOUT ROWID;
CREATE INDEX card_emails_email ON card_emails (email);

-- Membres d'un groupe (UID des fiches, tels que la vCard du groupe les nomme : un membre absent du carnet reste
-- dans la vCard sans être montré).
CREATE TABLE card_members (
    group_id    INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    member_uid  TEXT    NOT NULL,
    PRIMARY KEY (group_id, member_uid)
) WITHOUT ROWID;
CREATE INDEX card_members_uid ON card_members (member_uid);

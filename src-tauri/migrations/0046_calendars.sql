-- Agenda (#14, A1) : agendas et événements iCalendar. Comme pour les contacts, l'iCalendar est la source de vérité
-- (`events.ics` : un objet par UID, avec ses exceptions de répétition, ses alarmes et ses fuseaux, propriétés
-- inconnues comprises) ; les autres colonnes en sont un index, recalculé à chaque écriture.
CREATE TABLE calendars (
    id               INTEGER PRIMARY KEY,
    -- Compte qui le synchronise (A3) ; NULL : agenda sur cet appareil.
    sync_account_id  TEXT    REFERENCES sync_accounts(id) ON DELETE CASCADE,
    -- NULL : nom par défaut, traduit par l'interface.
    name             TEXT,
    color            TEXT    NOT NULL DEFAULT '#3b82f6',
    -- Montré dans les vues.
    visible          INTEGER NOT NULL DEFAULT 1,
    remote_url       TEXT,
    sync_token       TEXT,
    read_only        INTEGER NOT NULL DEFAULT 0,
    created_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- L'agenda local par défaut.
INSERT INTO calendars (id, name) VALUES (1, NULL);

CREATE TABLE events (
    id           INTEGER PRIMARY KEY,
    calendar_id  INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
    uid          TEXT    NOT NULL,
    ics          TEXT    NOT NULL,
    summary      TEXT    NOT NULL DEFAULT '',
    location     TEXT,
    -- Bornes de toutes les occurrences, en secondes UTC (heure murale lue comme UTC) : les vues ne relisent que les
    -- événements qui peuvent tomber dans leur période. `last_end` NULL : répétition sans fin.
    first_start  INTEGER,
    last_end     INTEGER,
    recurring    INTEGER NOT NULL DEFAULT 0,
    -- Ressource distante et état de synchro (A3).
    href         TEXT,
    etag         TEXT,
    dirty        INTEGER NOT NULL DEFAULT 0,
    updated_at   TEXT    NOT NULL,
    UNIQUE (calendar_id, uid)
);
-- Vues proches d'aujourd'hui : la fin borne bien mieux que le début (tous les événements passés ont commencé avant).
CREATE INDEX events_end ON events (last_end);
CREATE INDEX events_href ON events (calendar_id, href) WHERE href IS NOT NULL;
CREATE INDEX events_dirty ON events (calendar_id) WHERE dirty = 1;

-- Événements supprimés sur cet appareil, pas encore sur le serveur (A3).
CREATE TABLE event_tombstones (
    calendar_id  INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
    href         TEXT    NOT NULL,
    etag         TEXT,
    PRIMARY KEY (calendar_id, href)
) WITHOUT ROWID;

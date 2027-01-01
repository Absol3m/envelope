-- Recherche dans l'agenda (#14, A4) : titre, lieu, notes et participants, indexés comme les messages (préfixes,
-- accents ignorés). Les notes et les participants sont lus dans l'iCalendar par l'application : les événements déjà
-- là sont indexés ici par leur titre et leur lieu, puis complétés au démarrage suivant (index version 4, recalculé en
-- entier : `events_au` ne réécrit que ceux qui ont des notes ou des participants).
ALTER TABLE events ADD COLUMN description TEXT;
ALTER TABLE events ADD COLUMN people TEXT NOT NULL DEFAULT '';

CREATE VIRTUAL TABLE events_fts USING fts5(
    summary, location, description, people,
    content='', contentless_delete=1,
    tokenize='unicode61 remove_diacritics 2'
);
INSERT INTO events_fts (rowid, summary, location, description, people)
    SELECT id, summary, COALESCE(location, ''), '', '' FROM events;
CREATE TRIGGER events_ai AFTER INSERT ON events BEGIN
    INSERT INTO events_fts (rowid, summary, location, description, people)
    VALUES (new.id, new.summary, COALESCE(new.location, ''), COALESCE(new.description, ''), new.people);
END;
CREATE TRIGGER events_ad AFTER DELETE ON events BEGIN
    DELETE FROM events_fts WHERE rowid = old.id;
END;
-- Seul un texte indexé qui change touche l'index (une synchro qui réécrit le même événement ne le réécrit pas).
CREATE TRIGGER events_au AFTER UPDATE OF summary, location, description, people ON events
WHEN old.summary IS NOT new.summary OR old.location IS NOT new.location OR old.description IS NOT new.description
  OR old.people IS NOT new.people BEGIN
    DELETE FROM events_fts WHERE rowid = old.id;
    INSERT INTO events_fts (rowid, summary, location, description, people)
    VALUES (new.id, new.summary, COALESCE(new.location, ''), COALESCE(new.description, ''), new.people);
END;

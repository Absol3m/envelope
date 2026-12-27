-- Conversation épinglée (en tête de la liste) : réglage local, IMAP n'a pas d'équivalent.
ALTER TABLE threads ADD COLUMN is_pinned INTEGER NOT NULL DEFAULT 0;

-- Réponses envoyées aux invitations (iMIP, RFC 6047) : par compte et par événement (`UID` iCalendar, `RECURRENCE-ID`
-- vide pour l'événement entier). `sequence` : version de l'invitation à laquelle on a répondu (une invitation modifiée,
-- de séquence supérieure, redemande une réponse).
CREATE TABLE invite_replies (
    account_id    TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    uid           TEXT NOT NULL,
    recurrence_id TEXT NOT NULL DEFAULT '',
    sequence      INTEGER NOT NULL DEFAULT 0,
    partstat      TEXT NOT NULL CHECK (partstat IN ('accepted','tentative','declined')),
    replied_at    INTEGER NOT NULL,
    PRIMARY KEY (account_id, uid, recurrence_id)
);

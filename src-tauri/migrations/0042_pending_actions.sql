-- File des actions faites hors ligne (#13) : serveur injoignable, l'action (lu, suivi, déplacer, copier, supprimer)
-- est appliquée en base tout de suite et gardée ici, rejouée dans l'ordre au début de la synchro suivante.
-- `step` : ce qu'il faut demander au serveur (JSON, `mail::pending::Step`), dossiers et messages résolus à l'action.
CREATE TABLE pending_actions (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  TEXT    NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    step        TEXT    NOT NULL,
    refusals    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    created_at  INTEGER NOT NULL
);
CREATE INDEX idx_pending_actions_account ON pending_actions(account_id, id);

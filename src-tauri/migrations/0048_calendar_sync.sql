-- Synchro des agendas (#14, A3). Un compte de synchro sert les carnets, les agendas ou les deux : l'utilisateur
-- choisit (un serveur qui n'offre pas l'un des deux n'est pas une erreur). Les comptes existants gardent leurs
-- carnets et gagnent leurs agendas.
ALTER TABLE sync_accounts ADD COLUMN contacts INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sync_accounts ADD COLUMN calendars INTEGER NOT NULL DEFAULT 1;
-- Adresse de départ CalDAV quand elle diffère de celle des carnets (iCloud, Fastmail : autre hôte) ; NULL : `url`.
ALTER TABLE sync_accounts ADD COLUMN calendar_url TEXT;
-- Adresses de l'utilisateur sur ce serveur d'agenda (CalDAV `calendar-user-address-set`, JMAP, Graph), en JSON :
-- l'organisateur d'un événement créé dans ses agendas, et « nous » parmi les participants.
ALTER TABLE sync_accounts ADD COLUMN addresses TEXT;

-- Le serveur envoie lui-même invitations et réponses (CalDAV RFC 6638 `calendar-auto-schedule`, Google, JMAP,
-- Graph) : l'application n'en envoie pas par courrier pour les événements de cet agenda.
ALTER TABLE calendars ADD COLUMN server_schedules INTEGER NOT NULL DEFAULT 0;


-- Messages dont l'invitation jointe a été reportée dans l'agenda dès la synchro du courrier (et plus seulement à
-- la lecture) : chacun n'est examiné qu'une fois.
CREATE TABLE invites_filed (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);
-- Messages récents d'un compte (invitations à ranger).
CREATE INDEX idx_messages_account_date ON messages(account_id, date);

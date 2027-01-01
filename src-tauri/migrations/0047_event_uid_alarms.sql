-- Agenda (#14, A2) : recherche d'un événement par UID seul (invitations reçues, réponses) et présélection des
-- événements à rappels (boucle des rappels). `has_alarms` est rempli par la réindexation (version d'index 3).
CREATE INDEX events_uid ON events (uid);
ALTER TABLE events ADD COLUMN has_alarms INTEGER NOT NULL DEFAULT 0;
CREATE INDEX events_alarms ON events (first_start) WHERE has_alarms = 1;

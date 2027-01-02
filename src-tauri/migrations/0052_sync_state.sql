-- État de synchro gardé par compte, commun à JMAP (`Email/changes`) et à l'API Gmail (`historyId`) : la table n'est
-- plus propre à JMAP.
ALTER TABLE jmap_state RENAME TO sync_state;

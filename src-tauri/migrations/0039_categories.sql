-- Boîte intelligente : catégorie du message (`envelope_core::category`) ; celle de la conversation est celle de son
-- dernier message (tenue par `refresh_threads`).
ALTER TABLE messages ADD COLUMN category TEXT NOT NULL DEFAULT 'priority';
ALTER TABLE threads ADD COLUMN category TEXT NOT NULL DEFAULT 'priority';

-- BACKFILL-BEGIN
-- Messages déjà en base : seuls l'expéditeur et le désabonnement sont connus (List-Id, Precedence et Auto-Submitted
-- ne sont lus qu'à l'arrivée). Fragments : `MACHINE_SENDERS` (vérifié par un test). Seules les lignes qui changent
-- sont écrites.
UPDATE messages SET category = CASE
        WHEN (SELECT instr(l, 'noreply') > 0 OR instr(l, 'no-reply') > 0 OR instr(l, 'no_reply') > 0 OR instr(l, 'donotreply') > 0 OR instr(l, 'do-not-reply') > 0 OR instr(l, 'do_not_reply') > 0 OR instr(l, 'ne-pas-repondre') > 0 OR instr(l, 'nepasrepondre') > 0 OR instr(l, 'ne_pas_repondre') > 0 OR instr(l, 'notification') > 0 OR instr(l, 'notify') > 0 OR instr(l, 'alert') > 0 OR instr(l, 'mailer-daemon') > 0 OR instr(l, 'postmaster') > 0 OR instr(l, 'bounce') > 0 FROM (SELECT lower(substr(from_addr, 1, instr(from_addr || '@', '@') - 1)) AS l)) THEN 'notifications'
        ELSE 'newsletters'
    END
WHERE unsub_url IS NOT NULL OR unsub_mailto IS NOT NULL
   OR (SELECT instr(l, 'noreply') > 0 OR instr(l, 'no-reply') > 0 OR instr(l, 'no_reply') > 0 OR instr(l, 'donotreply') > 0 OR instr(l, 'do-not-reply') > 0 OR instr(l, 'do_not_reply') > 0 OR instr(l, 'ne-pas-repondre') > 0 OR instr(l, 'nepasrepondre') > 0 OR instr(l, 'ne_pas_repondre') > 0 OR instr(l, 'notification') > 0 OR instr(l, 'notify') > 0 OR instr(l, 'alert') > 0 OR instr(l, 'mailer-daemon') > 0 OR instr(l, 'postmaster') > 0 OR instr(l, 'bounce') > 0 FROM (SELECT lower(substr(from_addr, 1, instr(from_addr || '@', '@') - 1)) AS l));

UPDATE threads SET category = (SELECT category FROM messages WHERE thread_id = threads.id ORDER BY date DESC, id DESC LIMIT 1)
WHERE id IN (SELECT thread_id FROM messages WHERE category <> 'priority');
-- BACKFILL-END

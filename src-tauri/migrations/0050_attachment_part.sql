-- Partie MIME de chaque pièce jointe (numéro mail-parser, stable pour un même message brut) : son contenu est extrait
-- du brut par ce numéro, sans dépendre de la liste où l'analyse la range. NULL pour les lignes plus anciennes :
-- extraites par leur rang dans `attachments()` (RFC 8621), la liste avec laquelle elles ont été créées.
ALTER TABLE attachments ADD COLUMN part INTEGER;

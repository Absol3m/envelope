-- Envois programmés : `pgpSign` / `pgpEncrypt` deviennent `sign` / `encrypt` (OpenPGP ou S/MIME, voir `technology`,
-- OpenPGP par défaut : ces messages ont tous été préparés en OpenPGP).
UPDATE scheduled
SET message = json_set(
    json_remove(message, '$.pgpSign', '$.pgpEncrypt'),
    '$.sign', CASE WHEN json_extract(message, '$.pgpSign') THEN json('true') ELSE json('false') END,
    '$.encrypt', CASE WHEN json_extract(message, '$.pgpEncrypt') THEN json('true') ELSE json('false') END
)
WHERE json_valid(message)
  AND (json_type(message, '$.pgpSign') IS NOT NULL OR json_type(message, '$.pgpEncrypt') IS NOT NULL);

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DetailMessage, SmimeInspection, SmimeState } from "@/lib/api";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { PassphraseForm, Row } from "./PgpStatus";

/** Lecture S/MIME d'un message ouvert : le moteur reconnaît la forme (`smime_inspect` rend `null` sinon), une seule fois ;
 *  `unlock` la relance avec le mot de passe du certificat. */
export function useSmime(m: DetailMessage, enabled: boolean) {
  const backend = useMail((s) => s.backend);
  const [result, setResult] = useState<SmimeInspection | null>(null);
  const [busy, setBusy] = useState(false);
  const [tried, setTried] = useState(false);
  const asked = useRef(0); // jeton : une réponse tardive d'une demande plus ancienne est ignorée
  const loaded = useRef(false);
  const run = useCallback(async (passphrase?: string) => {
    const ticket = ++asked.current;
    setBusy(true);
    if (passphrase) setTried(true);
    try {
      const r = await backend.smimeInspect(m.id, passphrase);
      if (ticket === asked.current) setResult(r);
    } catch { if (ticket === asked.current) setResult(null); } finally { if (ticket === asked.current) setBusy(false); }
  }, [backend, m.id]);
  useEffect(() => {
    if (!enabled || loaded.current || m.oversize) return;
    loaded.current = true;
    void run();
  }, [enabled, m.oversize, run]);
  // Contenu déchiffré (ou d'une signature opaque) : remplace le corps stocké pour l'affichage.
  const shown = useMemo(
    () => (result && (result.bodyText !== null || result.bodyHtml !== null) ? { ...m, bodyText: result.bodyText, bodyHtml: result.bodyHtml } : m),
    [m, result],
  );
  return { result, busy, tried, unlock: run, shown };
}

const KEYS: Record<SmimeState, { key: string; tone: "success" | "danger" | "neutral" }> = {
  valid: { key: "valid", tone: "success" },
  invalid: { key: "invalid", tone: "danger" },
  untrusted: { key: "untrusted", tone: "danger" },
  address_mismatch: { key: "addressMismatch", tone: "danger" },
  no_address: { key: "noAddress", tone: "neutral" },
  time_mismatch: { key: "timeMismatch", tone: "neutral" },
  unsupported: { key: "unsupported", tone: "neutral" },
};

/** Bandeau S/MIME d'un message : état du déchiffrement, verdict de signature. */
export function SmimeBanner({ smime }: { smime: ReturnType<typeof useSmime> }) {
  const { result, busy, tried, unlock } = smime;
  if (!result) return null;
  const sig = result.signature;
  const verdict = sig ? KEYS[sig.state] : null;
  return (
    <>
      {result.encrypted && result.error === "passphrase" && (
        <Row tone="locked"><PassphraseForm busy={busy} wrong={tried} onSubmit={(p) => void unlock(p)} /></Row>
      )}
      {result.encrypted && result.error === "no_key" && <Row tone="neutral">{tr("reader:smime.noKey")}</Row>}
      {result.encrypted && result.error === "failed" && <Row tone="danger">{tr("reader:smime.failed")}</Row>}
      {result.encrypted && !result.error && <Row tone="info">{tr("reader:smime.decrypted")}</Row>}
      {verdict && <Row tone={verdict.tone}>{tr(`reader:smime.${verdict.key}`, { signer: sig?.signer ?? "" })}</Row>}
    </>
  );
}

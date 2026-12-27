import { KeyRound, TriangleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Backend } from "@/lib/api";
import type { Draft } from "@/lib/compose";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { cn, sameAddr } from "@/lib/utils";
import { inputCls } from "./ui/primitives";

/** Adresse d'expéditeur du brouillon : l'alias choisi, sinon celle du compte. */
const senderAddress = (d: Draft, accounts: { id: string; email: string }[]) => d.fromEmail ?? accounts.find((a) => a.id === d.accountId)?.email ?? "";

/** Clés de l'expéditeur dans chaque technologie (relues quand l'expéditeur change), et destinataires sans clé (ou
 *  certificat) dans celle du brouillon (relus quand les destinataires ou la technologie changent). */
function useSealProblems(draft: Draft, backend: Backend, sender: string, active: boolean) {
  const [own, setOwn] = useState<{ pgp: boolean; smime: boolean } | null>(null);
  const [missing, setMissing] = useState<string[]>([]);
  const recipients = [...new Set([...draft.to, ...draft.cc, ...draft.bcc].map((r) => r.address.toLowerCase()))];
  const recipientsKey = JSON.stringify(recipients);
  const encrypt = active && !!draft.pgpEncrypt;
  const smime = !!draft.smime;

  useEffect(() => {
    if (!active) return;
    let live = true;
    const now = Date.now() / 1000;
    void Promise.all([
      backend.pgpListSigningKeys().then((l) => l.some((k) => k.accountId === draft.accountId && sameAddr(k.email, sender)), () => false),
      backend.smimeListCerts().then((l) => l.some((c) => c.hasSecret && c.notAfter > now && c.emails.some((e) => sameAddr(e, sender))), () => false),
    ]).then(([pgp, smime]) => live && setOwn({ pgp, smime }));
    return () => { live = false; };
  }, [backend, active, draft.accountId, sender]);

  useEffect(() => {
    if (!encrypt) { setMissing([]); return; }
    let live = true;
    const lookup = (a: string) => (smime ? backend.smimeRecipientCert(a) : backend.pgpRecipientKey(a));
    void Promise.all(recipients.map((a) => lookup(a).then((fp) => (fp ? null : a), () => a))).then((r) => live && setMissing(r.filter((a): a is string => a !== null)));
    return () => { live = false; };
    // `recipientsKey` résume `recipients`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [backend, encrypt, smime, recipientsKey]);
  return { own, missing };
}

/** Avertissements du composer quand on signe ou chiffre : technologie (OpenPGP ou S/MIME), clés manquantes, champ de la
 *  phrase secrète ou du mot de passe ; rien tant qu'on ne signe ni ne chiffre. */
export function SealNotice({ draft, update }: { draft: Draft; update: (patch: Partial<Draft>) => void }) {
  const { backend, accounts } = useMail(useShallow((s) => ({ backend: s.backend, accounts: s.accounts })));
  const active = !!(draft.pgpSign || draft.pgpEncrypt);
  const email = senderAddress(draft, accounts);
  const { own, missing } = useSealProblems(draft, backend, email, active);
  // Technologie non choisie : celle pour laquelle l'expéditeur a une clé (OpenPGP si les deux, comme Thunderbird).
  useEffect(() => {
    if (active && own && draft.smime === undefined) update({ smime: !own.pgp && own.smime });
  }, [active, own, draft.smime, update]);
  if (!active) return null;
  const smime = !!draft.smime;
  const warnings = [
    own && !(smime ? own.smime : own.pgp) && tr(smime ? "composer:smime.noOwnCert" : "composer:pgp.noOwnKey", { email }),
    draft.pgpEncrypt && missing.length > 0 && tr(smime ? "composer:smime.missing" : "composer:pgp.missing", { count: missing.length, list: missing.join(", ") }),
  ].filter((w): w is string => !!w);
  const secret = tr(smime ? "composer:smime.password" : "composer:pgp.passphrase");
  return (
    <div className="flex shrink-0 flex-col gap-1.5 border-t border-border px-4 py-2 text-[12.5px]">
      <label className="flex items-center gap-2">
        <span className="shrink-0 text-muted">{tr("composer:seal.technology")}</span>
        <select aria-label={tr("composer:seal.technology")} value={smime ? "smime" : "pgp"} onChange={(e) => update({ smime: e.target.value === "smime", pgpAskPassphrase: false, pgpPassphrase: undefined })} className={cn(inputCls, "h-7 w-auto px-2 text-[12.5px]")}>
          <option value="pgp">OpenPGP</option>
          <option value="smime">S/MIME</option>
        </select>
      </label>
      {warnings.map((w) => (
        <p key={w} role="alert" className="flex items-start gap-1.5 text-danger"><TriangleAlert size={13} className="mt-0.5 shrink-0" />{w}</p>
      ))}
      {draft.pgpSign && draft.pgpAskPassphrase && (
        <label className="flex items-center gap-2">
          <KeyRound size={13} className="shrink-0 text-muted" />
          <span className="shrink-0 text-muted">{secret}</span>
          <input type="password" autoFocus autoComplete="off" aria-label={secret} value={draft.pgpPassphrase ?? ""} onChange={(e) => update({ pgpPassphrase: e.target.value })} className={cn(inputCls, "h-7 min-w-0 flex-1 px-2 text-[12.5px]")} />
        </label>
      )}
    </div>
  );
}

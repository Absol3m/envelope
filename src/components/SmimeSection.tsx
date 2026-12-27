import { FileKey, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { SmimeCertInfo } from "@/lib/api";
import { formatDay } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { errText } from "@/lib/utils";
import { btnGhost, btnPrimary, inputCls, Section } from "./ui/primitives";

const day = (secs: number) => formatDay(new Date(secs * 1000));

/** Certificats S/MIME : import d'un fichier PKCS#12 (le mot de passe part avec la commande, jamais gardé), liste, suppression. */
export function SmimeSection() {
  const { backend, toast } = useMail(useShallow((s) => ({ backend: s.backend, toast: s.toast })));
  const [certs, setCerts] = useState<SmimeCertInfo[]>([]);
  const [password, setPassword] = useState("");
  const [protect, setProtect] = useState(true);
  const [busy, setBusy] = useState(false);
  const reload = useCallback(() => backend.smimeListCerts().then(setCerts, () => setCerts([])), [backend]);
  useEffect(() => { void reload(); }, [reload]);

  const fail = (key: string, e: unknown) => toast({ message: tr(key, { error: errText(e) }), tone: "error", duration: 6000 });
  const pick = async () => {
    setBusy(true);
    try {
      const c = await backend.smimeImportPick(password, protect);
      if (c) {
        const name = c.emails[0] ?? c.subject;
        const message = tr("settings:smime.imported", { name });
        toast(c.incompleteChain
          ? { message: `${message} ${tr("settings:smime.incompleteChain")}`, tone: "error", duration: 10000 }
          : { message });
      }
      void reload();
    } catch (e) { fail("settings:smime.importFailed", e); } finally { setPassword(""); setBusy(false); }
  };
  const remove = async (c: SmimeCertInfo) => {
    if (!(await backend.confirm(tr("settings:smime.deleteConfirm"), tr("settings:smime.delete")))) return;
    try { await backend.smimeDeleteCert(c.fingerprint); toast({ message: tr("settings:smime.deleted") }); void reload(); }
    catch (e) { fail("settings:smime.deleteFailed", e); }
  };

  const mine = certs.filter((c) => c.hasSecret);
  const contacts = certs.filter((c) => !c.hasSecret);
  const list = (items: SmimeCertInfo[]) => (
    <ul className="flex max-w-[560px] flex-col gap-1.5">
      {items.map((c) => (
        <li key={c.fingerprint} className="flex flex-wrap items-center gap-2.5 rounded-lg bg-bg-subtle px-3 py-2 text-[13px]">
          <FileKey size={15} className="shrink-0 text-muted" />
          <div className="min-w-0 flex-1">
            <div className="selectable truncate font-medium">{c.emails.join(", ") || c.subject}</div>
            <div className="selectable truncate text-[11px] text-muted">{tr("settings:smime.validity", { from: day(c.notBefore), to: day(c.notAfter) })}</div>
            {c.incompleteChain && (
              <p className="mt-1 flex items-start gap-1 text-[11px] text-danger">
                <TriangleAlert size={12} className="mt-px shrink-0" />
                <span>{tr("settings:smime.incompleteChain")}</span>
              </p>
            )}
          </div>
          {c.hasSecret && <span className="shrink-0 text-[12px] text-muted">{c.protected ? tr("settings:smime.protected") : tr("settings:smime.keychain")}</span>}
          <button type="button" onClick={() => void remove(c)} className={btnGhost}>{tr("settings:smime.delete")}</button>
        </li>
      ))}
    </ul>
  );

  return (
    <Section title={tr("settings:smime.title")} hint={tr("settings:smime.hint")}>
      <h4 className="mb-1.5 text-[13px] font-medium">{tr("settings:smime.mine")}</h4>
      {mine.length === 0 ? <p className="text-[13px] text-muted">{tr("settings:smime.empty")}</p> : list(mine)}
      <form className="mt-3 flex max-w-[560px] flex-col gap-2" onSubmit={(e) => { e.preventDefault(); void pick(); }}>
        <input type="password" autoComplete="off" aria-label={tr("settings:smime.password")} placeholder={tr("settings:smime.password")} value={password} onChange={(e) => setPassword(e.target.value)} className={inputCls} />
        <label className="flex items-start gap-2 text-[12px]">
          <input type="checkbox" checked={protect && password !== ""} disabled={password === ""} onChange={(e) => setProtect(e.target.checked)} className="mt-0.5" />
          <span>{tr("settings:smime.protect")}{password === "" && <span className="block text-muted">{tr("settings:smime.protectNeedsPassword")}</span>}</span>
        </label>
        <div><button type="submit" disabled={busy} className={btnPrimary}>{tr("settings:smime.import")}</button></div>
      </form>
      {contacts.length > 0 && (
        <div className="mt-4">
          <h4 className="text-[13px] font-medium">{tr("settings:smime.contacts")}</h4>
          <p className="mb-1.5 text-[12px] text-muted">{tr("settings:smime.contactsHint")}</p>
          {list(contacts)}
        </div>
      )}
    </Section>
  );
}

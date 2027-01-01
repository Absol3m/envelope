import * as Dialog from "@radix-ui/react-dialog";
import { useEffect, useState } from "react";
import type { ContactSummary } from "@/lib/api";
import { photoOf, useContacts } from "@/lib/contacts";
import { fail } from "@/lib/storeKit";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { cn } from "@/lib/utils";
import { Avatar, btnGhost, btnPrimary, DialogFrame, Spinner } from "../ui/primitives";

/** Doublons probables (même adresse ou même nom) : pour chaque lot, la fiche à garder, puis fusion. */
export function DuplicatesDialog() {
  const close = () => useContacts.getState().setDuplicatesOpen(false);
  const [groups, setGroups] = useState<ContactSummary[][] | null>(null);
  /** Fiche gardée, par lot (indice du lot → identifiant). */
  const [keep, setKeep] = useState<Record<number, number>>({});
  const [busy, setBusy] = useState(false);
  const backend = useMail((s) => s.backend);

  useEffect(() => {
    void backend.duplicateContacts().then(setGroups, (e: unknown) => {
      fail("contacts:loadFailed")(e);
      setGroups([]);
    });
  }, [backend]);

  const mergeAll = async (which: number[]) => {
    if (!groups) return;
    setBusy(true);
    // Fiche gardée en tête de chaque lot ; les lots sont fusionnés dans l'ordre, un échec arrête la suite.
    const sets = which.map((i) => {
      const ids = groups[i].map((c) => c.id);
      const k = keep[i] ?? ids[0];
      return [k, ...ids.filter((id) => id !== k)];
    });
    const merged = await useContacts.getState().merge(sets);
    setGroups(groups.filter((_, i) => !which.slice(0, merged).includes(i)));
    setKeep({});
    setBusy(false);
  };

  return (
    <DialogFrame onOpenChange={(o) => !o && close()} className="flex max-h-[80vh] w-[560px] flex-col p-0">
      <div className="border-b border-border px-5 py-4">
        <Dialog.Title className="text-[16px] font-semibold tracking-tight">{tr("contacts:duplicates")}</Dialog.Title>
        <p className="mt-1 text-[12.5px] text-muted">{tr("contacts:duplicatesHint")}</p>
      </div>
      <div className="min-h-0 flex-1 space-y-3 overflow-y-auto px-5 py-4">
        {groups === null ? <div className="flex justify-center py-6"><Spinner /></div>
          : groups.length === 0 ? <p className="py-6 text-center text-[13px] text-muted">{tr("contacts:noDuplicates")}</p>
          : groups.map((g, i) => (
            <fieldset key={g.map((c) => c.id).join("-")} className="rounded-xl border border-border p-2">
              <legend className="px-1 text-[11px] text-muted">{tr("contacts:keepWhich")}</legend>
              {g.map((c) => (
                <label key={c.id} className="flex cursor-pointer items-center gap-3 rounded-lg px-2 py-1.5 hover:bg-hover">
                  <input type="radio" name={`dup-${i}`} checked={(keep[i] ?? g[0].id) === c.id} onChange={() => setKeep({ ...keep, [i]: c.id })} />
                  <Avatar name={c.name} address={c.email} size={26} photo={photoOf(c)} />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px] font-medium">{c.name}</span>
                    <span className="block truncate text-[11.5px] text-muted">{[c.email, c.org].filter(Boolean).join(" · ")}</span>
                  </span>
                </label>
              ))}
              <div className="flex justify-end px-1 pb-1 pt-2">
                <button disabled={busy} className={cn(btnGhost, "h-7 px-2.5 text-[12px]")} onClick={() => void mergeAll([i])}>{tr("contacts:mergeThese", { count: g.length })}</button>
              </div>
            </fieldset>
          ))}
      </div>
      <div className="flex justify-end gap-2 border-t border-border px-5 py-3">
        <button className={cn(btnGhost, "h-8 px-3 text-[12.5px]")} onClick={close}>{tr("contacts:close")}</button>
        {groups && groups.length > 1 && <button disabled={busy} className={cn(btnPrimary, "h-8 px-3 text-[12.5px]")} onClick={() => void mergeAll(groups.map((_, i) => i))}>{tr("contacts:mergeAll", { count: groups.length })}</button>}
      </div>
    </DialogFrame>
  );
}

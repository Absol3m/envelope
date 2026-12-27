import { CloudUpload, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { ShareKind, ShareService } from "@/lib/api";
import { t as tr } from "@/lib/i18n";
import { DEFAULT_EXPIRY_DAYS, EXPIRY_CHOICES, linkExpires, SHARE_KINDS, SHARE_NAMES, SMASH_REGIONS, usesApiKey } from "@/lib/share";
import { useMail } from "@/lib/store";
import { cn, errText } from "@/lib/utils";
import { btnGhost, btnPrimary, IconButton, inputCls, Section, Spinner } from "./ui/primitives";


function ExpirySelect({ value, onChange, label }: { value: number; onChange: (days: number) => void; label: string }) {
  return (
    <select aria-label={label} value={value} onChange={(e) => onChange(Number(e.target.value))} className={cn(inputCls, "w-auto shrink-0")}>
      {EXPIRY_CHOICES.map((d) => <option key={d} value={d}>{tr("settings:share.days", { count: d })}</option>)}
    </select>
  );
}

/** Services de dépôt des grosses pièces jointes (envoyées par lien depuis la fenêtre de rédaction). */
export function ShareSection() {
  const { backend, toast } = useMail(useShallow((s) => ({ backend: s.backend, toast: s.toast })));
  const [services, setServices] = useState<ShareService[]>([]);
  const reload = useCallback(() => backend.shareServices().then(setServices, () => setServices([])), [backend]);
  useEffect(() => { void reload(); }, [reload]);
  const fail = (e: unknown) => toast({ message: tr("settings:share.failed", { error: errText(e) }), tone: "error", duration: 8000 });

  const remove = async (s: ShareService) => {
    if (!(await backend.confirm(tr("settings:share.removeConfirm", { name: SHARE_NAMES[s.kind] }), tr("settings:share.remove")))) return;
    try { await backend.shareRemove(s.id); void reload(); } catch (e) { fail(e); }
  };
  const setExpiry = (s: ShareService, days: number) => void backend.shareSetExpiry(s.id, days).then(reload, fail);

  return (
    <Section title={tr("settings:share.title")} hint={tr("settings:share.hint")}>
      {services.length > 0 && (
        <ul className="mb-4 flex max-w-[560px] flex-col gap-1.5">
          {services.map((s) => (
            <li key={s.id} className="flex items-center gap-2.5 rounded-lg bg-bg-subtle px-3 py-2 text-[13px]">
              <CloudUpload size={15} className="shrink-0 text-muted" />
              <div className="min-w-0 flex-1">
                <div className="truncate font-medium">{SHARE_NAMES[s.kind]}</div>
                <div className="selectable truncate text-[11.5px] text-muted">{s.label}{s.region ? ` · ${s.region}` : ""}</div>
              </div>
              {linkExpires(s.kind) && <ExpirySelect label={tr("settings:share.expiry")} value={s.expiryDays} onChange={(d) => setExpiry(s, d)} />}
              <IconButton label={tr("settings:share.remove")} onClick={() => void remove(s)}><Trash2 size={15} /></IconButton>
            </li>
          ))}
        </ul>
      )}
      <AddShareForm onAdded={() => void reload()} onError={fail} />
    </Section>
  );
}

function AddShareForm({ onAdded, onError }: { onAdded: () => void; onError: (e: unknown) => void }) {
  const backend = useMail((s) => s.backend);
  const [kind, setKind] = useState<ShareKind>("nextcloud");
  const [server, setServer] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [label, setLabel] = useState("");
  const [region, setRegion] = useState("eu-west-3");
  const [expiry, setExpiry] = useState(DEFAULT_EXPIRY_DAYS);
  const [busy, setBusy] = useState(false);

  const add = async () => {
    setBusy(true);
    try {
      if (usesApiKey(kind)) await backend.shareAddKey(kind, label, apiKey, kind === "smash" ? region : null, expiry);
      else if (kind === "nextcloud") await backend.shareConnectNextcloud(server, expiry);
      else await backend.shareConnectCloud(kind as "onedrive" | "gdrive");
      setServer(""); setApiKey(""); setLabel("");
      onAdded();
    } catch (e) { onError(e); } finally { setBusy(false); }
  };
  const ready = kind === "nextcloud" ? !!server.trim() : usesApiKey(kind) ? !!apiKey.trim() : true;
  const browser = !usesApiKey(kind);

  return (
    <form className="flex max-w-[560px] flex-col gap-2.5" onSubmit={(e) => { e.preventDefault(); if (ready && !busy) void add(); }}>
      <div className="flex flex-wrap items-center gap-2">
        <select aria-label={tr("settings:share.service")} value={kind} onChange={(e) => setKind(e.target.value as ShareKind)} className={cn(inputCls, "w-auto shrink-0")}>
          {SHARE_KINDS.map((k) => <option key={k} value={k}>{SHARE_NAMES[k]}</option>)}
        </select>
        {linkExpires(kind) && <ExpirySelect label={tr("settings:share.expiry")} value={expiry} onChange={setExpiry} />}
      </div>
      <p className="text-[12px] text-muted">{tr(`settings:share.about.${kind}`)}</p>
      {kind === "nextcloud" && (
        <input className={inputCls} aria-label={tr("settings:share.server")} placeholder="https://cloud.example.org" value={server} onChange={(e) => setServer(e.target.value)} spellCheck={false} autoCapitalize="off" />
      )}
      {usesApiKey(kind) && (
        <>
          <input className={inputCls} type="password" aria-label={tr("settings:share.apiKey")} placeholder={tr("settings:share.apiKey")} value={apiKey} onChange={(e) => setApiKey(e.target.value)} autoComplete="off" spellCheck={false} />
          <div className="flex gap-2">
            <input className={inputCls} aria-label={tr("settings:share.label")} placeholder={tr("settings:share.labelPlaceholder")} value={label} onChange={(e) => setLabel(e.target.value)} />
            {kind === "smash" && (
              <select aria-label={tr("settings:share.region")} value={region} onChange={(e) => setRegion(e.target.value)} className={cn(inputCls, "w-auto shrink-0")}>
                {SMASH_REGIONS.map((r) => <option key={r} value={r}>{r}</option>)}
              </select>
            )}
          </div>
        </>
      )}
      <div className="flex items-center gap-2">
        <button type="submit" className={browser ? btnGhost : btnPrimary} disabled={!ready || busy}>
          {busy && <Spinner />} {browser ? tr("settings:share.connect") : tr("settings:share.add")}
        </button>
        {busy && browser && <span className="text-[12px] text-muted">{tr("settings:share.waitBrowser")}</span>}
      </div>
    </form>
  );
}

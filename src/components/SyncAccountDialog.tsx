import * as Dialog from "@radix-ui/react-dialog";
import { CalendarRange, ChevronLeft, Cloud, Server } from "lucide-react";
import { useState, type FormEvent, type ReactNode } from "react";
import type { SyncAccount } from "@/lib/api";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { useSyncAccounts } from "@/lib/syncAccounts";
import { cn } from "@/lib/utils";
import { btnGhost, btnPrimary, DialogFrame, inputCls, Spinner } from "./ui/primitives";

/** Serveurs connus : les adresses CardDAV et CalDAV sont remplies, la découverte (RFC 6764) fait le reste. */
const PRESETS = [
  { id: "icloud", label: "iCloud", url: "https://contacts.icloud.com", calendarUrl: "https://caldav.icloud.com" },
  { id: "fastmail", label: "Fastmail", url: "https://carddav.fastmail.com", calendarUrl: "https://caldav.fastmail.com" },
  { id: "mailbox", label: "mailbox.org", url: "https://dav.mailbox.org", calendarUrl: "" },
  { id: "posteo", label: "Posteo", url: "https://posteo.de:8843", calendarUrl: "https://posteo.de:8443" },
  { id: "other", label: "", url: "", calendarUrl: "" },
] as const;

/** Ajout d'un compte qui synchronise carnets et agendas (Google, Microsoft, un compte JMAP existant, un serveur
 *  CalDAV / CardDAV), ou abonnement à un agenda publié. */
export function SyncAccountDialog() {
  const adding = useSyncAccounts((s) => s.adding);
  const close = () => useSyncAccounts.getState().setAdding(null);
  const mailAccounts = useMail((s) => s.accounts);
  const backend = useMail((s) => s.backend);
  const [step, setStep] = useState<"choose" | "dav" | "webcal">(adding === "webcal" ? "webcal" : "choose");
  const [busy, setBusy] = useState<string | null>(null);
  const add = async (key: string, call: () => Promise<SyncAccount>) => {
    setBusy(key);
    await useSyncAccounts.getState().add(call);
    setBusy(null);
  };
  const jmap = mailAccounts.filter((a) => a.protocol === "jmap");
  const webcal = step === "webcal";

  return (
    <DialogFrame onOpenChange={(o) => !o && busy === null && close()} className="w-[480px] p-0">
      <div className="border-b border-border px-5 py-4">
        <Dialog.Title className="text-[16px] font-semibold tracking-tight">{tr(webcal ? "syncAccounts:subscribeTitle" : "syncAccounts:title")}</Dialog.Title>
        <Dialog.Description className="mt-1 text-[12.5px] text-muted">{tr(webcal ? "syncAccounts:subscribeHint" : "syncAccounts:hint")}</Dialog.Description>
      </div>
      {step === "choose" ? (
        <div className="space-y-1.5 px-5 py-4">
          <Choice icon={<Cloud size={16} />} title="Google" detail={tr("syncAccounts:googleDetail")} busy={busy === "google"} disabled={busy !== null}
            onClick={() => void add("google", () => backend.addOauthSyncAccount("google"))} />
          <Choice icon={<Cloud size={16} />} title="Microsoft" detail={tr("syncAccounts:graphDetail")} busy={busy === "graph"} disabled={busy !== null}
            onClick={() => void add("graph", () => backend.addOauthSyncAccount("graph"))} />
          {jmap.map((a) => (
            <Choice key={a.id} icon={<Cloud size={16} />} title={a.email} detail={tr("syncAccounts:jmapDetail")} busy={busy === a.id} disabled={busy !== null}
              onClick={() => void add(a.id, () => backend.addJmapSyncAccount(a.id))} />
          ))}
          <Choice icon={<Server size={16} />} title={tr("syncAccounts:davServer")} detail={tr("syncAccounts:davDetail")} disabled={busy !== null} onClick={() => setStep("dav")} />
          <Choice icon={<CalendarRange size={16} />} title={tr("syncAccounts:webcal")} detail={tr("syncAccounts:webcalDetail")} disabled={busy !== null} onClick={() => setStep("webcal")} />
          {busy && <p className="pt-1 text-[12px] text-muted">{tr("syncAccounts:browserHint")}</p>}
        </div>
      ) : step === "dav" ? (
        <DavForm busy={busy !== null} onBack={() => setStep("choose")}
          onSubmit={(url, calendarUrl, user, password, mailId) => void add("dav", () => backend.addDavAccount(url, calendarUrl, user, password, mailId))} />
      ) : (
        <WebcalForm busy={busy !== null} onBack={adding === "webcal" ? null : () => setStep("choose")}
          onSubmit={(url) => void add("webcal", () => backend.addWebcalAccount(url))} />
      )}
      <div className="flex justify-end border-t border-border px-5 py-3">
        <button className={cn(btnGhost, "h-8 px-3 text-[12.5px]")} disabled={busy !== null} onClick={close}>{tr("syncAccounts:cancel")}</button>
      </div>
    </DialogFrame>
  );
}

function Choice({ icon, title, detail, onClick, busy = false, disabled }: { icon: ReactNode; title: string; detail: string; onClick(): void; busy?: boolean; disabled: boolean }) {
  return (
    <button disabled={disabled} onClick={onClick} className="press flex w-full items-center gap-3 rounded-xl border border-border px-3 py-2.5 text-left hover:bg-hover disabled:opacity-60">
      <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent">{busy ? <Spinner /> : icon}</span>
      <span className="min-w-0">
        <span className="block truncate text-[13px] font-medium">{title}</span>
        <span className="block truncate text-[11.5px] text-muted">{detail}</span>
      </span>
    </button>
  );
}

const fieldLabel = "mb-1 block text-[11.5px] font-medium text-muted";

function BackButton({ onBack }: { onBack(): void }) {
  return <button type="button" onClick={onBack} className="-ml-1 flex items-center gap-1 text-[12px] text-muted hover:text-fg"><ChevronLeft size={14} /> {tr("syncAccounts:back")}</button>;
}

function DavForm({ busy, onBack, onSubmit }: { busy: boolean; onBack(): void; onSubmit(url: string, calendarUrl: string | null, user: string, password: string | null, mailId: string | null): void }) {
  const mailAccounts = useMail((s) => s.accounts).filter((a) => a.protocol === "imap" && a.authKind === "password");
  const [preset, setPreset] = useState<(typeof PRESETS)[number]["id"]>("other");
  const [url, setUrl] = useState("");
  const [calendarUrl, setCalendarUrl] = useState("");
  const [user, setUser] = useState(mailAccounts[0]?.email ?? "");
  const [password, setPassword] = useState("");
  /** Compte de courrier dont le mot de passe est repris (même identifiant). */
  const [reuse, setReuse] = useState(false);
  const twin = mailAccounts.find((a) => a.email.toLowerCase() === user.trim().toLowerCase() || a.username === user.trim());
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!url.trim() || !user.trim() || (!password && !(reuse && twin))) return;
    onSubmit(url, calendarUrl.trim() || null, user, reuse && twin ? null : password, reuse && twin ? twin.id : null);
  };
  const label = fieldLabel;
  return (
    <form onSubmit={submit} className="space-y-3 px-5 py-4">
      <BackButton onBack={onBack} />
      <div className="flex flex-wrap gap-1.5">
        {PRESETS.map((p) => (
          <button key={p.id} type="button" onClick={() => { setPreset(p.id); setUrl(p.url); setCalendarUrl(p.calendarUrl); }}
            className={cn("press rounded-full border px-2.5 py-0.5 text-[12px]", preset === p.id ? "border-accent bg-accent-soft text-accent" : "border-border hover:bg-hover")}>
            {p.label || tr("syncAccounts:otherServer")}
          </button>
        ))}
      </div>
      <label className="block">
        <span className={label}>{tr("syncAccounts:serverUrl")}</span>
        <input value={url} onChange={(e) => { setUrl(e.target.value); setPreset("other"); }} placeholder="https://dav.example.com" className={cn(inputCls, "h-8")} autoFocus />
      </label>
      <label className="block">
        <span className={label}>{tr("syncAccounts:calendarUrl")}</span>
        <input value={calendarUrl} onChange={(e) => { setCalendarUrl(e.target.value); setPreset("other"); }} placeholder={tr("syncAccounts:calendarUrlHint")} className={cn(inputCls, "h-8")} />
      </label>
      <label className="block">
        <span className={label}>{tr("syncAccounts:username")}</span>
        <input value={user} onChange={(e) => setUser(e.target.value)} autoComplete="username" className={cn(inputCls, "h-8")} />
      </label>
      {twin && (
        <label className="flex items-center gap-2 text-[12.5px]">
          <input type="checkbox" checked={reuse} onChange={(e) => setReuse(e.target.checked)} />
          {tr("syncAccounts:reusePassword", { email: twin.email })}
        </label>
      )}
      {!(reuse && twin) && (
        <label className="block">
          <span className={label}>{tr(preset === "icloud" ? "syncAccounts:appPassword" : "syncAccounts:password")}</span>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" className={cn(inputCls, "h-8")} />
        </label>
      )}
      <div className="flex justify-end">
        <button type="submit" disabled={busy || !url.trim() || !user.trim() || (!password && !(reuse && twin))} className={cn(btnPrimary, "h-8 px-3 text-[12.5px]")}>
          {busy && <Spinner />} {tr("syncAccounts:connect")}
        </button>
      </div>
    </form>
  );
}

function WebcalForm({ busy, onBack, onSubmit }: { busy: boolean; onBack: (() => void) | null; onSubmit(url: string): void }) {
  const [url, setUrl] = useState("");
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (url.trim()) onSubmit(url.trim());
  };
  return (
    <form onSubmit={submit} className="space-y-3 px-5 py-4">
      {onBack && <BackButton onBack={onBack} />}
      <label className="block">
        <span className={fieldLabel}>{tr("syncAccounts:webcalUrl")}</span>
        <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="webcal://example.com/calendar.ics" className={cn(inputCls, "h-8")} autoFocus />
      </label>
      <div className="flex justify-end">
        <button type="submit" disabled={busy || !url.trim()} className={cn(btnPrimary, "h-8 px-3 text-[12.5px]")}>
          {busy && <Spinner />} {tr("syncAccounts:subscribe")}
        </button>
      </div>
    </form>
  );
}

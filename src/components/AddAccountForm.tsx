import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Detected, OAuthProviderId, OAuthStatus, Security, ServerConfig } from "@/lib/api";
import { isEmail } from "@/lib/compose";
import { APP_PASSWORD_HELP, OAUTH_INFO } from "@/lib/providers";
import { useMail } from "@/lib/store";
import { cn, openExternal } from "@/lib/utils";
import { btnGhost, btnPrimary, inputCls, Spinner } from "./ui/primitives";
import { t as tr } from "@/lib/i18n";

const sourceLabel = (source: Detected["source"]) => tr(`accountForm:sources.${source}`);
type Sec = Exclude<Security, "none">;
/** Ports usuels selon le chiffrement : TLS implicite (993 / 465) ou STARTTLS (143 / 587). */
const PORTS = { imap: { tls: 993, starttls: 143 }, smtp: { tls: 465, starttls: 587 } } as const;
const server = (host: string, port: string, security: Sec): ServerConfig => ({ host, port: Number(port) || 0, security });

/** Serveur saisi à la main : hôte, chiffrement (le port usuel suit) et port. */
function ServerRow({ kind, label, value, onChange, field }: { kind: "imap" | "smtp"; label: string; value: { host: string; security: Sec; port: string }; onChange(v: { host: string; security: Sec; port: string }): void; field: string }) {
  return (
    <div className="flex gap-2">
      <input className={cn(field, "min-w-0 flex-1")} autoComplete="off" spellCheck={false} placeholder={tr("accountForm:server", { label })} value={value.host} onChange={(e) => onChange({ ...value, host: e.target.value })} />
      <select aria-label={tr("accountForm:encryption", { label })} className={cn(field, "w-[104px] shrink-0 px-2")} value={value.security} onChange={(e) => { const security = e.target.value as Sec; onChange({ ...value, security, port: String(PORTS[kind][security]) }); }}>
        <option value="tls">TLS</option>
        <option value="starttls">STARTTLS</option>
      </select>
      <input aria-label={tr("accountForm:port", { label })} className={cn(field, "w-[68px] shrink-0 px-2 text-center")} inputMode="numeric" value={value.port} onChange={(e) => onChange({ ...value, port: e.target.value.replace(/\D/g, "").slice(0, 5) })} />
    </div>
  );
}

/** Ajout d'un compte : les serveurs sont détectés à la saisie de l'adresse ; OAuth si le fournisseur le permet. */
export function AddAccountForm({ large = false }: { large?: boolean }) {
  const { backend, reload } = useMail(useShallow((s) => ({ backend: s.backend, reload: s.reload })));
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [client, setClient] = useState({ id: "", secret: "" });
  const [imapSrv, setImapSrv] = useState<{ host: string; security: Sec; port: string }>({ host: "", security: "tls", port: "993" });
  const [smtpSrv, setSmtpSrv] = useState<{ host: string; security: Sec; port: string }>({ host: "", security: "tls", port: "465" });
  const [detected, setDetected] = useState<Detected | null>(null);
  const [detecting, setDetecting] = useState(false);
  const [status, setStatus] = useState<OAuthStatus>({ google: false, microsoft: false });
  const [forcePassword, setForcePassword] = useState(false);
  const [jmap, setJmap] = useState(false); // JMAP (RFC 8620) plutôt qu'IMAP/SMTP : pas de détection
  const [jmapUrl, setJmapUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => { void backend.oauthStatus().then(setStatus).catch(() => {}); }, [backend]);

  const addr = email.trim();
  useEffect(() => {
    setDetected(null);
    setForcePassword(false);
    if (!isEmail(addr)) return;
    let stale = false;
    setDetecting(true);
    const t = setTimeout(() => {
      backend.detectServers(addr)
        .then((d) => { if (!stale) { setDetected(d); setImapSrv({ host: d.imap.host, security: "tls", port: "993" }); setSmtpSrv({ host: d.smtp.host, security: "tls", port: "465" }); } })
        .catch(() => {})
        .finally(() => { if (!stale) setDetecting(false); });
    }, 400);
    return () => { stale = true; clearTimeout(t); setDetecting(false); };
  }, [addr, backend]);

  const provider: OAuthProviderId | null = forcePassword ? null : detected?.oauth ?? null;
  const info = provider ? OAUTH_INFO[provider] : null;
  const configured = provider ? status[provider] : false;
  const guessed = detected?.source === "guess";
  // Fournisseur qui exige un mot de passe d'application (iCloud, Yahoo…) ; Microsoft n'accepte plus aucun mot de passe.
  const appHelp = detected?.password === "app" ? APP_PASSWORD_HELP[detected.provider] : undefined;
  const passwordRefused = detected?.password === "refused";
  const field = cn(inputCls, large && "h-10 text-[13.5px]");
  const wide = cn(btnPrimary, large && "h-10 w-full");

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
      setEmail(""); setPassword(""); setClient({ id: "", secret: "" }); setJmapUrl("");
      await reload();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const connect = (p: OAuthProviderId) => run(async () => {
    const stored = !status[p];
    if (stored) {
      await backend.setOAuthClient(p, client.id, client.secret || undefined);
      setStatus((s) => ({ ...s, [p]: true }));
    }
    try {
      await backend.addOAuthAccount(p, addr);
    } catch (e) {
      // Un identifiant client saisi pour cette tentative n'est pas gardé si elle échoue (le formulaire garde la saisie).
      if (stored) {
        await backend.clearOAuthClient(p).catch(() => {});
        setStatus((s) => ({ ...s, [p]: false }));
      }
      throw e;
    }
  });

  const addWithPassword = () => run(() => backend.addAccount({
    email: addr,
    password,
    // Hôtes corrigés à la main (détection par hypothèse uniquement) ; sinon le serveur redétecte.
    ...(guessed ? { imap: server(imapSrv.host.trim(), imapSrv.port, imapSrv.security), smtp: server(smtpSrv.host.trim(), smtpSrv.port, smtpSrv.security) } : {}),
  }));

  const addJmap = () => run(() => backend.addAccount({ email: addr, password, protocol: "jmap", jmapUrl: jmapUrl.trim() || undefined }));

  return (
    <form
      className={cn("space-y-2.5", !large && "max-w-[420px]")}
      onSubmit={(e) => {
        e.preventDefault();
        if (jmap) { if (isEmail(addr) && password) void addJmap(); return; }
        if (!detected) return;
        if (provider) void connect(provider);
        else void addWithPassword();
      }}
    >
      <input className={field} type="email" autoFocus={large} autoComplete="off" placeholder={tr("accountForm:email")} value={email} onChange={(e) => setEmail(e.target.value)} />

      {jmap ? (
        <>
          <input className={field} autoComplete="off" spellCheck={false} placeholder={tr("accountForm:jmapUrl")} value={jmapUrl} onChange={(e) => setJmapUrl(e.target.value)} />
          <p className="text-[12px] text-muted">{tr("accountForm:jmapHint")}</p>
          <input className={field} type="password" autoComplete="off" placeholder={tr("accountForm:passwordOrToken")} value={password} onChange={(e) => setPassword(e.target.value)} />
          <button className={wide} disabled={busy || !isEmail(addr) || !password}>
            {busy && <Spinner />}
            {large ? tr("accountForm:connect") : tr("settings:add")}
          </button>
        </>
      ) : (
        <>
          {detecting && <p className="flex items-center gap-2 text-[12px] text-fg-muted"><Spinner /> {tr("accountForm:detecting")}</p>}

          {detected && !detecting && (
            <p className="selectable text-[12px] text-fg-muted">
              {guessed
                ? tr("accountForm:notFound")
                : tr("accountForm:detected", { source: sourceLabel(detected.source), host: detected.imap.host })}
            </p>
          )}

          {!detected || detecting ? null : provider && info ? (
            <>
              {!configured && (
                <div className="space-y-2 rounded-lg bg-black/[0.03] p-3 text-[12.5px] leading-relaxed text-fg-muted dark:bg-white/[0.05]">
                  <p className="font-medium text-fg">{tr("accountForm:createApp", { label: info.label })}</p>
                  <p>{tr("accountForm:noTwoFactor")}</p>
                  <ol className="selectable list-decimal space-y-1 pl-4">{info.steps.map((s) => <li key={s}>{s}</li>)}</ol>
                  <input className={field} autoComplete="off" spellCheck={false} placeholder={tr("accountForm:clientId")} value={client.id} onChange={(e) => setClient({ ...client, id: e.target.value })} />
                  {info.needsSecret && <input className={field} type="password" autoComplete="off" placeholder={tr("accountForm:clientSecret")} value={client.secret} onChange={(e) => setClient({ ...client, secret: e.target.value })} />}
                </div>
              )}
              <button className={wide} disabled={busy || (!configured && !client.id.trim())}>
                {busy && <Spinner />}
                {configured ? tr("accountForm:signIn", { label: info.label }) : tr("accountForm:saveAndSignIn", { label: info.label })}
              </button>
              <div className="flex flex-wrap gap-2">
                {!passwordRefused && <button type="button" className={btnGhost} onClick={() => setForcePassword(true)}>{tr("accountForm:appPassword")}</button>}
                {configured && (
                  <button type="button" className={btnGhost} disabled={busy} onClick={() => void backend.clearOAuthClient(provider).then(() => setStatus((s) => ({ ...s, [provider]: false })))}>
                    {tr("accountForm:changeClient")}
                  </button>
                )}
              </div>
              {passwordRefused && <p className="text-[12px] text-muted">{tr("accountForm:appPasswords.microsoft")}</p>}
            </>
          ) : (
            <>
              {guessed && (
                <div className="space-y-2">
                  <ServerRow kind="imap" label="IMAP" value={imapSrv} onChange={setImapSrv} field={field} />
                  <ServerRow kind="smtp" label="SMTP" value={smtpSrv} onChange={setSmtpSrv} field={field} />
                </div>
              )}
              {appHelp && (
                <p className="text-[12px] leading-relaxed text-muted">
                  {tr(`accountForm:appPasswords.${detected!.provider}`)}{" "}
                  <button type="button" className="text-accent hover:underline" onClick={() => void openExternal(appHelp)}>{tr("accountForm:appPasswords.howTo")}</button>
                </p>
              )}
              <input className={field} type="password" autoComplete="off" placeholder={tr(appHelp ? "accountForm:appPassword" : "accountForm:passwordOrApp")} value={password} onChange={(e) => setPassword(e.target.value)} />
              <button className={wide} disabled={busy || detecting || !detected || !password || (guessed && (!imapSrv.host.trim() || !smtpSrv.host.trim() || !Number(imapSrv.port) || !Number(smtpSrv.port)))}>
                {busy && <Spinner />}
                {large ? tr("accountForm:connect") : tr("settings:add")}
              </button>
            </>
          )}
        </>
      )}
      <button type="button" className={cn(btnGhost, "text-[12px]")} onClick={() => { setJmap(!jmap); setError(null); }}>{tr(jmap ? "accountForm:useImap" : "accountForm:useJmap")}</button>
      {error && <p className="selectable rounded-lg bg-danger/10 px-3 py-2 text-[12.5px] text-danger">{error}</p>}
    </form>
  );
}

import { i18next, t } from "./i18n";
import { isEmail, sameAddr } from "./utils";
import { compileSpec, parseSearch, type SearchableMessage } from "./searchSpec";
import { classify } from "./categories";
import { DEFAULT_EXPIRY_DAYS, linkExpires, SHARE_NAMES } from "./share";
import type { FolderRole } from "./bindings/FolderRole";
import { addDays, dayOf, nowIn, wallAt } from "./days";
import { demoAddInvite, demoCalendar } from "./mockCalendar";
import { demoCardAddresses, demoContacts } from "./mockContacts";
import { demoSyncAccounts } from "./mockSyncAccounts";
import type { Account, Backend, Invite, ReminderKind, Rule, Detected, DiskEncryption, Provider, LockStatus, OutgoingMessage, Template, DetailAttachment, DetailMessage, FolderRow, McpInfo, PgpAcceptanceInfo, PgpKeyInfo, PgpSigningInfo, ShareKind, ShareService, SmimeCertInfo, ThreadDetail, ThreadQuery, ThreadSummary } from "./api";
import { delay } from "./mockDelay";

/* Boîte de démonstration : données crédibles, en mémoire. Sert à présenter l'interface sans
   compte (et en navigateur, hors Tauri). Les actions (lire, suivre, archiver) y sont réelles. */

const NOW = Date.now();
const ago = (minutes: number) => new Date(NOW - minutes * 60_000).toISOString();

/** Verrouillage de la démonstration (mot de passe : demo1234). */
const LOCK: LockStatus = { method: "off", locked: false, timeoutSecs: 0, systemAvailable: true };

const QUEUE: { id: number; accountId: string; message: OutgoingMessage; sendAt: number }[] = [];

const PGP_KEYS: PgpKeyInfo[] = [];
const PGP_ACCEPT: PgpAcceptanceInfo[] = [];
let SMIME_CERTS: SmimeCertInfo[] = [];
const PGP_SIGNING: PgpSigningInfo[] = [];

/** Adresses des destinataires (« Nom <a@b.fr> » → « a@b.fr »), en minuscules. */
const recipientsOf = (m: OutgoingMessage) => [...m.to, ...m.cc, ...m.bcc].map((raw) => (/<([^<>]+)>\s*$/.exec(raw)?.[1] ?? raw).trim().toLowerCase());

/** Contrôles du moteur avant d'envoyer un message OpenPGP ou S/MIME : clé de l'expéditeur, clé de chaque destinataire. */
async function demoSeal(accountId: string, message: OutgoingMessage): Promise<void> {
  const account = ACCOUNTS.find((a) => a.id === accountId);
  const from = (message.fromEmail ?? account?.email ?? "").toLowerCase();
  if (!message.sign && !message.encrypt) return;
  if (message.technology === "smime") {
    if (!SMIME_CERTS.some((c) => c.hasSecret && c.emails.includes(from))) throw new Error(t("errors:rust.smime.no_own_cert", { address: from }));
    if (!message.encrypt) return;
    for (const address of recipientsOf(message)) {
      if (!SMIME_CERTS.some((c) => c.emails.includes(address))) throw new Error(t("errors:rust.smime.no_recipient_cert", { address }));
    }
    return;
  }
  if (!PGP_SIGNING.some((s) => s.accountId === accountId && s.email === from)) throw new Error(t("errors:rust.pgp.no_signing_key", { address: from }));
  if (!message.encrypt) return;
  for (const address of recipientsOf(message)) {
    if (!PGP_ACCEPT.some((a) => a.email === address && a.decision !== "rejected")) throw new Error(t("errors:rust.pgp.no_recipient_key", { address }));
  }
}
const TEMPLATES: Template[] = []; // rempli par `seed`, dans la langue active

/** Compte IMAP type (champs communs aux comptes de la démo et des essais) : `over` précise ce qui change. */
export const baseAccount = (over: Partial<Account> = {}): Account => ({ id: "a", email: "me@x.fr", displayName: "Moi", provider: "imap", authKind: "password", username: "me", imapHost: "imap.example.com", imapPort: 993, imapSecurity: "tls", smtpHost: "smtp.example.com", smtpPort: 465, smtpSecurity: "tls", syncStatus: "idle", syncError: null, lastSyncAt: null, signature: "", protocol: "imap", jmapUrl: null, copySent: true, pendingCopies: 0, pendingCopyError: null, pendingActions: 0, identities: [], ...over });

const ACCOUNTS: Account[] = [
  baseAccount({ id: "pro", email: "alex@atelier-nord.fr", displayName: "Alex Morel", username: "alex@atelier-nord.fr", lastSyncAt: ago(2), signature: "Alex Morel\nAtelier Nord", identities: [{ id: 1, name: "Atelier Nord", email: "contact@atelier-nord.fr", signature: "" }] }),
  baseAccount({ id: "perso", email: "alex.morel@example.com", displayName: "Alex Morel", provider: "gmail", authKind: "oauth2", protocol: "gmail", username: "alex.morel@example.com", lastSyncAt: ago(2) }),
];

const ROLES = ["inbox", "drafts", "sent", "archive", "junk", "trash"] as const;
const roleName = (role: string) => t(`nav:views.${role}`);
const folderId = (acct: string, role: string) => (acct === "pro" ? 1 : 101) + ROLES.indexOf(role as (typeof ROLES)[number]);

/** Message de la démo : `list` (en-têtes de liste) et `auto` (Auto-Submitted) le classent dans la boîte intelligente. */
export type MockMessage = DetailMessage & { list?: boolean; auto?: boolean };

export interface MockThread {
  id: number;
  accountId: string;
  role: (typeof ROLES)[number];
  starred: boolean;
  /** Épinglée (en tête des listes). */
  pinned?: boolean;
  messages: MockMessage[];
  attachments: DetailAttachment[];
  reminder?: { kind: ReminderKind; due: number; fired?: number };
}

/** Test de contrat (`__tests__/listContract.test.ts`) : remplace les conversations de la démo par un scénario. */
export const setDemoThreads = (threads: MockThread[]) => { T.splice(0, T.length, ...threads); };

const RULES: Rule[] = [{ id: 1, name: "Newsletters", enabled: true, accountId: null, query: "de:newsletter", markRead: true, star: false, moveTo: "archive" }];

/** Comptes dont les règles sont « installées sur le serveur » (Sieve). */
const SIEVE = new Set<string>();
const sieveState = (accountId: string) => ({ installed: SIEVE.has(accountId), otherActive: null, kept: [] });

/** Services de dépôt des grosses pièces jointes ; un dépôt de démonstration simule un fichier choisi. */
const SHARES: ShareService[] = [{ id: "demo-nc", kind: "nextcloud", label: "alex@cloud.atelier-nord.fr", region: null, expiryDays: 14 }];
const SHARE_CANCELLED = new Set<string>();
const addShare = (kind: ShareKind, label: string, region: string | null, expiryDays: number) => {
  const s: ShareService = { id: `demo-${SHARES.length + 1}-${kind}`, kind, label: label.trim() || SHARE_NAMES[kind], region, expiryDays };
  SHARES.push(s);
  return delay(s, 400);
};

let nextMsg = 1;
let nextAtt = 1;
const me = (acct: string) => ({ name: "Alex Morel", address: ACCOUNTS.find((a) => a.id === acct)!.email });

/** Textes du jeu de données : espace `demo`, sous `mail.` (les corps HTML y gardent leurs balises de mise en forme). */
const d = (key: string, opts: Record<string, string> = {}) => t(`demo:mail.${key}`, opts);

function msg(p: { from: [string | null, string]; to?: [string | null, string][]; cc?: [string | null, string][]; at: number; text?: string; html?: string; read?: boolean; subject: string; folder?: number; unsubscribe?: DetailMessage["unsubscribe"]; authFail?: DetailMessage["authFail"]; oversize?: number; list?: boolean; auto?: boolean }): MockMessage {
  return {
    id: nextMsg++,
    messageId: `demo-${nextMsg}@envelope.local`,
    references: [],
    folderId: p.folder ?? 1,
    subject: p.subject,
    fromName: p.from[0],
    fromAddr: p.from[1],
    to: (p.to ?? []).map(([name, address]) => ({ name, address })),
    cc: (p.cc ?? []).map(([name, address]) => ({ name, address })),
    date: ago(p.at),
    bodyText: p.text ?? null,
    bodyHtml: p.html ?? null,
    isRead: p.read ?? true,
    isStarred: false,
    unsubscribe: p.unsubscribe ?? null,
    authFail: p.authFail ?? null,
    oversize: p.oversize !== undefined,
    size: p.oversize ?? null,
    list: p.list,
    auto: p.auto,
  };
}
const att = (messageId: number, filename: string, mimeType: string, size: number): DetailAttachment => ({
  id: nextAtt++, messageId, filename, mimeType, size, contentId: null, isInline: false, previewable: /^(image\/(png|jpeg|gif|webp|avif|bmp|svg\+xml)|application\/pdf)$/.test(mimeType) && size <= 15 * 1024 * 1024, // reflète `envelope_core::attachment::previewable`
  calendar: (/^(text\/calendar|application\/ics)$/i.test(mimeType) || /\.ics$/i.test(filename)) && size <= 1024 * 1024, // reflète `is_calendar`
});

const svg = (a: string, b: string, label = "") =>
  `data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="600" height="220"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${a}"/><stop offset="1" stop-color="${b}"/></linearGradient></defs><rect width="600" height="220" fill="url(#g)"/><text x="32" y="124" font-family="Helvetica,Arial" font-size="34" font-weight="700" fill="white">${label}</text></svg>`)}`;

const me1 = () => me("pro");
/** Image de remplacement des pièces jointes image de la démonstration. */
const DEMO_PHOTO = `data:image/svg+xml;utf8,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="720" height="420"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#7aa7ff"/><stop offset="1" stop-color="#f0a56c"/></linearGradient></defs><rect width="720" height="420" fill="url(#g)"/><circle cx="520" cy="130" r="48" fill="#fff" opacity=".8"/><path d="M0 420V300l160-110 140 90 120-80 200 130v90z" fill="#2f4b3a" opacity=".85"/></svg>')}`;
const T: MockThread[] = [];
/** Invitations d'agenda des messages de la démo (le moteur les lit dans la pièce jointe iCalendar). */
const INVITES = new Map<number, Invite>();
/** Prochain lundi, 10:00–10:45 heure locale (en conflit avec la planification de l'agenda). */
function demoInvite(): Invite {
  const start = new Date(NOW);
  start.setDate(start.getDate() + ((8 - start.getDay()) % 7 || 7));
  start.setHours(10, 0, 0, 0);
  const at = start.getTime();
  const person = (name: string, email: string, status: Invite["attendees"][number]["status"]) => ({ name, email, status });
  const attendees = [person("Camille Laurent", "camille.laurent@atelier-nord.fr", "accepted"), person("Thomas Bernard", "thomas.bernard@atelier-nord.fr", "accepted"), person("Julie Moreau", "julie.moreau@atelier-nord.fr", "needsAction"), person("Alex Morel", "alex@atelier-nord.fr", "needsAction")];
  return {
    method: "request", summary: d("calendar.summary"), location: d("calendar.location"),
    start: { at, floating: false }, end: { at: at + 45 * 60_000, floating: false }, allDay: false, recurring: true, cancelled: false,
    organizer: { name: "Camille Laurent", email: "camille.laurent@atelier-nord.fr" },
    attendees, attendeeCount: attendees.length, me: "alex@atelier-nord.fr", replied: null, eventId: null, conflicts: [],
  };
}
const add = (accountId: string, role: MockThread["role"], messages: MockMessage[], attachments: DetailAttachment[] = [], starred = false) => {
  const id = T.length + 1;
  messages.forEach((m) => (m.folderId = folderId(accountId, role)));
  T.push({ id, accountId, role, starred, messages, attachments });
};
const proMe: [string | null, string] = ["Alex Morel", "alex@atelier-nord.fr"];
const persoMe: [string | null, string] = ["Alex Morel", "alex.morel@example.com"];

/** (Re)construit les conversations de démonstration dans la langue active. */
function seed() {
  T.length = 0;
  nextMsg = 1;
  nextAtt = 1;
  INVITES.clear();
  // 1 — Revue de roadmap (pro, non lu, pièce jointe)
  {
    const m1 = msg({ subject: d("roadmap.subject"), from: ["Camille Laurent", "camille.laurent@atelier-nord.fr"], to: [proMe], at: 190, text: d("roadmap.m1") });
    const m2 = msg({ subject: d("roadmap.re"), from: ["Alex Morel", "alex@atelier-nord.fr"], to: [["Camille Laurent", "camille.laurent@atelier-nord.fr"]], at: 120, text: d("roadmap.m2") });
    const m3 = msg({ subject: d("roadmap.re"), from: ["Camille Laurent", "camille.laurent@atelier-nord.fr"], to: [proMe], cc: [["Thomas Bernard", "thomas.bernard@atelier-nord.fr"]], at: 22, read: false, text: d("roadmap.m3") });
    add("pro", "inbox", [m1, m2, m3], [att(m1.id, "Roadmap-T1-v3.pdf", "application/pdf", 1_240_000)]);
  }
  // 2 — Devis (pro, suivi, 2 PJ)
  {
    const m1 = msg({ subject: d("quote.subject"), from: ["Thomas Bernard", "thomas.bernard@atelier-nord.fr"], to: [proMe], at: 1700, text: d("quote.m1") });
    const m2 = msg({ subject: d("quote.re"), from: ["Alex Morel", "alex@atelier-nord.fr"], to: [["Thomas Bernard", "thomas.bernard@atelier-nord.fr"]], at: 1500, text: d("quote.m2") });
    const m3 = msg({ subject: d("quote.re"), from: ["Thomas Bernard", "thomas.bernard@atelier-nord.fr"], to: [proMe], at: 400, text: d("quote.m3") });
    const m4 = msg({ subject: d("quote.re"), from: ["Thomas Bernard", "thomas.bernard@atelier-nord.fr"], to: [proMe], at: 118, read: false, text: d("quote.m4") });
    add("pro", "inbox", [m1, m2, m3, m4], [att(m1.id, "Devis-Refonte-2026.pdf", "application/pdf", 482_000), att(m4.id, "CGV-2026.pdf", "application/pdf", 214_000)], true);
  }
  // 3 — Facture (pro, non lu)
  add("pro", "inbox", [msg({ subject: d("invoice.subject"), from: ["Sophie Martin", "sophie.martin@cabinet-martin.fr"], to: [proMe], at: 300, read: false, text: d("invoice.body") })]);
  // 4 — GitHub (pro, notification, HTML)
  add("pro", "inbox", [msg({
    subject: d("github.subject"), from: ["GitHub", "notifications@github.com"], to: [proMe], at: 40, read: false,
    html: `<div style="font-family:-apple-system,Segoe UI,Helvetica,Arial,sans-serif;color:#1f2328;font-size:14px;line-height:1.5"><p>${d("github.opened", { user: "<strong>Absol3m</strong>" })}</p><div style="border:1px solid #d0d7de;border-radius:8px;padding:14px 16px;margin:12px 0"><div style="font-size:16px;font-weight:600">${d("github.title")} <span style="color:#6e7781;font-weight:400">#14</span></div><div style="color:#57606a;margin-top:4px">main ← feature/mcp-readonly · <span style="color:#1a7f37">+1 482</span> <span style="color:#cf222e">−37</span></div></div><p>${d("github.intro", { name: '<code style="background:#eff1f3;padding:2px 6px;border-radius:6px">envelope-mcp</code>' })}</p><ul><li>${d("github.stdio")}</li><li>${d("github.tools")}</li><li>${d("github.warning")}</li></ul><pre style="background:#f6f8fa;border-radius:8px;padding:12px;overflow:auto;font-size:12px">claude mcp add envelope -- ./envelope-mcp</pre><p><a href="https://github.com/Absol3m/envelope/pull/14" style="display:inline-block;background:#1f883d;color:#fff;text-decoration:none;padding:8px 16px;border-radius:6px;font-weight:600">${d("github.view")}</a></p><p style="color:#6e7781;font-size:12px;margin-top:24px">${d("github.footer")}</p></div>`,
  })]);
  // 5 — Calendrier (pro)
  {
    const m = msg({ subject: d("calendar.subject"), from: ["Google Agenda", "calendar-notification@google.com"], to: [proMe], at: 180, read: false, text: d("calendar.body") });
    add("pro", "inbox", [m], [att(m.id, "invite.ics", "text/calendar", 1_820)]);
    INVITES.set(m.id, demoInvite());
  }
  // 6 — Stripe (pro, HTML, lu)
  add("pro", "inbox", [msg({
    subject: d("stripe.subject"), from: ["Stripe", "receipts@stripe.com"], to: [proMe], at: 1620, auto: true,
    html: `<div style="font-family:-apple-system,Segoe UI,Helvetica,Arial,sans-serif;max-width:480px;margin:0 auto;color:#32325d"><h2 style="margin:0 0 4px">${d("stripe.heading")}</h2><p style="color:#8898aa;margin:0 0 20px">${d("stripe.paid")}</p><table style="width:100%;border-collapse:collapse;font-size:14px"><tr><td style="padding:10px 0;border-bottom:1px solid #e6ebf1">${d("stripe.plan")}</td><td style="text-align:right;border-bottom:1px solid #e6ebf1">${d("stripe.amount")}</td></tr><tr><td style="padding:10px 0;border-bottom:1px solid #e6ebf1;color:#8898aa">${d("stripe.vat")}</td><td style="text-align:right;border-bottom:1px solid #e6ebf1;color:#8898aa">${d("stripe.included")}</td></tr><tr><td style="padding:12px 0;font-weight:700">${d("stripe.total")}</td><td style="text-align:right;font-weight:700">${d("stripe.amount")}</td></tr></table><p style="color:#8898aa;font-size:12px;margin-top:24px">${d("stripe.card")}</p></div>`,
  })]);
  // 7 — Newsletter du matin (pro, HTML avec image distante → bannière « images bloquées »)
  add("pro", "inbox", [msg({
    subject: d("newsletter.subject"), from: ["La Lettre Tech", "newsletter@lalettretech.fr"], to: [proMe], at: 55, read: false, unsubscribe: { url: "https://lalettretech.fr/desabo/42", mailto: null, oneClick: true },
    html: `<div style="font-family:Georgia,'Times New Roman',serif;max-width:560px;margin:0 auto;color:#222"><img src="https://images.lalettretech.fr/hero/2026-11-09.jpg" alt="" width="560" style="width:100%;border-radius:10px;background:#eee;min-height:120px"/><img src="${svg("#6d5dfc","#2fb1e8","MCP")}" alt="MCP" width="560" style="width:100%;border-radius:10px;margin-top:16px"/><h1 style="font-size:26px;line-height:1.2;margin:20px 0 8px">${d("newsletter.title")}</h1><p style="color:#666;margin:0 0 18px">${d("newsletter.date")}</p><p style="font-size:16px;line-height:1.6">${d("newsletter.lead")}</p><p style="font-size:16px;line-height:1.6">${d("newsletter.intro")}</p><p><a href="https://lalettretech.fr/edition/212" style="display:inline-block;background:#111;color:#fff;padding:12px 22px;border-radius:999px;text-decoration:none;font-family:Helvetica,Arial,sans-serif;font-size:14px">${d("newsletter.read")}</a></p><p style="color:#999;font-size:12px;font-family:Helvetica,Arial,sans-serif;margin-top:32px">${d("newsletter.footer")} <a href="https://lalettretech.fr/unsub" style="color:#999">${d("newsletter.unsubscribe")}</a></p></div>`,
  })]);
  // 7b — Faux message de banque (usurpation : DMARC en échec, lien dont le texte annonce un autre site, pixel espion)
  add("perso", "inbox", [msg({
    subject: d("phishing.subject"), from: [d("senders.bankSecurity"), "securite@banque-exemple.fr"], to: [persoMe], at: 70, read: false, authFail: "dmarc",
    html: `<div style="font-family:Helvetica,Arial,sans-serif;max-width:480px;margin:0 auto;color:#222"><p>${d("phishing.hello")}</p><p>${d("phishing.body")} <a href="https://verification-compte.example.net/login">www.banque-exemple.fr/verification</a></p><img src="https://pixel.example.net/o.gif" width="1" height="1" alt=""/></div>`,
  })]);
  // 7c — Message volumineux : en-tête seul, contenu à télécharger
  add("pro", "inbox", [msg({ subject: d("bigfile.subject"), from: ["Studio Lumière", "rushes@studio-lumiere.fr"], to: [proMe], at: 300, read: false, oversize: 180 * 1024 * 1024 })]);
  // 8 — Hebdo Rust (pro, newsletter, HTML sans image distante)
  add("pro", "inbox", [msg({
    subject: d("rust.subject"), from: ["Hebdo Rust France", "hello@rust-france.org"], to: [proMe], at: 600, list: true, text: d("rust.body"),
  })]);
  // 9 — RH (pro, lu)
  add("pro", "inbox", [msg({ subject: d("review.subject"), from: ["Julie Moreau", "julie.moreau@atelier-nord.fr"], to: [proMe], at: 2900, text: d("review.body") })]);
  // 10 — Alerte sécurité (pro)
  add("pro", "inbox", [msg({ subject: d("security.subject"), from: [d("senders.security"), "no-reply@atelier-nord.fr"], to: [proMe], at: 4300, text: d("security.body") })]);
  // 11 — Maman (perso, lu)
  add("perso", "inbox", [
    msg({ subject: d("sunday.subject"), from: [d("senders.mom"), "maman@example.org"], to: [persoMe], at: 1900, text: d("sunday.m1") }),
    msg({ subject: d("sunday.re"), from: ["Alex Morel", "alex.morel@example.com"], to: [[d("senders.mom"), "maman@example.org"]], at: 1850, text: d("sunday.m2") }),
  ]);
  // 12 — Photos (perso, PJ image, non lu)
  {
    const m = msg({ subject: d("photos.subject"), from: ["Lucas Petit", "lucas.petit@gmail.com"], to: [persoMe], at: 270, read: false, text: d("photos.body") });
    add("perso", "inbox", [m], [att(m.id, "sommet-vosges.jpg", "image/jpeg", 3_450_000), att(m.id, "pique-nique.jpg", "image/jpeg", 2_870_000)]);
  }
  // 13 — Voyage (perso, suivi)
  {
    const m = msg({ subject: d("lisbon.subject"), from: ["Airbnb", "automated@airbnb.com"], to: [persoMe], at: 4800, auto: true, text: d("lisbon.body") });
    add("perso", "inbox", [m], [att(m.id, "Confirmation-Lisbonne.pdf", "application/pdf", 156_000)], true);
  }
  // 14 — Banque (perso, notif)
  add("perso", "inbox", [msg({ subject: d("statement.subject"), from: ["Crédit Mutuel", "ne-pas-repondre@creditmutuel.fr"], to: [persoMe], at: 7200, text: d("statement.body") })]);
  // 15 — Figma (perso)
  add("perso", "inbox", [msg({ subject: d("figma.subject"), from: ["Figma", "no-reply@figma.com"], to: [persoMe], at: 95, read: false, text: d("figma.body") })]);
  // Archive / envoyés pour peupler les dossiers
  add("pro", "archive", [msg({ subject: d("notes.subject"), from: ["Camille Laurent", "camille.laurent@atelier-nord.fr"], to: [proMe], at: 9800, text: d("notes.body") })]);
  add("pro", "sent", [msg({ subject: d("planning.subject"), from: ["Alex Morel", "alex@atelier-nord.fr"], to: [["Julie Moreau", "julie.moreau@atelier-nord.fr"]], at: 3100, text: d("planning.body") })]);
  void me1;
  TEMPLATES[0] = { id: 1, name: d("template.name"), subject: d("template.subject"), bodyHtml: d("template.body") };
}
seed();
i18next.on("languageChanged", seed);

// ───────────── Implémentation du Backend ─────────────


const lastMessage = (t: MockThread) => t.messages[t.messages.length - 1];
/** Boîte intelligente : catégorie du dernier message, comme le moteur. */
const categoryOf = (t: MockThread) => {
  const last = lastMessage(t);
  return classify({ fromAddr: last.fromAddr, list: last.unsubscribe !== null || !!last.list, auto: !!last.auto });
};
function summarize(t: MockThread): ThreadSummary {
  const last = lastMessage(t);
  const names: string[] = [];
  for (const m of t.messages) {
    const n = m.fromName ?? m.fromAddr;
    if (!names.includes(n)) names.push(n);
  }
  return {
    id: t.id,
    accountId: t.accountId,
    subject: t.messages[0].subject.replace(/^(re|fwd?|tr):\s*/i, ""),
    snippet: (last.bodyText ?? htmlToText(last.bodyHtml ?? "")).split(/\n>/)[0].replace(/\s+/g, " ").trim().slice(0, 160),
    lastMessageAt: last.date,
    messageCount: t.messages.length,
    unreadCount: t.messages.filter((m) => !m.isRead).length,
    isStarred: t.starred,
    isPinned: !!t.pinned,
    hasAttachments: t.attachments.length > 0,
    fromName: last.fromName,
    fromAddr: last.fromAddr,
    participants: names.slice(0, 4).join(", "),
    folderId: last.folderId, // dossier du dernier message, comme le moteur
    reminderKind: t.reminder?.kind ?? null,
    reminderDue: t.reminder?.due ?? null,
    reminderFired: t.reminder?.fired ?? null,
    category: categoryOf(t),
  };
}
const htmlToText = (html: string) => html.replace(/<style[\s\S]*?<\/style>/gi, "").replace(/<[^>]+>/g, " ");

const folders = (): FolderRow[] =>
  ACCOUNTS.flatMap((a) =>
    ROLES.map((role) => {
      const inRole = T.filter((t) => t.accountId === a.id && t.role === role);
      return {
        id: folderId(a.id, role), accountId: a.id, path: role.toUpperCase(), name: roleName(role), role,
        unreadCount: inRole.reduce((n, t) => n + t.messages.filter((m) => !m.isRead).length, 0),
        totalCount: inRole.reduce((n, t) => n + t.messages.length, 0),
        parentId: null,
      };
    }),
  );

/** Rôle d'un dossier de la démo d'après son identifiant (`folderId`) ; `undefined` : dossier inconnu (archives locales). */
const ROLE_OF_FOLDER = new Map<number, FolderRole>(["pro", "perso"].flatMap((a) => ROLES.map((r) => [folderId(a, r), r] as const)));
const roleOfFolder = (id: number | null): FolderRole | undefined => (id === null ? undefined : ROLE_OF_FOLDER.get(id));
/** Dossiers où la conversation a des messages (comme le moteur) : ceux de ses messages, sinon son dossier. */
const folderIdsOf = (t: MockThread) => new Set<number | null>(t.messages.length ? t.messages.map((m) => m.folderId) : [folderId(t.accountId, t.role)]);
const rolesOf = (t: MockThread) => new Set([...folderIdsOf(t)].map((id) => roleOfFolder(id) ?? t.role));

const searchable = (t: MockThread, m: DetailMessage, i: number): SearchableMessage => {
  const role = roleOfFolder(m.folderId) ?? t.role;
  const last = i === t.messages.length - 1; // l'indicateur « suivi » et les pièces jointes sont portés par le dernier message
  return {
    subject: m.subject, fromName: m.fromName, fromAddr: m.fromAddr, to: m.to, cc: m.cc, date: m.date,
    body: m.bodyText ?? htmlToText(m.bodyHtml ?? ""), isRead: m.isRead, isStarred: last && t.starred,
    hasAttachments: last && t.attachments.some((a) => !a.isInline || a.filename),
    folderRole: role, folderName: roleName(role),
  };
};

/** Comme le moteur : bornes de pagination (`Page::new` : 1 à 500, départ jamais négatif). */
const page = (q: ThreadQuery) => {
  const limit = Math.min(500, Math.max(1, q.limit ?? 100));
  const offset = Math.max(0, q.offset ?? 0);
  return [offset, offset + limit] as const;
};

export function listThreads(q: ThreadQuery): ThreadSummary[] {
  const spec = q.query?.trim() ? parseSearch(q.query) : undefined;
  const matches = spec && compileSpec(spec);
  return T.filter((t) => {
    if (q.folderId !== undefined && !folderIdsOf(t).has(q.folderId)) return false;
    if (q.role && !rolesOf(t).has(q.role)) return false;
    // Une recherche couvre aussi les archives locales, quel que soit le compte choisi.
    if (q.accountId && t.accountId !== q.accountId && !(spec && t.accountId === "local")) return false;
    if (q.starredOnly && !t.starred) return false;
    if (q.unreadOnly && !t.messages.some((m) => !m.isRead)) return false;
    if (q.withAttachments && t.attachments.length === 0) return false;
    if (q.category && categoryOf(t) !== q.category) return false;
    const pending = t.reminder && t.reminder.fired === undefined;
    if (q.remindersOnly && !pending) return false;
    if (!q.remindersOnly && !spec && pending && t.reminder?.kind === "snooze") return false;
    // Une conversation correspond si l'un de ses messages satisfait tous les critères.
    if (matches && !t.messages.some((m, i) => matches(searchable(t, m, i)))) return false;
    return true;
  })
    .map(summarize)
    // Comme le moteur : les épinglées, puis les conversations revenues (rappel échu), puis la plus récente (texte, comme SQLite), à égalité l'identifiant le plus grand.
    .sort((a, b) => Number(b.isPinned) - Number(a.isPinned) || Number(b.reminderFired !== null) - Number(a.reminderFired !== null) || (a.lastMessageAt < b.lastMessageAt ? 1 : a.lastMessageAt > b.lastMessageAt ? -1 : 0) || b.id - a.id)
    .slice(...page(q));
}

const find = (id: number) => {
  const t = T.find((x) => x.id === id);
  if (!t) throw new Error(i18next.t("demo:threadNotFound", { id }));
  return t;
};

export const demoBackend: Backend = {
  demo: true,
  can: { manageAccounts: false, serverDrafts: false },
  listAccounts: () => delay(structuredClone(ACCOUNTS), 60),
  listFolders: () => delay(folders(), 60),
  listThreads: (q) => delay(listThreads(q)),
  getThread: (id) => {
    const t = find(id);
    const detail: ThreadDetail = { id: t.id, accountId: t.accountId, subject: summarize(t).subject, isStarred: t.starred, messages: structuredClone(t.messages), attachments: structuredClone(t.attachments) };
    return delay(detail, 90);
  },
  setRead: (id, read) => {
    find(id).messages.forEach((m) => (m.isRead = read));
    return delay(undefined, 80);
  },
  setReminder: (id, kind, due) => {
    find(id).reminder = { kind, due };
    return delay(undefined, 80);
  },
  clearReminder: (id) => {
    delete find(id).reminder;
    return delay(undefined, 80);
  },
  setStarred: (id, starred) => {
    find(id).starred = starred;
    return delay(undefined, 80);
  },
  setPinned: (ids, pinned) => {
    ids.forEach((id) => (find(id).pinned = pinned));
    return delay(undefined, 80);
  },
  moveThread: (id, _folderId, to) => {
    // Comme le moteur : les messages changent de dossier (la conversation se retrouve là où sont ses messages).
    const t = find(id);
    t.role = to;
    t.messages.forEach((m) => (m.folderId = folderId(t.accountId, to)));
    return delay(undefined, 200);
  },
  deleteThread: (id) => {
    T.splice(T.indexOf(find(id)), 1);
    return delay(undefined, 200);
  },
  emptyFolder: (id) => {
    for (let i = T.length - 1; i >= 0; i--) if (id === folderId(T[i].accountId, T[i].role)) T.splice(i, 1);
    return delay(undefined, 300);
  },
  confirm: (message) => Promise.resolve(window.confirm(message)),
  // Approximation de la démo (deux derniers libellés) : le moteur utilise la liste des suffixes publics.
  registrableDomain: (host) => Promise.resolve(host.split(".").slice(-2).join(".")),
  syncNow: () => delay(undefined, 600),
  addAccount: () => Promise.reject(new Error(t("demo:unavailable"))),
  addOAuthAccount: () => Promise.reject(new Error(t("demo:unavailable"))),
  reconnectOAuthAccount: () => Promise.reject(new Error(t("demo:unavailable"))),
  convertAccountToApi: () => Promise.reject(new Error(t("demo:unavailable"))),
  detectServers: (email) => {
    const domain = email.split("@")[1]?.toLowerCase() ?? "";
    const tls = (host: string, port: number) => ({ host, port, security: "tls" as const });
    const oauth = domain === "gmail.com" ? ("google" as const) : domain === "outlook.com" ? ("microsoft" as const) : null;
    // Fournisseurs à mot de passe d'application : l'aide du formulaire d'ajout s'y voit aussi en démo.
    const known = ({ "icloud.com": "icloud", "yahoo.com": "yahoo", "fastmail.com": "fastmail" } as Record<string, Provider>)[domain];
    return delay<Detected>(
      oauth
        ? { provider: oauth === "google" ? "gmail" : "outlook", imap: tls(`imap.${domain}`, 993), smtp: tls(`smtp.${domain}`, 465), username: email, oauth, source: "builtin", password: oauth === "google" ? "app" : "refused" }
        : { provider: known ?? "imap", imap: tls(`imap.${domain}`, 993), smtp: tls(`smtp.${domain}`, 465), username: email, oauth: null, source: known ? "builtin" : "guess", password: known ? "app" : "account" },
      150,
    );
  },
  // Comme le moteur : un message demandé signé ou chiffré ne part jamais en clair si une clé manque.
  sendEmail: (accountId, message) => demoSeal(accountId, message).then(() => delay("sent" as const, 400)),
  saveDraft: () => delay(undefined, 150),
  deleteDraft: () => delay(undefined, 100),
  openDraft: () => Promise.reject(new Error(t("demo:unavailable"))),
  suggestContacts: (_account, query) => {
    const q = query.toLowerCase();
    // Les fiches du carnet d'abord (avec leur nom), puis les adresses vues : comme le moteur.
    const seen = new Map<string, { name: string | null; address: string }>(demoCardAddresses(q).map((a) => [a.address, a]));
    const others: { name: string | null; address: string }[] = [];
    for (const t of T) for (const m of t.messages) if (!seen.has(m.fromAddr) && !others.some((a) => a.address === m.fromAddr)) others.push({ name: m.fromName, address: m.fromAddr });
    const extra = others.filter((a) => a.address.includes(q) || a.name?.toLowerCase().includes(q));
    return delay([...seen.values(), ...extra].slice(0, 8), 60);
  },
  ...demoContacts,
  ...demoCalendar,
  ...demoSyncAccounts,
  oauthStatus: () => delay({ google: false, microsoft: false }, 10),
  setOAuthClient: () => Promise.reject(new Error(t("demo:unavailable"))),
  clearOAuthClient: () => Promise.resolve(),
  archiveLocal: () => Promise.reject(new Error(t("demo:unavailable"))),
  moveThreadToFolder: () => Promise.reject(new Error(t("demo:unavailable"))), // la démo n'a pas de dossiers personnels
  copyThreadToFolder: () => Promise.reject(new Error(t("demo:unavailable"))),
  importPick: () => Promise.resolve(null),
  importRun: () => Promise.reject(new Error(t("demo:unavailable"))),
  exportPick: () => Promise.resolve(null),
  exportFolder: () => Promise.reject(new Error(t("demo:unavailable"))),
  createFolder: () => Promise.reject(new Error(t("demo:unavailable"))),
  renameFolder: () => Promise.reject(new Error(t("demo:unavailable"))),
  deleteFolder: () => Promise.reject(new Error(t("demo:unavailable"))),
  unsubscribe: () => delay(undefined, 300),
  setBadge: () => Promise.resolve(),
  setAccountSignature: (id, signature) => {
    const a = ACCOUNTS.find((x) => x.id === id);
    if (a) a.signature = signature;
    return delay(undefined, 60);
  },
  setAccountCopySent: (id, on) => {
    const a = ACCOUNTS.find((x) => x.id === id);
    if (a) a.copySent = on;
    return delay(undefined, 60);
  },
  scheduleSend: async (accountId, message, sendAt) => {
    await demoSeal(accountId, message);
    const id = Math.max(0, ...QUEUE.map((q) => q.id)) + 1;
    QUEUE.push({ id, accountId, message, sendAt });
    return delay(id, 60);
  },
  listScheduled: () => delay(QUEUE.map((q) => ({ id: q.id, accountId: q.accountId, sendAt: q.sendAt, subject: q.message.subject, to: q.message.to, status: "pending" as const, error: null, outbox: false })), 40),
  cancelScheduled: (id) => {
    const i = QUEUE.findIndex((q) => q.id === id);
    if (i < 0) return Promise.reject(new Error(t("demo:sendNotFound")));
    return delay(QUEUE.splice(i, 1)[0].message, 40);
  },
  sendScheduledNow: (id) => {
    const i = QUEUE.findIndex((q) => q.id === id);
    if (i >= 0) QUEUE.splice(i, 1);
    return delay(undefined, 200);
  },
  addIdentity: (accountId, name, email) => {
    const a = ACCOUNTS.find((x) => x.id === accountId);
    const address = email.trim();
    // Mêmes refus que le moteur : adresse invalide, et alias déjà présent sur le compte (casse ignorée).
    if (!isEmail(address)) return Promise.reject(new Error(t("demo:invalidAddress", { email: address })));
    if (a?.identities.some((i) => sameAddr(i.email, address))) return Promise.reject(new Error(t("demo:aliasExists")));
    if (a) a.identities.push({ id: Math.max(0, ...ACCOUNTS.flatMap((x) => x.identities.map((i) => i.id))) + 1, name: name.trim(), email: address, signature: "" });
    return delay(undefined, 60);
  },
  removeIdentity: (accountId, id) => {
    const a = ACCOUNTS.find((x) => x.id === accountId);
    if (a) a.identities = a.identities.filter((i) => i.id !== id);
    return delay(undefined, 40);
  },
  setIdentitySignature: (accountId, id, signature) => {
    const i = ACCOUNTS.find((x) => x.id === accountId)?.identities.find((x) => x.id === id);
    if (i) i.signature = signature.trimEnd();
    return delay(undefined, 40);
  },
  listRules: () => delay(structuredClone(RULES), 40),
  saveRule: (r) => {
    if (!r.name.trim() || !r.query.trim()) return Promise.reject(new Error(t("demo:ruleRequired")));
    const id = r.id || Math.max(0, ...RULES.map((x) => x.id)) + 1;
    const i = RULES.findIndex((x) => x.id === id);
    if (i >= 0) RULES[i] = { ...r, id }; else RULES.push({ ...r, id });
    return delay(id, 60);
  },
  deleteRule: (id) => {
    const i = RULES.findIndex((x) => x.id === id);
    if (i >= 0) RULES.splice(i, 1);
    return delay(undefined, 40);
  },
  runRulesNow: () => delay(0, 200),
  sieveStatus: (accountId) => delay(sieveState(accountId), 150),
  sieveInstall: (accountId) => { SIEVE.add(accountId); return delay(sieveState(accountId), 300); },
  sieveRemove: (accountId) => { SIEVE.delete(accountId); return delay(sieveState(accountId), 200); },
  shareServices: () => delay([...SHARES], 40),
  shareAddKey: (kind, label, _apiKey, region, expiryDays) => addShare(kind, label, region, expiryDays),
  shareConnectNextcloud: (server, expiryDays) => addShare("nextcloud", `alex@${server.replace(/^https?:\/\//, "").replace(/\/.*$/, "")}`, null, expiryDays),
  shareConnectCloud: (kind) => addShare(kind, "alex.morel@example.com", null, DEFAULT_EXPIRY_DAYS),
  shareRemove: (id) => { SHARES.splice(SHARES.findIndex((s) => s.id === id), 1); return delay(undefined, 60); },
  shareSetExpiry: (id, expiryDays) => { const s = SHARES.find((x) => x.id === id); if (s) s.expiryDays = expiryDays; return delay(undefined, 40); },
  shareUpload: async (serviceId, uploadId, onProgress) => {
    const service = SHARES.find((s) => s.id === serviceId);
    if (!service) throw new Error("service not found");
    const names = [d("share.file")];
    const total = 248_000_000;
    for (let sent = 0; sent <= total; sent += total / 10) {
      if (SHARE_CANCELLED.delete(uploadId)) throw new Error(t("errors:rust.share.cancelled"));
      onProgress({ names, sent, total });
      await delay(undefined, 150);
    }
    const expiresAt = linkExpires(service.kind) ? Math.floor(Date.now() / 1000) + service.expiryDays * 86_400 : null;
    return { url: "https://cloud.atelier-nord.fr/s/Xk3pQ9demo", names, size: total, expiresAt };
  },
  shareCancel: (uploadId) => { SHARE_CANCELLED.add(uploadId); return delay(undefined, 10); },
  listTemplates: () => delay([...TEMPLATES].sort((a, b) => a.name.localeCompare(b.name)), 40),
  saveTemplate: (t) => {
    const i = TEMPLATES.findIndex((x) => x.name.toLowerCase() === t.name.trim().toLowerCase());
    const saved = { ...t, name: t.name.trim(), id: i >= 0 ? TEMPLATES[i].id : Math.max(0, ...TEMPLATES.map((x) => x.id)) + 1 };
    if (i >= 0) TEMPLATES[i] = saved; else TEMPLATES.push(saved);
    return delay(saved, 60);
  },
  deleteTemplate: (id) => {
    const i = TEMPLATES.findIndex((x) => x.id === id);
    if (i >= 0) TEMPLATES.splice(i, 1);
    return delay(undefined, 40);
  },
  removeAccount: () => Promise.reject(new Error(t("demo:unavailable"))),
  openAttachment: () => delay(undefined, 60),
  attachmentSrc: () => DEMO_PHOTO,
  saveAttachments: () => delay(0, 60),
  dragAttachments: () => Promise.resolve(), // pas de fichier à glisser hors du navigateur
  inlineImages: () => delay({}, 10),
  // Comme le moteur : l'invitation qui nous est adressée rejoint l'agenda ; conflits : les événements qui la chevauchent.
  messageInvite: async (messageId, tz) => {
    const invite = INVITES.get(messageId);
    if (!invite?.start || !invite.end) return delay(null, 20);
    if (invite.eventId === null && invite.me && invite.replied !== "declined") invite.eventId = demoAddInvite(invite);
    const wall = (ms: number) => { const { day, minutes } = nowIn(tz, new Date(ms)); return wallAt(day, minutes); };
    const [from, to] = [wall(invite.start.at), wall(invite.end.at)];
    const around = await demoCalendar.calendarOccurrences(dayOf(from), addDays(dayOf(to), 1), tz);
    invite.conflicts = around.filter((o) => o.eventId !== invite.eventId && !o.allDay && o.start < to && o.end > from);
    return delay({ ...invite }, 20);
  },
  replyToInvite: async (messageId, reply) => {
    const invite = INVITES.get(messageId);
    if (invite) invite.replied = reply;
    if (invite?.eventId) await demoCalendar.respondToEvent(invite.eventId, reply, { subject: "", body: "" });
    if (invite && reply === "declined") invite.eventId = null;
    return delay(undefined);
  },
  addInviteToCalendar: (messageId) => {
    const invite = INVITES.get(messageId);
    if (!invite?.start) return Promise.reject(new Error(t("demo:unavailable")));
    invite.eventId ??= demoAddInvite(invite);
    return delay(invite.eventId);
  },
  openInvite: () => delay(undefined, 60),
  downloadMessage: (messageId) => {
    for (const t of T) for (const m of t.messages) if (m.id === messageId) { m.oversize = false; m.bodyText = d("bigfile.body"); }
    return delay(undefined, 700);
  },
  pgpListKeys: () => delay(PGP_KEYS.map((k) => ({ ...k })), 30),
  pgpImportKey: (armored) => {
    if (!armored.includes("-----BEGIN PGP")) return Promise.reject(new Error(t("errors:rust.pgp.invalid_key")));
    const key: PgpKeyInfo = { fingerprint: "0123456789ABCDEF0123456789ABCDEF01234567", userIds: [d("pgp.demoKey")], hasSecret: armored.includes("PRIVATE KEY"), revoked: false };
    if (!PGP_KEYS.some((k) => k.fingerprint === key.fingerprint)) PGP_KEYS.push(key);
    return delay({ ...key }, 80);
  },
  pgpImportPick: () => delay(null, 30),
  pgpDeleteKey: (fingerprint) => {
    const i = PGP_KEYS.findIndex((k) => k.fingerprint === fingerprint);
    if (i >= 0) PGP_KEYS.splice(i, 1);
    // Comme le moteur (suppression en cascade) : plus de décision ni de clé de signature pour cette clé.
    for (const list of [PGP_ACCEPT, PGP_SIGNING]) for (let j = list.length - 1; j >= 0; j--) if (list[j].fingerprint === fingerprint) list.splice(j, 1);
    return delay(undefined, 30);
  },
  pgpListAcceptances: () => delay(PGP_ACCEPT.map((a) => ({ ...a })), 20),
  pgpSetAcceptance: (fingerprint, email, decision) => {
    const key = PGP_KEYS.find((k) => k.fingerprint === fingerprint);
    if (!key || !key.userIds.some((u) => u.toLowerCase().includes(`<${email.toLowerCase()}>`) || u.toLowerCase() === email.toLowerCase())) return Promise.reject(new Error(t("errors:rust.pgp.address_not_in_key", { address: email })));
    const hit = PGP_ACCEPT.find((a) => a.fingerprint === fingerprint && a.email === email.toLowerCase());
    if (hit) hit.decision = decision;
    else PGP_ACCEPT.push({ fingerprint, email: email.toLowerCase(), decision });
    return delay(undefined, 30);
  },
  pgpListSigningKeys: () => delay(PGP_SIGNING.map((s) => ({ ...s })), 20),
  pgpSetSigningKey: (accountId, email, fingerprint) => {
    const i = PGP_SIGNING.findIndex((s) => s.accountId === accountId && s.email === email.toLowerCase());
    if (i >= 0) PGP_SIGNING.splice(i, 1);
    if (fingerprint) {
      if (!PGP_KEYS.some((k) => k.fingerprint === fingerprint && k.hasSecret)) return Promise.reject(new Error(t("errors:rust.pgp.no_secret_key")));
      PGP_SIGNING.push({ accountId, email: email.toLowerCase(), fingerprint });
    }
    return delay(undefined, 30);
  },
  pgpRecipientKey: (email) => delay(PGP_ACCEPT.find((a) => a.email === email.toLowerCase() && a.decision !== "rejected")?.fingerprint ?? null, 20),
  pgpInspect: () => delay(null, 10),
  smimeInspect: () => delay(null, 10),
  smimeListCerts: () => delay([...SMIME_CERTS], 20),
  smimeImportPick: (password, protect) => {
    if (password !== "demo") return Promise.reject(new Error(t("demo:wrongPassword")));
    const c: SmimeCertInfo = { fingerprint: `DEMO${SMIME_CERTS.length}`, subject: "CN=Demo", emails: ["demo@example.org"], hasSecret: true, protected: protect, notBefore: 1_700_000_000, notAfter: 1_900_000_000, incompleteChain: false };
    SMIME_CERTS.push(c);
    return delay(c, 60);
  },
  smimeRecipientCert: (email) => delay(SMIME_CERTS.find((c) => c.emails.includes(email.toLowerCase()))?.fingerprint ?? null, 20),
  smimeDeleteCert: (fingerprint) => { SMIME_CERTS = SMIME_CERTS.filter((c) => c.fingerprint !== fingerprint); return delay(undefined, 20); },
  lockStatus: () => delay({ ...LOCK }, 20),
  unlockPassword: (password) => (password === "demo1234" ? ((LOCK.locked = false), delay(undefined, 200)) : Promise.reject(new Error(t("demo:wrongPassword")))),
  unlockSystem: () => ((LOCK.locked = false), delay(undefined, 300)),
  resetApp: () => ((LOCK.method = "off"), (LOCK.locked = false), delay(undefined, 200)),
  lockNow: () => ((LOCK.locked = true), delay(undefined, 20)),
  setLock: (method, timeoutSecs) => {
    Object.assign(LOCK, { method, timeoutSecs });
    return delay({ ...LOCK }, 100);
  },
  diskEncryption: () => delay<DiskEncryption>("on", 30),
  mcpInfo: () => delay<McpInfo>({ binaryPath: "/Applications/Envelope.app/Contents/MacOS/envelope-mcp", dbPath: "~/Library/Application Support/dev.envelope.app/envelope.db" }, 40),
};

import { pref } from "./pref";
import { t } from "./i18n";
import { timeText } from "./calendarRepeat";
import { asDate } from "./days";
import { atHour, dtf } from "./format";

import type { AlarmNotice } from "./bindings/AlarmNotice";
import type { SyncedPayload } from "./bindings/SyncedPayload";

/** Événement de synchro (aperçus de nouveaux messages : contenu non fiable, texte brut) : généré depuis Rust. */
export type { SyncedPayload };

// Ne pas déranger et zone de focus. Les modes du système (Concentration sur macOS, Assistant de concentration sur
// Windows) s'appliquent déjà à nos notifications, envoyées par le plugin officiel : ici, ce que le système ne sait pas
// (pause propre à Envelope, catégorie « Prioritaires » des messages). Réglages gardés dans le store (`notify`).

/** Heures calmes, chaque jour (`HH:MM`) ; la plage peut passer minuit. */
export type QuietHours = { on: boolean; from: string; to: string };
export type NotifyPrefs = {
  enabled: boolean;
  /** Fin de la pause (millisecondes), `Infinity` jusqu'à réactivation, `null` sans pause. */
  dnd: number | null;
  quiet: QuietHours;
  /** Zone de focus : seuls les messages « Prioritaires » notifient. */
  focus: boolean;
};
export type NotifyScope = "none" | "priority" | "all";

export function loadNotifyPrefs(): NotifyPrefs {
  const dnd = pref.get<string>("notify.dnd", "");
  let quiet: QuietHours = { on: false, from: "22:00", to: "07:00" };
  try {
    quiet = { ...quiet, ...JSON.parse(pref.get("notify.quiet", "{}")) };
  } catch { /* réglage illisible : valeurs par défaut */ }
  return {
    enabled: pref.get<string>("notifications", "on") === "on",
    dnd: dnd === "forever" ? Infinity : Number(dnd) || null,
    quiet,
    focus: pref.get<string>("notify.focus", "off") === "on",
  };
}
export function saveNotifyPrefs(p: NotifyPrefs) {
  pref.set("notifications", p.enabled ? "on" : "off");
  pref.set("notify.dnd", p.dnd === null ? "" : p.dnd === Infinity ? "forever" : String(p.dnd));
  pref.set("notify.quiet", JSON.stringify(p.quiet));
  pref.set("notify.focus", p.focus ? "on" : "off");
}

/** Pause en cours (fin, ou `Infinity`) ; `null` si aucune ou déjà finie. */
export const dndUntil = (p: NotifyPrefs, now = Date.now()) => (p.dnd !== null && p.dnd > now ? p.dnd : null);

/** Prochain 8 h du matin (« jusqu'à demain matin ») ; 8 h aujourd'hui s'il n'est pas encore passé. */
export function nextMorning(now = new Date()): number {
  const today = atHour(now, 0, 8).getTime();
  return today > now.getTime() ? today : atHour(now, 1, 8).getTime();
}

const minutes = (hhmm: string) => {
  const m = /^(\d{2}):(\d{2})$/.exec(hhmm);
  return m ? Number(m[1]) * 60 + Number(m[2]) : null;
};
export function inQuietHours(q: QuietHours, now = new Date()): boolean {
  const from = minutes(q.from), to = minutes(q.to);
  if (!q.on || from === null || to === null || from === to) return false;
  const m = now.getHours() * 60 + now.getMinutes();
  return from < to ? m >= from && m < to : m >= from || m < to;
}

/** Ce qui peut notifier maintenant : rien (désactivé, pause, heures calmes), les prioritaires, ou tout. */
export function notifyScope(p: NotifyPrefs, now = new Date()): NotifyScope {
  if (!p.enabled || dndUntil(p, now.getTime()) !== null || inQuietHours(p.quiet, now)) return "none";
  return p.focus ? "priority" : "all";
}

const clip = (s: string, n: number) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);

/** Titre et corps de la notification : un message → expéditeur + objet ; plusieurs → récapitulatif. */
export function notificationText(p: Pick<SyncedPayload, "fresh" | "freshTotal">, hidden = false): { title: string; body: string } | null {
  if (!p.freshTotal) return null;
  // Application verrouillée : ni expéditeur ni objet sur l'écran (le moteur n'en envoie d'ailleurs pas).
  if (hidden) return { title: "Envelope", body: t("notify:newMessages", { count: p.freshTotal }) };
  if (!p.fresh.length) return null;
  if (p.freshTotal === 1) {
    const [m] = p.fresh;
    return { title: clip(m.from, 60), body: clip(m.subject.trim() || t("list:noSubject"), 120) };
  }
  const senders = [...new Set(p.fresh.map((m) => m.from))].map((s) => clip(s, 30));
  const more = p.freshTotal - senders.length;
  return { title: t("notify:newMessages", { count: p.freshTotal }), body: clip(more > 0 ? t("notify:withOthers", { names: senders.join(", "), count: more }) : senders.join(", "), 140) };
}

/** Envoie une notification native (plugin officiel) ; lève une erreur si le système la refuse. */
export async function sendNative(msg: { title: string; body: string }) {
  const { isPermissionGranted, requestPermission, sendNotification } = await import("@tauri-apps/plugin-notification");
  if (!(await isPermissionGranted()) && (await requestPermission()) !== "granted") throw new Error(t("notify:denied"));
  sendNotification(msg);
}

/** Messages à notifier selon la portée : zone de focus, les prioritaires et leur total (les aperçus sont plafonnés). */
export const inScope = (p: SyncedPayload, scope: NotifyScope): Pick<SyncedPayload, "fresh" | "freshTotal"> =>
  scope === "priority" ? { fresh: p.fresh.filter((m) => m.priority), freshTotal: p.freshPriority } : p;

/** Nouveau message : notification seulement si l'application n'est pas au premier plan, et selon les réglages
 *  (pause, heures calmes, zone de focus : les prioritaires seulement). */
export async function notifyNewMail(p: SyncedPayload, prefs: NotifyPrefs, locked = false) {
  const scope = notifyScope(prefs);
  if (scope === "none" || document.hasFocus()) return;
  const msg = notificationText(inScope(p, scope), locked);
  if (!msg) return;
  try {
    await sendNative(msg);
  } catch (e) {
    console.warn("notification impossible :", e); // sans conséquence pour l'utilisateur
  }
}

/** Texte du rappel d'un événement (heures murales de cet ordinateur) ; verrouillé : ni titre ni lieu. */
export function alarmMessage(n: AlarmNotice): { title: string; body: string } {
  const when = n.allDay
    ? t("notify:eventAllDay", { date: dtf({ weekday: "long", day: "numeric", month: "long", timeZone: "UTC" }).format(asDate(n.start)) })
    : t("notify:eventAt", { time: timeText(n.start) });
  if (n.summary === null) return { title: "Envelope", body: t("notify:eventReminder") };
  return { title: clip(n.summary || t("calendar:noTitle"), 80), body: clip(n.location ? `${when} · ${n.location}` : when, 140) };
}

/** Rappel d'un événement : notification du système (même application au premier plan, où elle s'ajoute à un
 *  message dans la fenêtre), selon la pause et les heures calmes. */
export async function notifyAlarm(n: AlarmNotice, prefs: NotifyPrefs, inApp: (text: string) => void) {
  if (notifyScope(prefs) === "none") return;
  const msg = alarmMessage(n);
  if (document.hasFocus()) inApp(`${msg.title} — ${msg.body}`);
  try {
    await sendNative(msg);
  } catch (e) {
    console.warn("notification impossible :", e); // sans conséquence pour l'utilisateur
  }
}

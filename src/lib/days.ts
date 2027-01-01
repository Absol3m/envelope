/** Dates civiles (`AAAA-MM-JJ`) et heures murales (`AAAA-MM-JJTHH:MM`) de l'agenda. Le moteur rend les occurrences
 *  déjà converties dans le fuseau d'affichage : ici, aucun fuseau, seulement un calendrier (calculs en UTC pour
 *  échapper aux changements d'heure de la machine). */

import { pref } from "./pref";

export type Day = string;

const DAY_MS = 86_400_000;

const toMs = (d: Day) => Date.UTC(+d.slice(0, 4), +d.slice(5, 7) - 1, +d.slice(8, 10));
const fromMs = (ms: number): Day => new Date(ms).toISOString().slice(0, 10);

/** Date `Date` à minuit UTC : à formater avec `timeZone: "UTC"`. */
export const asDate = (d: Day) => new Date(toMs(d));
export const addDays = (d: Day, n: number) => fromMs(toMs(d) + n * DAY_MS);
export const diffDays = (from: Day, to: Day) => Math.round((toMs(to) - toMs(from)) / DAY_MS);
/** 0 = dimanche … 6 = samedi. */
export const weekday = (d: Day) => new Date(toMs(d)).getUTCDay();
export const startOfMonth = (d: Day) => `${d.slice(0, 7)}-01`;
export const startOfWeek = (d: Day, firstDay: number) => addDays(d, -((weekday(d) - firstDay + 7) % 7));

/** Même jour du mois `n` mois plus tard (ramené au dernier jour si le mois est plus court). */
export function addMonths(d: Day, n: number): Day {
  const first = new Date(Date.UTC(+d.slice(0, 4), +d.slice(5, 7) - 1 + n, 1));
  const last = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0)).getUTCDate();
  first.setUTCDate(Math.min(+d.slice(8, 10), last));
  return fromMs(first.getTime());
}

/** Jour d'une heure murale (`AAAA-MM-JJTHH:MM` ou `AAAA-MM-JJ`). */
export const dayOf = (at: string): Day => at.slice(0, 10);
/** Minutes depuis minuit d'une heure murale (0 pour une date seule). */
export const minutesOf = (at: string) => (at.length > 10 ? +at.slice(11, 13) * 60 + +at.slice(14, 16) : 0);
const pad = (n: number) => String(n).padStart(2, "0");
/** Heure murale `AAAA-MM-JJTHH:MM` d'un jour et de minutes depuis minuit (au-delà : jours suivants, en deçà : précédents). */
export function wallAt(day: Day, minutes: number): string {
  const m = ((minutes % 1440) + 1440) % 1440;
  return `${addDays(day, Math.floor(minutes / 1440))}T${pad(Math.floor(m / 60))}:${pad(m % 60)}`;
}
/** Minutes de `a` à `b` (heures murales ou dates). */
export const wallDiff = (a: string, b: string) => diffDays(dayOf(a), dayOf(b)) * 1440 + minutesOf(b) - minutesOf(a);
export const addMinutes = (at: string, n: number) => wallAt(dayOf(at), minutesOf(at) + n);

/** Date et heure murale courantes dans ce fuseau. */
export function nowIn(tz: string, now = new Date()): { day: Day; minutes: number } {
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat("en-US", { timeZone: tz, year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23" })
      .formatToParts(now)
      .map((p) => [p.type, p.value]),
  );
  return { day: `${parts.year}-${parts.month}-${parts.day}`, minutes: +parts.hour * 60 + +parts.minute };
}

/** Fuseau de la machine (nom IANA). */
export const systemTimeZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
let zones: string[] | undefined;
/** Fuseaux connus du moteur JavaScript (noms IANA), lus une fois. */
export function timeZones(): string[] {
  if (!zones) {
    try { zones = Intl.supportedValuesOf("timeZone"); } catch { zones = [systemTimeZone()]; }
  }
  return zones;
}
/** Fuseau d'affichage de l'agenda : celui de la machine, sauf choix contraire (réglage `calendar.tz`). */
export const calendarTz = () => pref.get("calendar.tz", "") || systemTimeZone();

/** Premier jour de la semaine de la langue (0 = dimanche, 1 = lundi…) ; lundi si le navigateur ne le dit pas. */
export function firstDayOfWeek(locale: string): number {
  try {
    const loc = new Intl.Locale(locale) as Intl.Locale & { getWeekInfo?: () => { firstDay: number }; weekInfo?: { firstDay: number } };
    const first = loc.getWeekInfo?.().firstDay ?? loc.weekInfo?.firstDay;
    return first === undefined ? 1 : first % 7;
  } catch {
    return 1;
  }
}

// Agenda de la boîte de démonstration : quelques événements placés autour d'aujourd'hui (répétitions comprises), en
// mémoire. Les occurrences sont rendues comme le moteur les rend (heure murale, `to` exclu) ; textes dans
// `demo.json › calendar`.
import type { Backend, Calendar, EventDetail, EventOccurrence } from "./api";
import { addDays, diffDays, nowIn, startOfWeek, systemTimeZone, weekday, type Day } from "./days";
import { t } from "./i18n";
import { delay } from "./mockDelay";

const c = (key: string) => t(`demo:calendar.${key}`);

/** `key` : nom traduit (suit la langue) tant qu'il n'est pas renommé. */
const CALENDARS: (Calendar & { key?: string })[] = [
  { id: 1, syncAccountId: null, name: null, color: "#3b82f6", visible: true, readOnly: false, deletable: false, count: 0 },
  { id: 2, syncAccountId: null, name: null, key: "personal", color: "#ec4899", visible: true, readOnly: false, deletable: true, count: 0 },
];
let nextCalendar = 3;

/** Événement de démonstration : ses occurrences pour un jour donné (décalage en jours depuis le lundi de la semaine
 *  courante, jour de la semaine 0-6). */
interface DemoEvent {
  id: number;
  calendarId: number;
  key: string;
  location?: string;
  /** Heures murales `HH:MM`, ou journée(s) entière(s) (`days` : durée). */
  time?: [string, string];
  days?: number;
  recurring?: boolean;
  on(offset: number, wd: number): boolean;
}

const EVENTS: DemoEvent[] = [
  { id: 1, calendarId: 1, key: "standup", time: ["09:30", "09:45"], recurring: true, on: (_o, wd) => wd >= 1 && wd <= 5 },
  { id: 2, calendarId: 1, key: "planning", time: ["10:00", "11:30"], location: "Salle Lumière", recurring: true, on: (o) => o % 14 === 0 },
  { id: 3, calendarId: 1, key: "review", time: ["14:00", "15:00"], on: (o) => o === 1 },
  { id: 4, calendarId: 2, key: "lunch", time: ["12:30", "13:45"], location: "Café des Arts", on: (o) => o === 3 },
  { id: 5, calendarId: 1, key: "oneOnOne", time: ["15:00", "16:00"], recurring: true, on: (_o, wd) => wd === 5 },
  { id: 6, calendarId: 1, key: "vendor", time: ["15:30", "16:30"], on: (o) => o === 4 },
  { id: 7, calendarId: 1, key: "conference", days: 3, location: "Lyon", on: (o) => o === 9 },
  { id: 8, calendarId: 2, key: "dentist", time: ["08:30", "09:15"], on: (o) => o === 15 },
  { id: 9, calendarId: 2, key: "birthday", days: 1, recurring: true, on: (o) => o === 5 },
  { id: 10, calendarId: 2, key: "yoga", time: ["18:30", "19:30"], recurring: true, on: (_o, wd) => wd === 2 },
];

/** Lundi de la semaine courante (les décalages des événements en partent). */
const monday = () => startOfWeek(nowIn(systemTimeZone()).day, 1);

function occurrencesOn(day: Day, base: Day): EventOccurrence[] {
  const offset = diffDays(base, day);
  return EVENTS.filter((e) => CALENDARS.some((k) => k.id === e.calendarId && k.visible) && e.on(offset, weekday(day))).map((e) => ({
    eventId: e.id,
    calendarId: e.calendarId,
    comp: 0,
    summary: c(e.key),
    location: e.location ?? null,
    start: e.time ? `${day}T${e.time[0]}` : day,
    end: e.time ? `${day}T${e.time[1]}` : addDays(day, e.days ?? 1),
    allDay: !e.time,
    recurring: !!e.recurring,
    cancelled: false,
  }));
}

export const demoCalendar: Pick<Backend, "calendars" | "createCalendar" | "updateCalendar" | "deleteCalendar" | "calendarOccurrences" | "eventDetail" | "deleteEvents" | "importIcs" | "exportIcs"> = {
  calendars: () => delay(CALENDARS.map(({ key, ...k }) => ({ ...k, name: key ? c(key) : k.name, count: EVENTS.filter((e) => e.calendarId === k.id).length }))),
  createCalendar: (name, color) => { const id = nextCalendar++; CALENDARS.push({ id, syncAccountId: null, name, color, visible: true, readOnly: false, deletable: true, count: 0 }); return delay(id); },
  updateCalendar: (id, name, color, visible) => {
    const k = CALENDARS.find((x) => x.id === id);
    if (k) Object.assign(k, name !== null && { name, key: undefined }, color !== null && { color }, visible !== null && { visible });
    return delay(undefined);
  },
  deleteCalendar: (id) => { CALENDARS.splice(CALENDARS.findIndex((k) => k.id === id), 1); return delay(undefined); },
  calendarOccurrences: (from, to) => {
    const base = monday();
    const out: EventOccurrence[] = [];
    // Journées entières de plusieurs jours : commencées avant la période, elles y débordent.
    for (let day = addDays(from, -7); day < to; day = addDays(day, 1)) out.push(...occurrencesOn(day, base).filter((o) => (o.allDay ? o.end > from : day >= from)));
    return delay(out.sort((a, b) => a.start.localeCompare(b.start)));
  },
  eventDetail: (id) => {
    const e = EVENTS.find((x) => x.id === id);
    if (!e) return Promise.reject(new Error(t("demo:unavailable")));
    const detail: EventDetail = {
      id, calendarId: e.calendarId, summary: c(e.key), location: e.location ?? null, description: e.key === "planning" ? c("planningNotes") : null, url: null,
      organizer: e.key === "review" ? { email: "camille.durand@atelier.fr", name: "Camille Durand" } : null,
      attendees: e.key === "review" ? [{ email: "camille.durand@atelier.fr", name: "Camille Durand", status: "accepted" }, { email: "julie.martin@agence.fr", name: "Julie Martin", status: "tentative" }] : [],
      repeat: e.recurring ? { freq: e.key === "birthday" ? "yearly" : "weekly", interval: e.key === "planning" ? 2 : 1, count: null, until: null, byDay: e.key === "standup" ? (["MO", "TU", "WE", "TH", "FR"] as const).map((day) => ({ nth: null, day })) : [], byMonthDay: [] } : null,
      timezone: e.time ? systemTimeZone() : null, readOnly: false,
    };
    return delay(detail);
  },
  deleteEvents: (ids) => { for (const id of ids) { const i = EVENTS.findIndex((e) => e.id === id); if (i >= 0) EVENTS.splice(i, 1); } return delay(undefined); },
  importIcs: () => Promise.resolve(null), // pas de sélecteur de fichiers dans le navigateur
  exportIcs: () => Promise.resolve(null),
};

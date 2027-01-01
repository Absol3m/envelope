// Agenda de la boîte de démonstration : quelques événements placés autour d'aujourd'hui (répétitions comprises), en
// mémoire, modifiables comme dans l'application (occurrence, suite ou série). Les occurrences sont rendues comme le
// moteur les rend (heure murale, `to` exclu) ; textes dans `demo.json › calendar`.
import type { Alarm, Attendee, Backend, Calendar, EventDetail, EventDraft, EventOccurrence, Invite, Person, Repeat, Weekday } from "./api";
import { nthOf, weekdayOf } from "./calendarRepeat";
import { addDays, dayOf, diffDays, nowIn, startOfWeek, systemTimeZone, wallAt, weekday, type Day } from "./days";
import { t } from "./i18n";
import { delay } from "./mockDelay";
import { ftsTerms, phraseIn, wordsOf } from "./searchSpec";

const c = (key: string) => t(`demo:calendar.${key}`);

/** `key` : nom traduit (suit la langue) tant qu'il n'est pas renommé. */
const CALENDARS: (Calendar & { key?: string })[] = [
  { id: 1, syncAccountId: null, name: null, color: "#3b82f6", visible: true, readOnly: false, deletable: false, count: 0 },
  { id: 2, syncAccountId: null, name: null, key: "personal", color: "#ec4899", visible: true, readOnly: false, deletable: true, count: 0 },
];
let nextCalendar = 3;

/** Compte de synchro de la démo (`mockSyncAccounts`) : un agenda vide (en lecture seule pour un abonnement). */
export function demoAccountCalendar(accountId: string, name: string, readOnly: boolean) {
  CALENDARS.push({ id: nextCalendar++, syncAccountId: accountId, name, color: "#10b981", visible: true, readOnly, deletable: false, count: 0 });
}

/** Compte retiré, ou agendas plus synchronisés : ses agendas et leurs événements disparaissent. */
export function demoDropAccountCalendars(accountId: string) {
  for (const k of CALENDARS.filter((x) => x.syncAccountId === accountId)) {
    for (let i = EVENTS.length - 1; i >= 0; i--) if (EVENTS[i].calendarId === k.id) EVENTS.splice(i, 1);
    CALENDARS.splice(CALENDARS.indexOf(k), 1);
  }
}

/** Occurrence modifiée seule (heures murales), ou supprimée ; par jour d'origine. */
type Exception = { start: string; end: string; summary: string } | "deleted";

interface DemoEvent {
  id: number;
  calendarId: number;
  /** Titre traduit tant qu'il n'est pas modifié. */
  key?: string;
  summary?: string;
  location?: string | null;
  description?: string | null;
  url?: string | null;
  /** Heures murales `HH:MM`, ou journée(s) entière(s) (`days` : durée). */
  time?: [string, string];
  days?: number;
  repeat: Repeat | null;
  /** Événements d'origine : jours où ils ont lieu (décalage depuis le lundi de la semaine courante, jour 0-6). */
  on?(offset: number, wd: number): boolean;
  /** Événements créés : premier jour. */
  first?: Day;
  /** Série coupée (« celle-ci et les suivantes ») : dernier jour. */
  until?: Day;
  alarms?: Alarm[];
  busy?: boolean;
  exceptions?: Record<Day, Exception>;
  organizer?: Person | null;
  attendees?: Attendee[];
}

/** Adresses des comptes de la démo. */
const MINE = ["alex@atelier-nord.fr", "alex.morel@example.com"];
const own = (e: DemoEvent) => !e.organizer || MINE.includes(e.organizer.email);

const weekly = (byDay: Weekday[] = [], interval = 1): Repeat => ({ freq: "weekly", interval, count: null, until: null, byDay: byDay.map((day) => ({ nth: null, day })), byMonthDay: [] });

const EVENTS: DemoEvent[] = [
  { id: 1, calendarId: 1, key: "standup", time: ["09:30", "09:45"], repeat: weekly(["MO", "TU", "WE", "TH", "FR"]), on: (_o, wd) => wd >= 1 && wd <= 5, alarms: [{ minutes: 5 }] },
  { id: 2, calendarId: 1, key: "planning", time: ["10:00", "11:30"], location: "Salle Lumière", repeat: weekly([], 2), on: (o) => (o + 7) % 14 === 0 },
  {
    id: 3, calendarId: 1, key: "review", time: ["14:00", "15:00"], repeat: null, on: (o) => o === 1, alarms: [{ minutes: 15 }],
    organizer: { email: "camille.durand@atelier.fr", name: "Camille Durand" },
    attendees: [{ email: "camille.durand@atelier.fr", name: "Camille Durand", status: "accepted" }, { email: "julie.martin@agence.fr", name: "Julie Martin", status: "tentative" }, { email: "alex@atelier-nord.fr", name: "Alex Morel", status: "needsAction" }],
  },
  { id: 4, calendarId: 2, key: "lunch", time: ["12:30", "13:45"], location: "Café des Arts", repeat: null, on: (o) => o === 3 },
  { id: 5, calendarId: 1, key: "oneOnOne", time: ["15:00", "16:00"], repeat: weekly(), on: (_o, wd) => wd === 5 },
  { id: 6, calendarId: 1, key: "vendor", time: ["15:30", "16:30"], repeat: null, on: (o) => o === 4 },
  { id: 7, calendarId: 1, key: "conference", days: 3, location: "Lyon", repeat: null, on: (o) => o === 9 },
  { id: 8, calendarId: 2, key: "dentist", time: ["08:30", "09:15"], repeat: null, on: (o) => o === 15 },
  { id: 9, calendarId: 2, key: "birthday", days: 1, repeat: { freq: "yearly", interval: 1, count: null, until: null, byDay: [], byMonthDay: [] }, on: (o) => o === 5 },
  { id: 10, calendarId: 2, key: "yoga", time: ["18:30", "19:30"], repeat: weekly(), on: (_o, wd) => wd === 2 },
];
let nextEvent = 11;

/** Lundi de la semaine courante (les décalages des événements d'origine en partent). */
const monday = () => startOfWeek(nowIn(systemTimeZone()).day, 1);

/** L'événement a-t-il (d'après sa règle) une occurrence ce jour-là ? Règle simplifiée : rythme, jours de la semaine,
 *  fin par date ou par nombre (mêmes réponses que le moteur : `calendar_occurrences.json`). */
function occursOn(e: DemoEvent, day: Day): boolean {
  if (e.until && day > e.until) return false;
  if (e.on) return e.on(diffDays(monday(), day), weekday(day));
  const first = e.first;
  if (!first || day < first) return false;
  const r = e.repeat;
  if (!r) return day === first;
  if (r.until && day > r.until) return false;
  if (!matches(r, first, day)) return false;
  if (r.count === null) return true;
  // Rang du jour dans la série : au-delà du nombre prévu, plus d'occurrence.
  let n = 0;
  for (let d = first; d <= day; d = addDays(d, 1)) if (matches(r, first, d) && ++n > r.count) return false;
  return true;
}

/** Le jour suit-il le rythme de la règle (sans ses bornes) ? */
function matches(r: Repeat, first: Day, day: Day): boolean {
  const months = (+day.slice(0, 4) - +first.slice(0, 4)) * 12 + (+day.slice(5, 7) - +first.slice(5, 7));
  switch (r.freq) {
    case "daily": return diffDays(first, day) % r.interval === 0;
    case "weekly": {
      const days = r.byDay.length ? r.byDay.map((d) => d.day) : [weekdayOf(first)];
      return days.includes(weekdayOf(day)) && Math.floor(diffDays(startOfWeek(first, 1), day) / 7) % r.interval === 0;
    }
    case "monthly": {
      if (months % r.interval !== 0) return false;
      // « Le 2e mardi », « le dernier vendredi » ; sinon, le même quantième (un mois qui ne l'a pas est sauté).
      const nth = r.byDay[0];
      if (!nth) return day.slice(8) === first.slice(8);
      const at = nthOf(day);
      return weekdayOf(day) === nth.day && (nth.nth === -1 ? at.last : at.nth === nth.nth);
    }
    case "yearly": return months % (12 * r.interval) === 0 && day.slice(8) === first.slice(8);
    default: return false;
  }
}

const summary = (e: DemoEvent) => e.summary ?? (e.key ? c(e.key) : "");

function occurrence(e: DemoEvent, start: string, end: string, rid: Day, title = summary(e)): EventOccurrence {
  return { eventId: e.id, calendarId: e.calendarId, comp: 0, summary: title, location: e.location ?? null, start, end, allDay: start.length === 10, recurring: !!e.repeat, cancelled: false, rid: e.repeat ? rid : null, invited: !own(e), busy: e.busy ?? !!e.time };
}

function occurrencesOn(day: Day): EventOccurrence[] {
  const out: EventOccurrence[] = [];
  for (const e of EVENTS) {
    if (!CALENDARS.some((k) => k.id === e.calendarId && k.visible)) continue;
    // Occurrences déplacées vers ce jour.
    for (const [rid, x] of Object.entries(e.exceptions ?? {})) if (x !== "deleted" && dayOf(x.start) === day) out.push(occurrence(e, x.start, x.end, rid, x.summary));
    if (!occursOn(e, day) || e.exceptions?.[day]) continue;
    out.push(occurrence(e, e.time ? `${day}T${e.time[0]}` : day, e.time ? `${day}T${e.time[1]}` : addDays(day, e.days ?? 1), day));
  }
  return out;
}

const find = (id: number) => EVENTS.find((x) => x.id === id);

/** Recherche de la démo : mêmes règles que le moteur (`calendar_occurrences.json › searches`), repliage de la
 *  recherche du courrier (`searchSpec.ts`). */
function search(query: string, today: Day): EventOccurrence[] {
  const terms = ftsTerms(query);
  if (!terms) return [];
  const found = new Set(EVENTS.filter((e) => {
    if (!CALENDARS.some((k) => k.id === e.calendarId && k.visible)) return false;
    const people = [e.organizer, ...(e.attendees ?? [])].flatMap((p) => (p ? [p.name ?? "", p.email] : []));
    const fields = [summary(e), e.location ?? "", e.description ?? "", ...people].map(wordsOf);
    return terms.every((t) => fields.some((f) => phraseIn(f, t)));
  }).map((e) => e.id));
  // Chaque jour des deux ans à venir (puis passés) n'est déplié qu'une fois pour tous les événements cherchés ; dans un
  // jour, la plus tôt (à venir) ou la plus tard (passé).
  const pick = (ids: Set<number>, step: 1 | -1) => {
    const out = new Map<number, EventOccurrence>();
    for (let i = 0, day = step === 1 ? today : addDays(today, -1); i < 732 && out.size < ids.size; i++, day = addDays(day, step)) {
      const list = occurrencesOn(day).filter((o) => ids.has(o.eventId)).sort((a, b) => step * a.start.localeCompare(b.start));
      for (const o of list) if (!out.has(o.eventId)) out.set(o.eventId, o);
    }
    return out;
  };
  const upcoming = pick(found, 1);
  const past = pick(new Set([...found].filter((id) => !upcoming.has(id))), -1);
  return [
    ...[...upcoming.values()].sort((a, b) => a.start.localeCompare(b.start)),
    ...[...past.values()].sort((a, b) => b.start.localeCompare(a.start)),
  ].slice(0, 50); // comme le moteur (`SEARCH_LIMIT`)
}
const missing = () => Promise.reject(new Error(t("demo:unavailable")));

/** Champs d'un brouillon (le premier jour est celui de son début) ; participants : ceux du brouillon (avec la réponse
 *  déjà donnée), ou ceux de `prev` pour une invitation reçue. */
function fromDraft(d: EventDraft, prev?: DemoEvent): Omit<DemoEvent, "id"> {
  const attendees = d.organizer
    ? d.attendees.map((p) => ({ ...p, status: prev?.attendees?.find((a) => a.email === p.email)?.status ?? ("needsAction" as const) }))
    : prev?.attendees;
  return {
    organizer: d.organizer ?? prev?.organizer ?? null, attendees,
    calendarId: d.calendarId, key: undefined, summary: d.summary, location: d.location, description: d.description, url: d.url,
    time: d.allDay ? undefined : [d.start.slice(11, 16), d.end.slice(11, 16)], days: d.allDay ? diffDays(d.start, d.end) : undefined,
    repeat: d.repeat, alarms: d.alarms, busy: d.busy, on: undefined, first: dayOf(d.start), until: undefined, exceptions: {},
  };
}

function add(d: EventDraft, prev?: DemoEvent): number {
  const id = nextEvent++;
  EVENTS.push({ id, ...fromDraft(d, prev) });
  return id;
}

/** Invitation de la démo ajoutée à l'agenda (comme le fait le moteur) : rend l'événement. */
export function demoAddInvite(i: Invite): number {
  const tz = systemTimeZone();
  const wall = (w: NonNullable<Invite["start"]>) => { const { day, minutes } = nowIn(tz, new Date(w.at)); return wallAt(day, minutes); };
  const [start, end] = [wall(i.start!), wall(i.end ?? i.start!)];
  const id = nextEvent++;
  EVENTS.push({
    id, calendarId: 1, summary: i.summary ?? "", location: i.location, time: [start.slice(11), end.slice(11)], repeat: i.recurring ? weekly() : null,
    first: dayOf(start), organizer: i.organizer, attendees: i.attendees.map((a) => ({ ...a, status: a.email === i.me && i.replied ? i.replied : a.status })), exceptions: {},
  });
  return id;
}

export const demoCalendar: Pick<Backend, "calendars" | "createCalendar" | "updateCalendar" | "deleteCalendar" | "calendarOccurrences" | "searchEvents" | "eventDetail" | "createEvent" | "updateEvent" | "deleteEvent" | "respondToEvent" | "importIcs" | "exportIcs"> = {
  calendars: () => delay(CALENDARS.map(({ key, ...k }) => ({ ...k, name: key ? c(key) : k.name, count: EVENTS.filter((e) => e.calendarId === k.id).length }))),
  createCalendar: (name, color) => { const id = nextCalendar++; CALENDARS.push({ id, syncAccountId: null, name, color, visible: true, readOnly: false, deletable: true, count: 0 }); return delay(id); },
  updateCalendar: (id, { name, color, visible }) => {
    const k = CALENDARS.find((x) => x.id === id);
    if (k) Object.assign(k, name !== null && { name, key: undefined }, color !== null && { color }, visible !== null && { visible });
    return delay(undefined);
  },
  deleteCalendar: (id) => { CALENDARS.splice(CALENDARS.findIndex((k) => k.id === id), 1); return delay(undefined); },
  calendarOccurrences: (from, to) => {
    const out: EventOccurrence[] = [];
    // Journées entières de plusieurs jours : commencées avant la période, elles y débordent.
    for (let day = addDays(from, -7); day < to; day = addDays(day, 1)) out.push(...occurrencesOn(day).filter((o) => (o.allDay ? o.end > from : day >= from)));
    return delay(out.sort((a, b) => a.start.localeCompare(b.start)));
  },
  searchEvents: (query, today) => delay(search(query, today)),
  eventDetail: (id) => {
    const e = find(id);
    if (!e) return missing();
    const detail: EventDetail = {
      id, calendarId: e.calendarId, summary: summary(e), location: e.location ?? null,
      description: e.description !== undefined ? e.description : e.key === "planning" ? c("planningNotes") : null, url: e.url ?? null,
      organizer: e.organizer ?? null, attendees: e.attendees ?? [],
      repeat: e.repeat, timezone: e.time ? systemTimeZone() : null, alarms: e.alarms ?? [], busy: e.busy ?? !!e.time, readOnly: false,
      own: own(e), me: own(e) ? null : e.attendees?.find((a) => MINE.includes(a.email))?.email ?? null,
    };
    return delay(detail);
  },
  createEvent: (draft) => delay(add(draft)),
  updateEvent: (id, rid, scope, draft) => {
    const e = find(id);
    if (!e) return missing();
    if (rid && scope === "this") {
      e.exceptions = { ...e.exceptions, [rid]: { start: draft.start, end: draft.end, summary: draft.summary } };
      return delay(id);
    }
    if (rid && scope === "following" && (e.on || rid > (e.first ?? ""))) {
      e.until = addDays(rid, -1);
      return delay(add(draft, e));
    }
    // Toute la série : un événement d'origine garde son rythme, décalé du même nombre de jours.
    const shift = rid ? diffDays(rid, dayOf(draft.start)) : 0;
    const on = e.on && JSON.stringify(draft.repeat) === JSON.stringify(e.repeat) ? e.on : undefined;
    Object.assign(e, fromDraft(draft, e), on && { on: (o: number, wd: number) => on(o - shift, (((wd - shift) % 7) + 7) % 7), first: undefined });
    return delay(id);
  },
  deleteEvent: (id, rid, scope) => {
    const e = find(id);
    if (!e) return missing();
    if (rid && scope === "this") e.exceptions = { ...e.exceptions, [rid]: "deleted" };
    else if (rid && scope === "following" && (e.on || rid > (e.first ?? ""))) e.until = addDays(rid, -1);
    else EVENTS.splice(EVENTS.indexOf(e), 1);
    return delay(undefined);
  },
  respondToEvent: (id, reply) => {
    const e = find(id);
    if (!e) return missing();
    if (reply === "declined") EVENTS.splice(EVENTS.indexOf(e), 1);
    else e.attendees = e.attendees?.map((a) => (MINE.includes(a.email) ? { ...a, status: reply } : a));
    return delay(undefined);
  },
  importIcs: () => Promise.resolve(null), // pas de sélecteur de fichiers dans le navigateur
  exportIcs: () => Promise.resolve(null),
};

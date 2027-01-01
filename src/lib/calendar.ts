import { create } from "zustand";
import type { Calendar, EditScope, EventDetail, EventDraft, EventOccurrence, InviteReply, InviteTexts, Person } from "./api";
import { whenText } from "./calendarRepeat";
import { replyMail, replySent } from "./inviteReply";
import { sameAddr } from "./utils";
import { addDays, addMonths, calendarTz, dayOf, firstDayOfWeek, nowIn, systemTimeZone, wallAt, type Day } from "./days";
import { locale, t as tr } from "./i18n";
import { pref } from "./pref";
import { useMail } from "./store";
import { fail, lastRequest, writer } from "./storeKit";

import { LIST_DAYS, rangeOf, type CalendarView } from "./calendarLayout";

export type { CalendarView };
const VIEWS: CalendarView[] = ["day", "week", "month", "list"];

/** Couleurs proposées pour un agenda. */
export const CALENDAR_COLORS = ["#3b82f6", "#8b5cf6", "#ec4899", "#ef4444", "#f97316", "#eab308", "#22c55e", "#14b8a6", "#64748b"];

const backend = () => useMail.getState().backend;
const toast = (message: string) => useMail.getState().toast({ message });

export const calendarName = (c: Calendar) => c.name ?? tr("calendar:defaultCalendar");
export const summaryOf = (o: { summary: string }) => o.summary || tr("calendar:noTitle");
export const weekStart = () => firstDayOfWeek(locale());

/** Éditeur ouvert : le brouillon, et l'occurrence modifiée (`null` : nouvel événement). */
export interface Editing {
  occ: EventOccurrence | null;
  draft: EventDraft;
  /** Brouillon d'origine : la question de portée ne propose « cette occurrence » que si la répétition n'a pas changé. */
  initial: EventDraft;
}

/** Question de portée en attente (occurrence d'une série). */
export interface ScopeQuestion {
  kind: "edit" | "delete";
  options: EditScope[];
  resolve(scope: EditScope | null): void;
}

/** Brouillon d'une occurrence existante (heures de l'occurrence, dans le fuseau d'affichage). Participants : seulement
 *  pour un événement qu'on organise (ceux d'une invitation reçue restent ceux de l'organisateur). */
export const draftOf = (occ: EventOccurrence, d: EventDetail): EventDraft => ({
  calendarId: occ.calendarId, summary: d.summary, location: d.location, description: d.description, url: d.url,
  allDay: occ.allDay, start: occ.start, end: occ.end, timezone: d.timezone, repeat: d.repeat, alarms: d.alarms, busy: d.busy,
  organizer: d.own ? d.organizer : null, attendees: d.own ? d.attendees.map(({ email, name }) => ({ email, name })) : [],
});

/** Nos adresses (comptes et alias) : l'organisateur d'un événement qu'on organise en est une. */
export function myAddresses(): (Person & { accountId: string })[] {
  return useMail.getState().accounts.flatMap((a) => [
    { email: a.email, name: a.displayName, accountId: a.id },
    ...a.identities.map((i) => ({ email: i.email, name: i.name || a.displayName, accountId: a.id })),
  ]);
}

/** Textes des messages aux participants (invitation ou mise à jour, annulation), dans la langue de l'interface ;
 *  l'iCalendar joint porte les heures exactes, le texte les donne dans le fuseau d'affichage. */
export function inviteTexts(d: Pick<EventDraft, "summary" | "start" | "end" | "allDay" | "location">, tz: string): InviteTexts {
  const summary = d.summary || tr("calendar:noTitle");
  const when = d.allDay ? whenText(d) : `${whenText(d)} (${tz})`;
  const body = (key: string) => [tr(key, { summary }), "", when, d.location].filter((l) => l !== null && l !== undefined).join("\n");
  return {
    request: { subject: tr("calendar:mail.requestSubject", { summary }), body: body("calendar:mail.requestBody") },
    cancel: { subject: tr("calendar:mail.cancelSubject", { summary }), body: body("calendar:mail.cancelBody") },
  };
}

const sameRepeat = (a: EventDraft, b: EventDraft) => JSON.stringify(a.repeat) === JSON.stringify(b.repeat);

/** Ce qu'un nouvel événement reçoit de l'endroit où il est créé (grille, saisie rapide). */
export interface NewEvent {
  start: string;
  end: string;
  allDay: boolean;
  summary: string;
  location: string | null;
}

interface CalendarState {
  calendars: Calendar[];
  view: CalendarView;
  /** Jour de référence de la vue (le jour montré, un jour de la semaine ou du mois montrés). */
  anchor: Day;
  /** Fuseau d'affichage (nom IANA) : celui de la machine, sauf choix contraire. */
  tz: string;
  occurrences: EventOccurrence[];
  loading: boolean;
  /** Recherche : tant qu'elle n'est pas vide, ses résultats remplacent la vue. */
  query: string;
  results: EventOccurrence[];
  setQuery(query: string): void;
  selected: EventOccurrence | null;
  detail: EventDetail | null;
  refresh(): Promise<void>;
  setView(view: CalendarView): void;
  /** Période suivante (1) ou précédente (-1). */
  step(direction: 1 | -1): void;
  goTo(day: Day, view?: CalendarView): void;
  today(): void;
  setTz(tz: string | null): void;
  select(occ: EventOccurrence | null): Promise<void>;
  toggleVisible(id: number): Promise<void>;
  createCalendar(name: string): Promise<void>;
  updateCalendar(id: number, changes: { name?: string; color?: string }): Promise<void>;
  deleteCalendar(id: number): Promise<void>;
  importIcs(calendarId: number): Promise<void>;
  exportIcs(c: Calendar): Promise<void>;
  editing: Editing | null;
  scopeQuestion: ScopeQuestion | null;
  /** Nouvel événement (heures par défaut : la prochaine heure pleine du jour montré). */
  newEvent(at?: Partial<NewEvent>): void;
  /** Saisie rapide ouverte. */
  quickAdding: boolean;
  setQuickAdding(open: boolean): void;
  /** Crée tout de suite l'événement d'une saisie rapide, puis le montre. */
  quickAdd(q: NewEvent): Promise<void>;
  /** Ouvre l'éditeur sur l'événement choisi. */
  editSelected(): Promise<void>;
  setDraft(patch: Partial<EventDraft>): void;
  cancelEdit(): void;
  saveEdit(): Promise<void>;
  /** Glisser ou étirer une occurrence : nouvelles heures (même nature, journée entière ou non). */
  moveOccurrence(occ: EventOccurrence, start: string, end: string): Promise<void>;
  /** Supprime l'événement choisi (une occurrence, la suite ou toute la série si c'en est une). */
  removeSelected(): Promise<void>;
  answerScope(scope: EditScope | null): void;
  /** Réponse à l'invitation choisie (envoyée à l'organisateur). */
  respond(reply: InviteReply): Promise<void>;
  /** Montre l'événement `eventId` (une invitation ouverte depuis le courrier) : son jour, et son détail. */
  reveal(eventId: number, day: Day): Promise<void>;
}

const savedView = pref.get<CalendarView>("calendar.view", "week");
/** Pause de la frappe avant de chercher (ms). */
const SEARCH_DELAY = 150;

export const useCalendar = create<CalendarState>((set, get) => {
  /** La dernière demande l'emporte (navigation rapide). */
  const start = lastRequest();
  const reloadEvents = async () => {
    const { view, anchor, tz } = get();
    const { from, to } = rangeOf(view, anchor, weekStart());
    const current = start();
    set({ loading: true });
    try {
      const occurrences = await backend().calendarOccurrences(from, to, tz);
      if (current()) set({ occurrences, loading: false });
    } catch (e) {
      if (current()) set({ loading: false });
      fail("calendar:loadFailed")(e);
    }
  };
  const searchStart = lastRequest();
  const reloadResults = async () => {
    const { query, tz } = get();
    const current = searchStart();
    if (!query.trim()) {
      if (get().results.length) set({ results: [] });
      return;
    }
    try {
      const results = await backend().searchEvents(query, nowIn(tz).day, tz);
      if (current()) set({ results });
    } catch (e) {
      fail("calendar:loadFailed")(e);
    }
  };
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  const reloadCalendars = async () => set({ calendars: await backend().calendars() });
  /** Écriture : erreur affichée, puis agendas et période relus. */
  const mutate = writer(() => get().refresh());
  const deselect = () => set({ selected: null, detail: null });
  /** Portée d'une modification : sans question hors série. */
  const askScope = (occ: EventOccurrence | null, kind: ScopeQuestion["kind"], options: EditScope[] = ["this", "following", "all"]) =>
    !occ?.rid ? Promise.resolve<EditScope>("all") : new Promise<EditScope | null>((resolve) => set({ scopeQuestion: { kind, options, resolve } }));
  /** Après une écriture : l'occurrence qui commence à `start` dans l'événement `id`, choisie à nouveau. */
  const reselect = (id: number, start: string) => {
    const occ = get().occurrences.find((o) => o.eventId === id && o.start === start);
    if (occ) void get().select(occ);
    else deselect();
  };
  /** Brouillon d'un nouvel événement : le premier agenda visible où l'on peut écrire ; heures par défaut, la prochaine
   *  heure pleine du jour montré (9 h un autre jour). */
  const draftAt = (at: Partial<NewEvent> = {}): EventDraft => {
    const { anchor, tz, calendars } = get();
    const now = nowIn(tz);
    const day = at.start ? dayOf(at.start) : anchor;
    const hour = day === now.day ? Math.min(23, Math.floor(now.minutes / 60) + 1) : 9;
    const allDay = at.allDay ?? false;
    return {
      calendarId: calendars.find((c) => c.visible && !c.readOnly)?.id ?? calendars.find((c) => !c.readOnly)?.id ?? 1,
      summary: at.summary ?? "", location: at.location ?? null, description: null, url: null, allDay,
      start: at.start ?? wallAt(day, hour * 60), end: at.end ?? wallAt(day, hour * 60 + 60),
      timezone: allDay ? null : tz, repeat: null, alarms: [], busy: !allDay, organizer: null, attendees: [],
    };
  };
  const tz = calendarTz();
  return {
    calendars: [], view: VIEWS.includes(savedView) ? savedView : "week", anchor: nowIn(tz).day, tz, occurrences: [], loading: true, query: "", results: [], quickAdding: false, selected: null, detail: null, editing: null, scopeQuestion: null,
    async refresh() {
      await Promise.all([reloadCalendars().catch(fail("calendar:loadFailed")), reloadEvents(), reloadResults()]);
    },
    setQuery(query) {
      set({ query });
      // Une requête par pause de la frappe, pas par touche.
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => void reloadResults(), query.trim() ? SEARCH_DELAY : 0);
    },
    setQuickAdding(quickAdding) { set({ quickAdding }); },
    setView(view) { get().goTo(get().anchor, view); },
    step(direction) {
      const { view, anchor } = get();
      const next = view === "month" ? addMonths(anchor, direction) : addDays(anchor, direction * (view === "day" ? 1 : view === "week" ? 7 : LIST_DAYS));
      set({ anchor: next });
      void reloadEvents();
    },
    goTo(day, view) {
      if (view) pref.set("calendar.view", view);
      set({ anchor: day, view: view ?? get().view });
      void reloadEvents();
    },
    today() { get().goTo(nowIn(get().tz).day); },
    setTz(choice) {
      pref.set("calendar.tz", choice ?? "");
      set({ tz: choice ?? systemTimeZone() });
      void reloadEvents();
    },
    async select(occ) {
      set({ selected: occ, detail: null });
      if (!occ) return;
      try {
        const detail = await backend().eventDetail(occ.eventId, occ.comp);
        if (get().selected === occ) set({ detail });
      } catch (e) {
        fail("calendar:loadFailed")(e);
      }
    },
    async toggleVisible(id) {
      const c = get().calendars.find((x) => x.id === id);
      if (c) await mutate(() => backend().updateCalendar(id, { name: null, color: null, visible: !c.visible }), "calendar:saveFailed");
    },
    async createCalendar(name) {
      const used = new Set(get().calendars.map((c) => c.color));
      const color = CALENDAR_COLORS.find((c) => !used.has(c)) ?? CALENDAR_COLORS[get().calendars.length % CALENDAR_COLORS.length];
      await mutate(() => backend().createCalendar(name, color), "calendar:saveFailed");
    },
    async updateCalendar(id, { name, color }) {
      await mutate(() => backend().updateCalendar(id, { name: name ?? null, color: color ?? null, visible: null }), "calendar:saveFailed");
    },
    async deleteCalendar(id) {
      if (get().selected?.calendarId === id) deselect();
      await mutate(() => backend().deleteCalendar(id), "calendar:deleteFailed");
    },
    async importIcs(calendarId) {
      const r = await mutate(() => backend().importIcs(calendarId), "calendar:importFailed");
      if (r) toast(tr("calendar:imported", { count: r.imported + r.updated }));
    },
    async exportIcs(c) {
      try {
        const n = await backend().exportIcs(c.id, calendarName(c));
        if (n !== null) toast(tr("calendar:exported", { count: n }));
      } catch (e) {
        fail("calendar:exportFailed")(e);
      }
    },
    newEvent(at) {
      const draft = draftAt(at);
      set({ selected: null, detail: null, editing: { occ: null, draft, initial: draft } });
    },
    async quickAdd(q) {
      const draft = draftAt(q);
      const tz = get().tz;
      const id = await mutate(() => backend().createEvent(draft, tz, inviteTexts(draft, tz)), "calendar:saveFailed");
      if (id === undefined) return;
      set({ query: "", results: [] });
      await get().reveal(id, dayOf(q.start));
    },
    async editSelected() {
      const { selected, detail } = get();
      if (!selected || !detail || detail.readOnly) return;
      const draft = draftOf(selected, detail);
      set({ editing: { occ: selected, draft, initial: draft } });
    },
    setDraft(patch) {
      const e = get().editing;
      if (e) set({ editing: { ...e, draft: { ...e.draft, ...patch } } });
    },
    cancelEdit() { set({ editing: null }); },
    async saveEdit() {
      const e = get().editing;
      if (!e) return;
      const { occ, initial } = e;
      // Des participants : on les invite depuis notre première adresse, sauf choix dans l'éditeur.
      const draft = e.draft.attendees.length > 0 && !e.draft.organizer ? { ...e.draft, organizer: myAddresses()[0] ?? null } : e.draft;
      const scope = await askScope(occ, "edit", sameRepeat(draft, initial) ? undefined : ["following", "all"]);
      if (!scope) return;
      const tz = get().tz;
      const texts = inviteTexts(draft, tz);
      const id = await mutate(() => (occ ? backend().updateEvent(occ.eventId, occ.rid, scope, draft, tz, texts) : backend().createEvent(draft, tz, texts)), "calendar:saveFailed");
      if (id === undefined) return;
      set({ editing: null });
      reselect(id, draft.start);
    },
    async moveOccurrence(occ, start, end) {
      if (occ.invited || (start === occ.start && end === occ.end)) return;
      let detail: EventDetail;
      try {
        detail = await backend().eventDetail(occ.eventId, occ.comp);
      } catch (e) {
        fail("calendar:loadFailed")(e);
        return;
      }
      if (detail.readOnly) return;
      const scope = await askScope(occ, "edit");
      if (!scope) return;
      // Tout de suite à sa nouvelle place ; la relecture suit.
      set({ occurrences: get().occurrences.map((o) => (o === occ ? { ...o, start, end } : o)) });
      const draft = { ...draftOf(occ, detail), start, end };
      const tz = get().tz;
      const id = await mutate(() => backend().updateEvent(occ.eventId, occ.rid, scope, draft, tz, inviteTexts(draft, tz)), "calendar:saveFailed");
      if (id !== undefined && get().selected?.eventId === occ.eventId) reselect(id, start);
    },
    async removeSelected() {
      const occ = get().selected;
      if (!occ || get().detail?.readOnly) return;
      let scope: EditScope | null;
      if (occ.rid) scope = await askScope(occ, "delete");
      else scope = (await useMail.getState().backend.confirm(tr("calendar:confirmDelete", { name: summaryOf(occ) }), tr("calendar:delete"))) ? "all" : null;
      if (!scope) return;
      const detail = get().detail;
      deselect();
      const texts = inviteTexts({ ...occ, summary: detail?.summary ?? occ.summary, location: detail?.location ?? occ.location }, get().tz);
      await mutate(() => backend().deleteEvent(occ.eventId, occ.rid, scope, texts), "calendar:deleteFailed");
    },
    answerScope(scope) {
      get().scopeQuestion?.resolve(scope);
      set({ scopeQuestion: null });
    },
    async reveal(eventId, day) {
      set({ anchor: day, editing: null });
      await reloadEvents();
      const occ = get().occurrences.find((o) => o.eventId === eventId);
      if (occ) await get().select(occ);
    },
    async respond(reply) {
      const { selected, detail } = get();
      if (!selected || !detail?.me) return;
      const summary = summaryOf(detail);
      const me = myAddresses().find((a) => sameAddr(a.email, detail.me!));
      const text = replyMail(reply, summary, me?.name || detail.me);
      const done = await mutate(async () => { await backend().respondToEvent(selected.eventId, reply, text); return true; }, "calendar:replyFailed");
      if (!done) return;
      // Refusée : l'invitation quitte l'agenda ; sinon notre réponse s'affiche.
      if (reply === "declined") deselect();
      else reselect(selected.eventId, selected.start);
      toast(replySent(reply, detail.organizer));
    },
  };
});

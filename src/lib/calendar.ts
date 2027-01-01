import { create } from "zustand";
import type { Calendar, EventDetail, EventOccurrence } from "./api";
import { addDays, addMonths, firstDayOfWeek, nowIn, systemTimeZone, type Day } from "./days";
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

interface CalendarState {
  calendars: Calendar[];
  view: CalendarView;
  /** Jour de référence de la vue (le jour montré, un jour de la semaine ou du mois montrés). */
  anchor: Day;
  /** Fuseau d'affichage (nom IANA) : celui de la machine, sauf choix contraire. */
  tz: string;
  occurrences: EventOccurrence[];
  loading: boolean;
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
  deleteEvent(id: number): Promise<void>;
}

const savedView = pref.get<CalendarView>("calendar.view", "week");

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
  const reloadCalendars = async () => set({ calendars: await backend().calendars() });
  /** Écriture : erreur affichée, puis agendas et période relus. */
  const mutate = writer(() => get().refresh());
  const deselect = () => set({ selected: null, detail: null });
  const tz = pref.get("calendar.tz", "") || systemTimeZone();
  return {
    calendars: [], view: VIEWS.includes(savedView) ? savedView : "week", anchor: nowIn(tz).day, tz, occurrences: [], loading: true, selected: null, detail: null,
    async refresh() {
      await Promise.all([reloadCalendars().catch(fail("calendar:loadFailed")), reloadEvents()]);
    },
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
      if (c) await mutate(() => backend().updateCalendar(id, null, null, !c.visible), "calendar:saveFailed");
    },
    async createCalendar(name) {
      const used = new Set(get().calendars.map((c) => c.color));
      const color = CALENDAR_COLORS.find((c) => !used.has(c)) ?? CALENDAR_COLORS[get().calendars.length % CALENDAR_COLORS.length];
      await mutate(() => backend().createCalendar(name, color), "calendar:saveFailed");
    },
    async updateCalendar(id, { name, color }) {
      await mutate(() => backend().updateCalendar(id, name ?? null, color ?? null, null), "calendar:saveFailed");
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
    async deleteEvent(id) {
      deselect();
      await mutate(() => backend().deleteEvents([id]), "calendar:deleteFailed");
    },
  };
});

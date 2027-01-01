import { CalendarDays, CalendarPlus, ChevronLeft, ChevronRight, List, Plus, Repeat, Rows3, Square } from "lucide-react";
import { Fragment, lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { EventOccurrence } from "@/lib/api";
import { summaryOf, useCalendar, weekStart } from "@/lib/calendar";
import { timeText } from "@/lib/calendarRepeat";
import { blocks, inLane, moveTo, rangeOf, resizeTo, snap, SNAP, spans, type CalendarView as View } from "@/lib/calendarLayout";
import { addDays, asDate, dayOf, diffDays, minutesOf, nowIn, wallAt, type Day } from "@/lib/days";
import { dtf } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { dragRegion, isEditable } from "@/lib/platform";
import { useModuleKeys } from "@/hooks/useModuleKeys";
import { useSyncAccounts } from "@/lib/syncAccounts";
import { cn } from "@/lib/utils";
import { Segmented } from "../ui/controls";
import { btnGhost, IconButton, SearchInput, Spinner } from "../ui/primitives";

const EventPanel = lazy(() => import("./EventPanel").then((m) => ({ default: m.EventPanel })));
const EventEditor = lazy(() => import("./EventEditor").then((m) => ({ default: m.EventEditor })));
const ScopeDialog = lazy(() => import("./ScopeDialog").then((m) => ({ default: m.ScopeDialog })));
const QuickAddDialog = lazy(() => import("./QuickAdd").then((m) => ({ default: m.QuickAddDialog })));

/** Hauteur d'une heure dans la grille (px). */
const HOUR = 48;
/** Lignes d'événements d'une case du mois avant « +n ». */
const MONTH_LINES = 3;

/** Heure murale (`AAAA-MM-JJTHH:MM`) ou date, en `Date` UTC : à formater avec `timeZone: "UTC"`. */
const days = (from: Day, to: Day) => Array.from({ length: diffDays(from, to) }, (_, i) => addDays(from, i));

/** Couleur de l'agenda d'un événement. */
const useColor = (calendarId: number) => useCalendar((s) => s.calendars.find((c) => c.id === calendarId)?.color ?? "#3b82f6");

function Dot({ calendarId, className }: { calendarId: number; className: string }) {
  return <span className={cn("shrink-0 rounded-full", className)} style={{ background: useColor(calendarId) }} />;
}

/** Espace « Agenda » : vue (jour, semaine, mois, liste) et, à droite, l'événement choisi. */
export function CalendarView() {
  const { view, selected, editing, asking, searching, quickAdding } = useCalendar(useShallow((s) => ({ view: s.view, selected: s.selected, editing: !!s.editing, asking: !!s.scopeQuestion, searching: s.query.trim() !== "", quickAdding: s.quickAdding })));
  useEffect(() => { void useCalendar.getState().refresh(); void useSyncAccounts.getState().refresh(); }, []);
  useCalendarShortcuts();
  return (
    <div className="col-span-2 col-start-2 row-span-2 row-start-1 flex min-h-0 bg-bg">
      <section className="flex min-w-0 flex-1 flex-col" aria-label={tr("calendar:title")}>
        <Toolbar />
        <div className="relative min-h-0 flex-1">
          {searching ? <SearchResults /> : view === "month" ? <MonthGrid /> : view === "list" ? <AgendaList /> : <TimeGrid />}
        </div>
      </section>
      {editing ? <Suspense fallback={null}><EventEditor /></Suspense> : selected && <Suspense fallback={null}><EventPanel /></Suspense>}
      {asking && <Suspense fallback={null}><ScopeDialog /></Suspense>}
      {quickAdding && <Suspense fallback={null}><QuickAddDialog /></Suspense>}
    </div>
  );
}

/** T : aujourd'hui ; J/K ou flèches : période suivante ou précédente ; D, W, M, L : vues ; C : nouvel événement ;
 *  Q : saisie rapide ; / : rechercher ; E ou Entrée : modifier ; ⌫ : supprimer ; Échap : fermer l'événement. */
function useCalendarShortcuts() {
  useModuleKeys("calendar", (e) => {
    const s = useCalendar.getState();
    if (s.scopeQuestion || s.editing || s.quickAdding || useSyncAccounts.getState().adding) return; // l'éditeur et les dialogues ont leurs propres touches
    if (isEditable(e.target) || e.metaKey || e.ctrlKey || e.altKey) return;
    const views: Record<string, View> = { d: "day", w: "week", m: "month", l: "list" };
    if (e.key === "Escape" && s.selected) { void s.select(null); return; }
    if (e.key === "c") s.newEvent();
    else if (e.key === "q") s.setQuickAdding(true);
    else if (e.key === "/") document.getElementById("calendar-search")?.focus();
    else if ((e.key === "e" || e.key === "Enter") && s.detail && !s.detail.readOnly) void s.editSelected();
    else if ((e.key === "Backspace" || e.key === "Delete") && s.detail && !s.detail.readOnly) void s.removeSelected();
    else if (e.key === "t") s.today();
    else if (e.key === "j" || e.key === "ArrowRight" || e.key === "n") s.step(1);
    else if (e.key === "k" || e.key === "ArrowLeft" || e.key === "p") s.step(-1);
    else if (views[e.key]) s.setView(views[e.key]);
    else return;
    e.preventDefault();
  });
}

function title(view: View, anchor: Day): string {
  const { from, to } = rangeOf(view, anchor, weekStart());
  const utc = { timeZone: "UTC" } as const;
  if (view === "day") return dtf({ weekday: "long", day: "numeric", month: "long", year: "numeric", ...utc }).format(asDate(anchor));
  if (view === "month") return dtf({ month: "long", year: "numeric", ...utc }).format(asDate(anchor));
  return dtf({ day: "numeric", month: "short", year: "numeric", ...utc }).formatRange(asDate(from), asDate(addDays(to, -1)));
}

function Toolbar() {
  const { view, anchor, loading, setView, step, today, newEvent } = useCalendar(useShallow((s) => ({ view: s.view, anchor: s.anchor, loading: s.loading, setView: s.setView, step: s.step, today: s.today, newEvent: s.newEvent })));
  return (
    <div {...dragRegion} className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-3">
      <IconButton label={tr("calendar:newEvent")} kbd="C" onClick={() => newEvent()}><Plus size={16} /></IconButton>
      <IconButton label={tr("calendar:quickAdd.title")} kbd="Q" onClick={() => useCalendar.getState().setQuickAdding(true)}><CalendarPlus size={16} /></IconButton>
      <button onClick={today} className={cn(btnGhost, "h-7 px-2.5 text-[12.5px]")} title={tr("calendar:todayKey")}>{tr("calendar:today")}</button>
      <IconButton label={tr("calendar:previous")} kbd="K" onClick={() => step(-1)}><ChevronLeft size={16} /></IconButton>
      <IconButton label={tr("calendar:next")} kbd="J" onClick={() => step(1)}><ChevronRight size={16} /></IconButton>
      <h2 className="min-w-0 flex-1 truncate text-[15px] font-semibold tracking-tight first-letter:uppercase">{title(view, anchor)}</h2>
      {loading && <Spinner />}
      <SearchField />
      <Segmented<View> value={view} onChange={setView} options={[
        { value: "day", label: tr("calendar:view.day"), icon: Square },
        { value: "week", label: tr("calendar:view.week"), icon: Rows3 },
        { value: "month", label: tr("calendar:view.month"), icon: CalendarDays },
        { value: "list", label: tr("calendar:view.list"), icon: List },
      ]} />
    </div>
  );
}

/** Recherche (/). */
function SearchField() {
  const { query, setQuery } = useCalendar(useShallow((s) => ({ query: s.query, setQuery: s.setQuery })));
  return <SearchInput id="calendar-search" value={query} onChange={setQuery} label={tr("calendar:search")} className="w-48" />;
}

/** Heure courante dans le fuseau d'affichage, relue chaque minute. */
function useNow(tz: string) {
  const [now, setNow] = useState(() => nowIn(tz));
  useEffect(() => {
    setNow(nowIn(tz));
    const id = setInterval(() => setNow(nowIn(tz)), 60_000);
    return () => clearInterval(id);
  }, [tz]);
  return now;
}

// ---------------------------------------------------------------------------------------------------------------
// Glisser : créer (sur le fond d'un jour), déplacer (un événement), étirer (son bord bas). Le pointeur est suivi sur la
// fenêtre ; la case sous lui (`data-day`, et `data-grid` pour une colonne horaire) donne le jour et l'heure.

type Drag =
  | { kind: "create"; day: Day; to: Day; from: number; until: number; grid: boolean }
  | { kind: "move"; occ: EventOccurrence; start: string; end: string }
  | { kind: "resize"; occ: EventOccurrence; end: string };

const useDrag = create<{ drag: Drag | null }>(() => ({ drag: null }));
/** Un glisser vient de finir : le clic qui suit ne choisit pas l'événement. */
let justDragged = false;

function spot(x: number, y: number): { day: Day; minutes: number | null } | null {
  const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-day]");
  if (!el?.dataset.day) return null;
  if (el.dataset.grid === undefined) return { day: el.dataset.day, minutes: null };
  return { day: el.dataset.day, minutes: snap(((y - el.getBoundingClientRect().top) / HOUR) * 60) };
}

/** Suit le pointeur jusqu'au relâchement : `preview` donne l'aperçu (rien tant qu'il n'a pas bougé de quelques
 *  pixels), `done` l'applique. */
function follow(e: ReactPointerEvent, preview: (at: { day: Day; minutes: number | null }) => Drag | null, done: (drag: Drag) => void) {
  if (e.button !== 0) return;
  const [x0, y0] = [e.clientX, e.clientY];
  let moved = false;
  const onMove = (ev: PointerEvent) => {
    if (!moved && Math.hypot(ev.clientX - x0, ev.clientY - y0) < 4) return;
    moved = true;
    const at = spot(ev.clientX, ev.clientY);
    if (!at) return;
    // Rendu seulement quand la case aimantée change (pas à chaque mouvement du pointeur).
    const next = preview(at), cur = useDrag.getState().drag;
    const key = (d: Drag | null) => d && JSON.stringify({ ...d, occ: undefined });
    if (key(next) !== key(cur)) useDrag.setState({ drag: next });
  };
  const stop = (apply: boolean) => () => {
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", cancel);
    const drag = useDrag.getState().drag;
    useDrag.setState({ drag: null });
    if (!moved) return;
    justDragged = true;
    setTimeout(() => { justDragged = false; }, 0);
    if (apply && drag) done(drag);
  };
  const up = stop(true);
  const cancel = stop(false);
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", up);
  window.addEventListener("pointercancel", cancel);
}

/** Période d'un glisser de création : heures du jour de départ, ou journées entières. */
function createdRange(d: Extract<Drag, { kind: "create" }>): { start: string; end: string; allDay: boolean } {
  if (d.grid) {
    const [a, b] = [Math.min(d.from, d.until), Math.max(d.from, d.until)];
    return { start: wallAt(d.day, a), end: wallAt(d.day, b > a ? b : a + 2 * SNAP), allDay: false };
  }
  const [first, last] = d.to < d.day ? [d.to, d.day] : [d.day, d.to];
  return { start: first, end: addDays(last, 1), allDay: true };
}

/** Sur le fond d'un jour (`minutes` : dans la grille horaire) : glisser pour créer ; double-clic : une heure, ou la
 *  journée. */
function startCreate(e: ReactPointerEvent, day: Day, grid: boolean) {
  if (e.target !== e.currentTarget) return;
  const from = spot(e.clientX, e.clientY)?.minutes ?? 0;
  follow(
    e,
    (at) => ({ kind: "create", day, to: at.day, from, until: at.minutes ?? from, grid }),
    (d) => d.kind === "create" && useCalendar.getState().newEvent(createdRange(d)),
  );
}

function createAt(e: React.MouseEvent, day: Day, grid: boolean) {
  if (e.target !== e.currentTarget) return;
  const minutes = grid ? Math.floor((spot(e.clientX, e.clientY)?.minutes ?? 540) / 30) * 30 : null;
  useCalendar.getState().newEvent(minutes === null ? { start: day, end: addDays(day, 1), allDay: true } : { start: wallAt(day, minutes), end: wallAt(day, minutes + 60), allDay: false });
}

/** Se glisse : enregistré, dans un agenda modifiable, et pas une invitation reçue (l'organisateur fixe les heures). */
const writable = (occ: EventOccurrence) => occ.eventId >= 0 && !occ.invited && !useCalendar.getState().calendars.find((c) => c.id === occ.calendarId)?.readOnly;

function startMove(e: ReactPointerEvent, occ: EventOccurrence) {
  const origin = spot(e.clientX, e.clientY);
  if (!origin || !writable(occ)) return;
  // Écart entre le pointeur et le début de l'occurrence (commencée la veille : depuis minuit).
  const grab = origin.minutes === null ? 0 : origin.minutes - (dayOf(occ.start) === origin.day ? minutesOf(occ.start) : 0);
  follow(
    e,
    (at) => ({ kind: "move", occ, ...moveTo(occ, origin.day, at.day, occ.allDay ? null : at.minutes, grab) }),
    (d) => d.kind === "move" && void useCalendar.getState().moveOccurrence(occ, d.start, d.end),
  );
}

function startResize(e: ReactPointerEvent, occ: EventOccurrence) {
  e.stopPropagation();
  if (!writable(occ)) return;
  follow(
    e,
    (at) => (at.minutes === null ? null : { kind: "resize", occ, end: resizeTo(occ, at.day, at.minutes) }),
    (d) => d.kind === "resize" && void useCalendar.getState().moveOccurrence(occ, occ.start, d.end),
  );
}

/** Occurrences à montrer : celles de la période, avec l'aperçu du glisser en cours et l'événement en cours d'édition
 *  (nouveau : à sa place ; existant : à ses nouvelles heures). */
function useShown(): EventOccurrence[] {
  const occurrences = useCalendar((s) => s.occurrences);
  const editing = useCalendar((s) => s.editing);
  const drag = useDrag((s) => s.drag);
  return useMemo(() => {
    let out = occurrences;
    if (editing) {
      const { occ, draft } = editing;
      const at = { start: draft.start, end: draft.end, allDay: draft.allDay, calendarId: draft.calendarId, summary: draft.summary || tr("calendar:newEvent") };
      out = occ ? out.map((o) => (o.eventId === occ.eventId && o.rid === occ.rid && o.start === occ.start ? { ...o, ...at } : o)) : [...out, { ...ghost(), ...at }];
    }
    if (!drag) return out;
    if (drag.kind === "create") return [...out, { ...ghost(), ...createdRange(drag) }];
    return out.map((o) => (o === drag.occ ? { ...o, start: drag.kind === "move" ? drag.start : o.start, end: drag.end } : o));
  }, [occurrences, editing, drag]);
}

/** Événement pas encore enregistré (identifiant négatif : ni choisi, ni glissé). */
const ghost = (): EventOccurrence => ({
  eventId: -1, calendarId: useCalendar.getState().calendars.find((c) => c.visible && !c.readOnly)?.id ?? 1, comp: 0, summary: tr("calendar:newEvent"),
  location: null, start: "", end: "", allDay: false, recurring: false, cancelled: false, rid: null, invited: false, busy: true,
});

function EventButton({ occ, className, style, children }: { occ: EventOccurrence; className?: string; style?: CSSProperties; children: React.ReactNode }) {
  const active = useCalendar((s) => s.selected?.eventId === occ.eventId && s.selected.rid === occ.rid && s.selected.start === occ.start);
  const color = useColor(occ.calendarId);
  const dragging = useDrag((s) => s.drag !== null && (s.drag.kind === "create" ? occ.eventId < 0 : s.drag.occ === occ || (s.drag.occ.eventId === occ.eventId && s.drag.occ.rid === occ.rid)));
  return (
    <button
      onPointerDown={(e) => startMove(e, occ)}
      onClick={(e) => { e.stopPropagation(); if (!justDragged && occ.eventId >= 0) void useCalendar.getState().select(occ); }}
      title={summaryOf(occ)}
      className={cn("press overflow-hidden rounded-md text-left text-[11.5px] leading-tight outline-none focus-visible:ring-2 focus-visible:ring-accent", occ.cancelled && "line-through opacity-60", active && "ring-2 ring-accent", dragging && "z-[2] opacity-80 shadow-pop", className)}
      style={{ background: `color-mix(in srgb, ${color} 20%, var(--bg))`, borderLeft: `3px solid ${color}`, color: "var(--fg)", ...style }}
    >
      {children}
    </button>
  );
}

/** Bandeau des journées entières (et des événements de 24 h ou plus) au-dessus de la grille horaire. */
function AllDayLane({ occurrences, from, count }: { occurrences: EventOccurrence[]; from: Day; count: number }) {
  const lane = useMemo(() => spans(occurrences.filter(inLane), from, count), [occurrences, from, count]);
  const rows = Math.max(0, ...lane.map((s) => s.row)) + 1;
  return (
    <div className="grid shrink-0 gap-y-0.5 border-b border-border py-1" style={{ gridTemplateColumns: `56px repeat(${count}, minmax(0, 1fr))`, gridTemplateRows: `repeat(${rows}, 20px)` }}>
      <div className="row-span-full self-center pr-2 text-right text-[10.5px] text-faint" style={{ gridRow: `1 / span ${rows}` }}>{tr("calendar:allDay")}</div>
      {days(from, addDays(from, count)).map((d, i) => (
        <div key={d} data-day={d} className="-my-1" style={{ gridColumn: i + 2, gridRow: "1 / -1" }} onPointerDown={(e) => startCreate(e, d, false)} onDoubleClick={(e) => createAt(e, d, false)} />
      ))}
      {lane.map((s) => (
        <EventButton key={`${s.occ.eventId}-${s.occ.start}`} occ={s.occ} className={cn("mx-0.5 truncate px-1.5 py-[3px]", s.before && "rounded-l-none", s.after && "rounded-r-none")} style={{ gridColumn: `${s.col + 2} / span ${s.len}`, gridRow: s.row + 1 }}>
          {summaryOf(s.occ)}
        </EventButton>
      ))}
    </div>
  );
}

/** Vues « Jour » et « Semaine » : bandeau des journées entières, grille horaire. */
function TimeGrid() {
  const { view, anchor, tz, goTo } = useCalendar(useShallow((s) => ({ view: s.view, anchor: s.anchor, tz: s.tz, goTo: s.goTo })));
  const occurrences = useShown();
  const { from, to } = rangeOf(view, anchor, weekStart());
  const list = days(from, to);
  const columns = useMemo(() => list.map((d) => blocks(occurrences, d)), [occurrences, from, to]); // eslint-disable-line react-hooks/exhaustive-deps
  const now = useNow(tz);
  const scroller = useRef<HTMLDivElement>(null);
  // À l'ouverture : la matinée en haut (ou l'heure courante si elle est plus tard).
  useLayoutEffect(() => {
    if (scroller.current) scroller.current.scrollTop = Math.max(0, Math.min(now.minutes / 60 - 2, 7)) * HOUR;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view]);
  const cols = `56px repeat(${list.length}, minmax(0, 1fr))`;
  const hourLabel = (h: number) => dtf({ hour: "numeric", timeZone: "UTC" }).format(Date.UTC(2000, 0, 1, h));
  return (
    <div className="flex h-full flex-col">
      <div className="grid shrink-0 border-b border-border" style={{ gridTemplateColumns: cols }}>
        <div />
        {list.map((d) => {
          const isToday = d === now.day;
          return (
            <button key={d} onClick={() => goTo(d, "day")} className="press flex items-baseline justify-center gap-1.5 py-2 text-[12px] text-muted hover:text-fg">
              <span className="capitalize">{dtf({ weekday: "short", timeZone: "UTC" }).format(asDate(d))}</span>
              <span className={cn("tnum grid h-6 min-w-6 place-items-center rounded-full px-1 text-[14px] font-semibold text-fg", isToday && "bg-accent text-accent-fg")}>{+d.slice(8)}</span>
            </button>
          );
        })}
      </div>
      <AllDayLane occurrences={occurrences} from={from} count={list.length} />
      <div ref={scroller} className="relative min-h-0 flex-1 overflow-y-auto">
        <div className="grid" style={{ gridTemplateColumns: cols, height: 24 * HOUR }}>
          <div className="relative">
            {Array.from({ length: 23 }, (_, i) => (
              <span key={i} className="tnum absolute right-2 -translate-y-1/2 text-[10.5px] text-faint" style={{ top: (i + 1) * HOUR }}>{hourLabel(i + 1)}</span>
            ))}
          </div>
          {list.map((d, i) => (
            <div
              key={d} data-day={d} data-grid="" onPointerDown={(e) => startCreate(e, d, true)} onDoubleClick={(e) => createAt(e, d, true)}
              className="relative border-l border-border" style={{ backgroundImage: `repeating-linear-gradient(to bottom, transparent 0, transparent ${HOUR - 1}px, var(--border) ${HOUR - 1}px, var(--border) ${HOUR}px)` }}>
              {columns[i].map((b) => (
                <EventButton
                  key={`${b.occ.eventId}-${b.occ.start}`} occ={b.occ} className={cn("absolute px-1.5", b.bottom - b.top >= 40 ? "py-1" : "py-0 leading-[16px]")}
                  style={{ top: (b.top / 60) * HOUR + 1, height: Math.max(18, ((b.bottom - b.top) / 60) * HOUR - 2), left: `calc(${(b.column / b.columns) * 100}% + 2px)`, width: `calc(${100 / b.columns}% - 4px)` }}
                >
                  <span className="block truncate font-medium">{summaryOf(b.occ)}{b.bottom - b.top < 45 && <span className="font-normal opacity-75">{`, ${timeText(b.occ.start)}`}</span>}</span>
                  {b.bottom - b.top >= 45 && <span className="block truncate opacity-75">{timeText(b.occ.start)}{b.occ.location ? ` · ${b.occ.location}` : ""}</span>}
                  {b.occ.recurring && b.bottom - b.top >= 30 && <Repeat size={10} className="absolute right-1 top-1 opacity-60" aria-hidden />}
                  {!b.occ.allDay && !b.occ.invited && dayOf(b.occ.end) === d && <span onPointerDown={(e) => startResize(e, b.occ)} className="absolute inset-x-0 bottom-0 h-1.5 cursor-ns-resize" aria-hidden />}
                </EventButton>
              ))}
              {d === now.day && (
                <div className="pointer-events-none absolute inset-x-0 z-[1] h-0.5 bg-red-500" style={{ top: (now.minutes / 60) * HOUR }}>
                  <span className="absolute -left-1 -top-[3px] h-2 w-2 rounded-full bg-red-500" />
                </div>
              )}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

/** Vue « Mois » : six semaines ; dans chaque case, quelques événements puis « +n ». */
function MonthGrid() {
  const { anchor, tz, goTo } = useCalendar(useShallow((s) => ({ anchor: s.anchor, tz: s.tz, goTo: s.goTo })));
  const occurrences = useShown();
  const { from } = rangeOf("month", anchor, weekStart());
  const now = useNow(tz);
  const month = anchor.slice(0, 7);
  const weeks = useMemo(() => Array.from({ length: 6 }, (_, w) => {
    const start = addDays(from, w * 7);
    const week = spans(occurrences, start, 7);
    const hidden = Array.from({ length: 7 }, (_, col) => week.filter((s) => s.row >= MONTH_LINES && s.col <= col && col < s.col + s.len).length);
    return { start, week, hidden };
  }), [occurrences, from]);
  return (
    <div className="flex h-full flex-col">
      <div className="grid shrink-0 grid-cols-7 border-b border-border">
        {days(from, addDays(from, 7)).map((d) => (
          <div key={d} className="py-1.5 text-center text-[11.5px] capitalize text-muted">{dtf({ weekday: "short", timeZone: "UTC" }).format(asDate(d))}</div>
        ))}
      </div>
      <div className="grid min-h-0 flex-1 grid-rows-6">
        {weeks.map(({ start, week, hidden }) => (
            <div key={start} className="relative grid min-h-0 grid-cols-7 border-b border-border" style={{ gridTemplateRows: `24px repeat(${MONTH_LINES}, 20px) 18px` }}>
              {days(start, addDays(start, 7)).map((d, col) => (
                <Fragment key={d}>
                <div data-day={d} className={cn("border-l border-border first:border-l-0", d.slice(0, 7) !== month && "bg-hover/40")} style={{ gridColumn: col + 1, gridRow: "1 / -1" }} onPointerDown={(e) => startCreate(e, d, false)} onDoubleClick={(e) => createAt(e, d, false)} />
                <button onClick={() => goTo(d, "day")} className={cn("press z-[1] m-1 justify-self-end rounded-full px-1.5 text-[12px] tnum", d === now.day ? "bg-accent font-semibold text-accent-fg" : d.slice(0, 7) !== month ? "text-faint" : "text-fg hover:bg-hover")} style={{ gridColumn: col + 1, gridRow: 1 }}>
                  {+d.slice(8) === 1 ? dtf({ day: "numeric", month: "short", timeZone: "UTC" }).format(asDate(d)) : +d.slice(8)}
                </button>
                </Fragment>
              ))}
              {week.filter((s) => s.row < MONTH_LINES).map((s) => {
                const filled = inLane(s.occ) || s.len > 1;
                return filled ? (
                  <EventButton key={`${s.occ.eventId}-${s.occ.start}`} occ={s.occ} className={cn("z-[1] mx-1 truncate px-1.5 py-[3px]", s.before && "ml-0 rounded-l-none", s.after && "mr-0 rounded-r-none")} style={{ gridColumn: `${s.col + 1} / span ${s.len}`, gridRow: s.row + 2 }}>
                    {summaryOf(s.occ)}
                  </EventButton>
                ) : (
                  <EventButton key={`${s.occ.eventId}-${s.occ.start}`} occ={s.occ} className="z-[1] mx-1 flex items-center gap-1 truncate !border-l-0 !bg-transparent px-1 hover:!bg-hover" style={{ gridColumn: s.col + 1, gridRow: s.row + 2 }}>
                    <Dot calendarId={s.occ.calendarId} className="h-1.5 w-1.5" />
                    <span className="tnum shrink-0 text-muted">{timeText(s.occ.start)}</span>
                    <span className="truncate">{summaryOf(s.occ)}</span>
                  </EventButton>
                );
              })}
              {hidden.map((n, col) => n > 0 && (
                <button key={col} onClick={() => goTo(addDays(start, col), "day")} className="press z-[1] mx-1 truncate rounded px-1 text-left text-[11px] text-muted hover:bg-hover hover:text-fg" style={{ gridColumn: col + 1, gridRow: MONTH_LINES + 2 }}>
                  {tr("calendar:more", { count: n })}
                </button>
              ))}
            </div>
        ))}
      </div>
    </div>
  );
}

/** Vue « Liste » : les trente prochains jours, jour par jour. */
function AgendaList() {
  const { anchor, occurrences, loading, tz, goTo } = useCalendar(useShallow((s) => ({ anchor: s.anchor, occurrences: s.occurrences, loading: s.loading, tz: s.tz, goTo: s.goTo })));
  const now = useNow(tz);
  // Les occurrences arrivent triées par début : les jours aussi (celles commencées avant vont sous le premier jour).
  const groups = useMemo(() => {
    const out = new Map<Day, EventOccurrence[]>();
    for (const o of occurrences) {
      const day = dayOf(o.start) < anchor ? anchor : dayOf(o.start);
      const list = out.get(day);
      if (list) list.push(o);
      else out.set(day, [o]);
    }
    return [...out.entries()];
  }, [occurrences, anchor]);
  if (groups.length === 0) return loading ? null : <p className="px-6 pt-16 text-center text-[13px] text-muted">{tr("calendar:emptyList")}</p>;
  return (
    <div className="h-full overflow-y-auto pb-6">
      {groups.map(([day, list]) => (
        <div key={day} className="[content-visibility:auto]">
          <button onClick={() => goTo(day, "day")} className="press sticky top-0 z-[1] flex w-full items-baseline gap-2 bg-bg/90 px-5 pb-1 pt-4 text-left backdrop-blur">
            <span className="text-[13px] font-semibold capitalize">{dtf({ weekday: "long", day: "numeric", month: "long", timeZone: "UTC" }).format(asDate(day))}</span>
            {day === now.day && <span className="text-[11.5px] font-medium text-accent">{tr("calendar:today")}</span>}
          </button>
          {list.map((o) => <OccurrenceRow key={`${o.eventId}-${o.start}`} occ={o} />)}
        </div>
      ))}
    </div>
  );
}

/** Ligne d'une occurrence dans une liste (vue « Liste », résultats de recherche). */
function OccurrenceRow({ occ: o }: { occ: EventOccurrence }) {
  return (
    <EventButton occ={o} className="mx-3 mb-1 flex w-[calc(100%-1.5rem)] items-center gap-3 !border-l-0 !bg-transparent px-2 py-1.5 text-[13px] hover:!bg-hover">
      <Dot calendarId={o.calendarId} className="h-2.5 w-2.5" />
      <span className="tnum w-28 shrink-0 text-[12px] text-muted">{o.allDay ? tr("calendar:allDay") : `${timeText(o.start)} – ${timeText(o.end)}`}</span>
      <span className="min-w-0 flex-1 truncate font-medium">{summaryOf(o)}</span>
      {o.location && <span className="max-w-[40%] truncate text-[12px] text-muted">{o.location}</span>}
      {o.recurring && <Repeat size={12} className="shrink-0 text-faint" aria-label={tr("calendar:recurring")} />}
    </EventButton>
  );
}

/** Résultats de la recherche : à venir, puis passés ; chaque date mène à son jour. */
function SearchResults() {
  const { results, tz, goTo, setQuery } = useCalendar(useShallow((s) => ({ results: s.results, tz: s.tz, goTo: s.goTo, setQuery: s.setQuery })));
  const today = useNow(tz).day;
  if (results.length === 0) return <p className="px-6 pt-16 text-center text-[13px] text-muted">{tr("calendar:noResults")}</p>;
  const date = dtf({ weekday: "short", day: "numeric", month: "long", year: "numeric", timeZone: "UTC" });
  return (
    <div className="h-full overflow-y-auto pb-6" aria-label={tr("calendar:results")}>
      {results.map((o, i) => {
        const day = dayOf(o.start);
        // Comme le moteur : à venir tant qu'elle n'est pas finie avant aujourd'hui.
        const past = (x: EventOccurrence) => x.end <= today;
        const heading = i === 0 || past(o) !== past(results[i - 1]);
        return (
          <Fragment key={`${o.eventId}-${o.start}`}>
            {heading && <h3 className="px-5 pb-1 pt-4 text-[11px] font-semibold uppercase tracking-wide text-faint">{tr(past(o) ? "calendar:past" : "calendar:upcoming")}</h3>}
            <button onClick={() => { setQuery(""); goTo(day, "day"); }} className="press block px-5 pt-1.5 text-left text-[12px] font-medium capitalize text-muted hover:text-fg">
              {date.format(asDate(day))}
            </button>
            <OccurrenceRow occ={o} />
          </Fragment>
        );
      })}
    </div>
  );
}

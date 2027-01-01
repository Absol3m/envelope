import { CalendarDays, ChevronLeft, ChevronRight, List, Repeat, Rows3, Square } from "lucide-react";
import { Fragment, lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { useShallow } from "zustand/react/shallow";
import type { EventOccurrence } from "@/lib/api";
import { summaryOf, useCalendar, weekStart } from "@/lib/calendar";
import { blocks, inLane, rangeOf, spans, type CalendarView as View } from "@/lib/calendarLayout";
import { addDays, asDate, dayOf, diffDays, nowIn, type Day } from "@/lib/days";
import { dtf } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { dragRegion, isEditable } from "@/lib/platform";
import { useModuleKeys } from "@/hooks/useModuleKeys";
import { cn } from "@/lib/utils";
import { Segmented } from "../ui/controls";
import { btnGhost, IconButton, Spinner } from "../ui/primitives";

const EventPanel = lazy(() => import("./EventPanel").then((m) => ({ default: m.EventPanel })));

/** Hauteur d'une heure dans la grille (px). */
const HOUR = 48;
/** Lignes d'événements d'une case du mois avant « +n ». */
const MONTH_LINES = 3;

/** Heure murale (`AAAA-MM-JJTHH:MM`) ou date, en `Date` UTC : à formater avec `timeZone: "UTC"`. */
const wall = (at: string) => new Date(at.length > 10 ? `${at}:00Z` : `${at}T00:00:00Z`);
export const timeText = (at: string) => dtf({ hour: "numeric", minute: "2-digit", timeZone: "UTC" }).format(wall(at));
const days = (from: Day, to: Day) => Array.from({ length: diffDays(from, to) }, (_, i) => addDays(from, i));

/** Couleur de l'agenda d'un événement. */
const useColor = (calendarId: number) => useCalendar((s) => s.calendars.find((c) => c.id === calendarId)?.color ?? "#3b82f6");

function Dot({ calendarId, className }: { calendarId: number; className: string }) {
  return <span className={cn("shrink-0 rounded-full", className)} style={{ background: useColor(calendarId) }} />;
}

/** Espace « Agenda » : vue (jour, semaine, mois, liste) et, à droite, l'événement choisi. */
export function CalendarView() {
  const { view, selected } = useCalendar(useShallow((s) => ({ view: s.view, selected: s.selected })));
  useEffect(() => { void useCalendar.getState().refresh(); }, []);
  useCalendarShortcuts();
  return (
    <div className="col-span-2 col-start-2 row-span-2 row-start-1 flex min-h-0 bg-bg">
      <section className="flex min-w-0 flex-1 flex-col" aria-label={tr("calendar:title")}>
        <Toolbar />
        <div className="relative min-h-0 flex-1">
          {view === "month" ? <MonthGrid /> : view === "list" ? <AgendaList /> : <TimeGrid />}
        </div>
      </section>
      {selected && <Suspense fallback={null}><EventPanel /></Suspense>}
    </div>
  );
}

/** T : aujourd'hui ; J/K ou flèches : période suivante ou précédente ; D, W, M, L : vues ; Échap : fermer l'événement. */
function useCalendarShortcuts() {
  useModuleKeys("calendar", (e) => {
    if (isEditable(e.target) || e.metaKey || e.ctrlKey || e.altKey) return;
    const s = useCalendar.getState();
    const views: Record<string, View> = { d: "day", w: "week", m: "month", l: "list" };
    if (e.key === "Escape" && s.selected) { void s.select(null); return; }
    if (e.key === "t") s.today();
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
  const { view, anchor, loading, setView, step, today } = useCalendar(useShallow((s) => ({ view: s.view, anchor: s.anchor, loading: s.loading, setView: s.setView, step: s.step, today: s.today })));
  return (
    <div {...dragRegion} className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-3">
      <button onClick={today} className={cn(btnGhost, "h-7 px-2.5 text-[12.5px]")} title={tr("calendar:todayKey")}>{tr("calendar:today")}</button>
      <IconButton label={tr("calendar:previous")} kbd="K" onClick={() => step(-1)}><ChevronLeft size={16} /></IconButton>
      <IconButton label={tr("calendar:next")} kbd="J" onClick={() => step(1)}><ChevronRight size={16} /></IconButton>
      <h2 className="min-w-0 flex-1 truncate text-[15px] font-semibold tracking-tight first-letter:uppercase">{title(view, anchor)}</h2>
      {loading && <Spinner />}
      <Segmented<View> value={view} onChange={setView} options={[
        { value: "day", label: tr("calendar:view.day"), icon: Square },
        { value: "week", label: tr("calendar:view.week"), icon: Rows3 },
        { value: "month", label: tr("calendar:view.month"), icon: CalendarDays },
        { value: "list", label: tr("calendar:view.list"), icon: List },
      ]} />
    </div>
  );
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

function EventButton({ occ, className, style, children }: { occ: EventOccurrence; className?: string; style?: CSSProperties; children: React.ReactNode }) {
  const active = useCalendar((s) => s.selected?.eventId === occ.eventId && s.selected.start === occ.start);
  const color = useColor(occ.calendarId);
  return (
    <button
      onClick={(e) => { e.stopPropagation(); void useCalendar.getState().select(occ); }}
      title={summaryOf(occ)}
      className={cn("press overflow-hidden rounded-md text-left text-[11.5px] leading-tight outline-none focus-visible:ring-2 focus-visible:ring-accent", occ.cancelled && "line-through opacity-60", active && "ring-2 ring-accent", className)}
      style={{ background: `color-mix(in srgb, ${color} 20%, var(--bg))`, borderLeft: `3px solid ${color}`, color: "var(--fg)", ...style }}
    >
      {children}
    </button>
  );
}

/** Bandeau des journées entières (et des événements de 24 h ou plus) au-dessus de la grille horaire. */
function AllDayLane({ occurrences, from, count }: { occurrences: EventOccurrence[]; from: Day; count: number }) {
  const lane = useMemo(() => spans(occurrences.filter(inLane), from, count), [occurrences, from, count]);
  if (lane.length === 0) return null;
  const rows = Math.max(...lane.map((s) => s.row)) + 1;
  return (
    <div className="grid shrink-0 gap-y-0.5 border-b border-border py-1" style={{ gridTemplateColumns: `56px repeat(${count}, minmax(0, 1fr))`, gridTemplateRows: `repeat(${rows}, 20px)` }}>
      <div className="row-span-full self-center pr-2 text-right text-[10.5px] text-faint" style={{ gridRow: `1 / span ${rows}` }}>{tr("calendar:allDay")}</div>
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
  const { view, anchor, occurrences, tz, goTo } = useCalendar(useShallow((s) => ({ view: s.view, anchor: s.anchor, occurrences: s.occurrences, tz: s.tz, goTo: s.goTo })));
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
            <div key={d} className="relative border-l border-border" style={{ backgroundImage: `repeating-linear-gradient(to bottom, transparent 0, transparent ${HOUR - 1}px, var(--border) ${HOUR - 1}px, var(--border) ${HOUR}px)` }}>
              {columns[i].map((b) => (
                <EventButton
                  key={`${b.occ.eventId}-${b.occ.start}`} occ={b.occ} className={cn("absolute px-1.5", b.bottom - b.top >= 40 ? "py-1" : "py-0 leading-[16px]")}
                  style={{ top: (b.top / 60) * HOUR + 1, height: Math.max(18, ((b.bottom - b.top) / 60) * HOUR - 2), left: `calc(${(b.column / b.columns) * 100}% + 2px)`, width: `calc(${100 / b.columns}% - 4px)` }}
                >
                  <span className="block truncate font-medium">{summaryOf(b.occ)}{b.bottom - b.top < 45 && <span className="font-normal opacity-75">{`, ${timeText(b.occ.start)}`}</span>}</span>
                  {b.bottom - b.top >= 45 && <span className="block truncate opacity-75">{timeText(b.occ.start)}{b.occ.location ? ` · ${b.occ.location}` : ""}</span>}
                  {b.occ.recurring && b.bottom - b.top >= 30 && <Repeat size={10} className="absolute right-1 top-1 opacity-60" aria-hidden />}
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
  const { anchor, occurrences, tz, goTo } = useCalendar(useShallow((s) => ({ anchor: s.anchor, occurrences: s.occurrences, tz: s.tz, goTo: s.goTo })));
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
                <div className={cn("border-l border-border first:border-l-0", d.slice(0, 7) !== month && "bg-hover/40")} style={{ gridColumn: col + 1, gridRow: "1 / -1" }} onDoubleClick={() => goTo(d, "day")} />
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
          {list.map((o) => (
              <EventButton key={`${o.eventId}-${o.start}`} occ={o} className="mx-3 mb-1 flex w-[calc(100%-1.5rem)] items-center gap-3 !border-l-0 !bg-transparent px-2 py-1.5 text-[13px] hover:!bg-hover">
                <Dot calendarId={o.calendarId} className="h-2.5 w-2.5" />
                <span className="tnum w-28 shrink-0 text-[12px] text-muted">{o.allDay ? tr("calendar:allDay") : `${timeText(o.start)} – ${timeText(o.end)}`}</span>
                <span className="min-w-0 flex-1 truncate font-medium">{summaryOf(o)}</span>
                {o.location && <span className="max-w-[40%] truncate text-[12px] text-muted">{o.location}</span>}
                {o.recurring && <Repeat size={12} className="shrink-0 text-faint" aria-label={tr("calendar:recurring")} />}
              </EventButton>
          ))}
        </div>
      ))}
    </div>
  );
}

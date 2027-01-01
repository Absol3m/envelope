/** Placement des occurrences dans les vues de l'agenda (calculs purs, testés dans `__tests__/calendarLayout.test.ts`). */
import type { EventOccurrence } from "./api";
import { addDays, addMinutes, dayOf, diffDays, minutesOf, startOfMonth, startOfWeek, wallAt, wallDiff, type Day } from "./days";

export type CalendarView = "day" | "week" | "month" | "list";
/** Jours de la vue « Liste ». */
export const LIST_DAYS = 30;

/** Jours montrés par une vue autour de `anchor` (`to` exclu). Le mois montre six semaines entières. */
export function rangeOf(view: CalendarView, anchor: Day, firstDay: number): { from: Day; to: Day } {
  switch (view) {
    case "day": return { from: anchor, to: addDays(anchor, 1) };
    case "week": { const from = startOfWeek(anchor, firstDay); return { from, to: addDays(from, 7) }; }
    case "month": { const from = startOfWeek(startOfMonth(anchor), firstDay); return { from, to: addDays(from, 42) }; }
    case "list": return { from: anchor, to: addDays(anchor, LIST_DAYS) };
  }
}

const DAY_MINUTES = 24 * 60;
/** Hauteur minimale d'un bloc (minutes) : un événement très court reste lisible et cliquable. */
const MIN_MINUTES = 20;

/** Dans le bandeau « journée entière » : journées entières et événements d'au moins 24 h. */
export function inLane(o: EventOccurrence): boolean {
  if (o.allDay) return true;
  const days = diffDays(dayOf(o.start), dayOf(o.end));
  return days > 1 || (days === 1 && minutesOf(o.end) >= minutesOf(o.start));
}

/** Dernier jour touché (inclus) : la fin est exclue (minuit pile ne compte pas). */
function lastDay(o: EventOccurrence): Day {
  if (o.allDay) return addDays(o.end, -1) < o.start ? o.start : addDays(o.end, -1);
  return minutesOf(o.end) === 0 && dayOf(o.end) > dayOf(o.start) ? addDays(dayOf(o.end), -1) : dayOf(o.end);
}

export interface Span {
  occ: EventOccurrence;
  /** Colonnes (jours) couvertes dans la rangée : `[col, col + len)`. */
  col: number;
  len: number;
  row: number;
  /** Commence avant la rangée / continue après. */
  before: boolean;
  after: boolean;
}

/** Bandes d'une rangée de `days` jours commençant à `from`, rangées sur le moins de lignes possible (les plus longues
 *  d'abord, comme la plupart des agendas). */
export function spans(occs: EventOccurrence[], from: Day, days: number): Span[] {
  const rows: boolean[][] = [];
  const items = occs
    .map((occ) => {
      const first = diffDays(from, dayOf(occ.start));
      const last = diffDays(from, lastDay(occ));
      return { occ, first, last };
    })
    .filter((x) => x.last >= 0 && x.first < days)
    .sort((a, b) => a.first - b.first || b.last - b.first - (a.last - a.first) || a.occ.start.localeCompare(b.occ.start));
  return items.map(({ occ, first, last }) => {
    const col = Math.max(0, first);
    const end = Math.min(days - 1, last);
    const free = (r: boolean[]) => { for (let i = col; i <= end; i++) if (r[i]) return false; return true; };
    let row = rows.findIndex(free);
    if (row < 0) row = rows.push(Array<boolean>(days).fill(false)) - 1;
    for (let i = col; i <= end; i++) rows[row][i] = true;
    return { occ, col, len: end - col + 1, row, before: first < 0, after: last > days - 1 };
  });
}

export interface Block {
  occ: EventOccurrence;
  /** Minutes depuis minuit, dans ce jour. */
  top: number;
  bottom: number;
  /** Colonne et nombre de colonnes du groupe d'événements qui se chevauchent. */
  column: number;
  columns: number;
}

/** Blocs d'un jour de la grille horaire (hors bandeau) ; ceux qui se chevauchent se partagent la largeur. */
export function blocks(occs: EventOccurrence[], day: Day): Block[] {
  const items = occs
    .filter((o) => !inLane(o) && dayOf(o.start) <= day && lastDay(o) >= day)
    .map((occ) => {
      const top = dayOf(occ.start) < day ? 0 : minutesOf(occ.start);
      const end = dayOf(occ.end) > day ? DAY_MINUTES : minutesOf(occ.end);
      return { occ, top, bottom: Math.min(DAY_MINUTES, Math.max(end, top + MIN_MINUTES)), column: 0, columns: 1 };
    })
    .sort((a, b) => a.top - b.top || b.bottom - a.bottom);
  // Groupes de blocs qui se chevauchent de proche en proche ; dans un groupe, première colonne libre.
  let group: Block[] = [];
  let groupEnd = -1;
  const close = () => { const n = Math.max(0, ...group.map((b) => b.column + 1)); for (const b of group) b.columns = n; group = []; };
  for (const b of items) {
    if (b.top >= groupEnd) { close(); groupEnd = -1; }
    const ends: number[] = [];
    for (const g of group) ends[g.column] = Math.max(ends[g.column] ?? -1, g.bottom);
    let column = ends.findIndex((end) => end <= b.top);
    if (column < 0) column = ends.length;
    b.column = column;
    group.push(b);
    groupEnd = Math.max(groupEnd, b.bottom);
  }
  close();
  return items;
}

/** Pas des heures quand on glisse dans la grille (minutes). */
export const SNAP = 15;
export const snap = (minutes: number) => Math.max(0, Math.min(DAY_MINUTES, Math.round(minutes / SNAP) * SNAP));

/** Occurrence glissée du jour `from` au jour `to` : à `minutes` dans la grille horaire (moins l'écart `grab` entre le
 *  pointeur et son début), sinon à la même heure ; la durée est gardée. */
export function moveTo(occ: Pick<EventOccurrence, "start" | "end" | "allDay">, from: Day, to: Day, minutes: number | null, grab = 0): { start: string; end: string } {
  const span = wallDiff(occ.start, occ.end);
  if (occ.allDay) {
    const start = addDays(occ.start, diffDays(from, to));
    return { start, end: addDays(start, span / DAY_MINUTES) };
  }
  const start = minutes === null ? wallAt(addDays(dayOf(occ.start), diffDays(from, to)), minutesOf(occ.start)) : wallAt(to, Math.max(0, minutes - grab));
  return { start, end: addMinutes(start, span) };
}

/** Fin étirée jusqu'à `minutes` du jour `day` : au moins un pas après le début. */
export function resizeTo(occ: Pick<EventOccurrence, "start">, day: Day, minutes: number): string {
  const end = wallAt(day, minutes);
  return wallDiff(occ.start, end) < SNAP ? addMinutes(occ.start, SNAP) : end;
}

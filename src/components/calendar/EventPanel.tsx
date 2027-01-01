import { Check, Circle, Clock, Crown, HelpCircle, Link2, MapPin, Repeat as RepeatIcon, Trash2, UserRound, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import type { EventOccurrence, Repeat, Weekday } from "@/lib/api";
import { calendarName, summaryOf, useCalendar } from "@/lib/calendar";
import { addDays, asDate, dayOf, type Day } from "@/lib/days";
import { displayName, dtf } from "@/lib/format";
import { locale, t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { cn, openExternal } from "@/lib/utils";
import { DetailRow, IconButton, Spinner } from "../ui/primitives";
import { timeText } from "./CalendarView";

const WEEKDAYS: Record<Weekday, number> = { MO: 0, TU: 1, WE: 2, TH: 3, FR: 4, SA: 5, SU: 6 };
/** Un lundi, pour nommer les jours. */
const A_MONDAY = "2024-01-01";

const dayName = (code: Weekday) => dtf({ weekday: "long", timeZone: "UTC" }).format(asDate(addDays(A_MONDAY, WEEKDAYS[code])));
const fullDate = (d: Day) => dtf({ weekday: "long", day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }).format(asDate(d));

/** « Toutes les 2 semaines le lundi et le jeudi, 10 fois » : la règle de répétition en clair. */
export function repeatText(r: Repeat): string {
  const parts = [tr(`calendar:repeat.${r.freq}`, { count: r.interval })];
  const days = r.byDay.map(({ nth, day }) =>
    nth === null ? dayName(day) : tr("calendar:repeat.nth", { nth: tr(`calendar:ordinal.${nth}`, { defaultValue: String(nth) }), day: dayName(day) }));
  if (days.length) parts.push(tr("calendar:repeat.onDays", { days: new Intl.ListFormat(locale(), { type: "conjunction" }).format(days) }));
  if (r.byMonthDay.length) parts.push(tr("calendar:repeat.onMonthDays", { days: r.byMonthDay.join(", ") }));
  if (r.count) parts.push(tr("calendar:repeat.times", { count: r.count }));
  if (r.until) parts.push(tr("calendar:repeat.until", { date: fullDate(r.until) }));
  return parts.join(" ");
}

/** Date et heures d'une occurrence, en clair. */
export function whenText(o: EventOccurrence): string {
  if (o.allDay) {
    const last = addDays(o.end, -1);
    return last > o.start ? dtf({ weekday: "long", day: "numeric", month: "long", timeZone: "UTC" }).formatRange(asDate(o.start), asDate(last)) : fullDate(o.start);
  }
  const sameDay = dayOf(o.start) === dayOf(o.end) || (o.end.endsWith("T00:00") && addDays(dayOf(o.start), 1) === dayOf(o.end));
  return sameDay
    ? tr("calendar:dayTime", { day: fullDate(dayOf(o.start)), from: timeText(o.start), to: timeText(o.end) })
    : tr("calendar:rangeTime", { from: `${fullDate(dayOf(o.start))} ${timeText(o.start)}`, to: `${fullDate(dayOf(o.end))} ${timeText(o.end)}` });
}

const STATUS = {
  accepted: { icon: Check, cls: "text-green-600" },
  tentative: { icon: HelpCircle, cls: "text-amber-500" },
  declined: { icon: X, cls: "text-danger" },
  delegated: { icon: UserRound, cls: "text-muted" },
  needsAction: { icon: Circle, cls: "text-faint" },
} as const;

/** Événement choisi : détail en lecture (le texte vient de l'organisateur ou d'un fichier : affiché comme texte). */
export function EventPanel() {
  const { selected, detail, calendars, tz, select, deleteEvent } = useCalendar(useShallow((s) => ({ selected: s.selected, detail: s.detail, calendars: s.calendars, tz: s.tz, select: s.select, deleteEvent: s.deleteEvent })));
  const backend = useMail((s) => s.backend);
  if (!selected) return null;
  const cal = calendars.find((c) => c.id === selected.calendarId);
  const remove = async () => {
    const key = selected.recurring ? "calendar:confirmDeleteSeries" : "calendar:confirmDelete";
    if (await backend.confirm(tr(key, { name: summaryOf(selected) }), tr("calendar:delete"))) await deleteEvent(selected.eventId);
  };
  return (
    <aside className="anim-fade-in flex w-[340px] shrink-0 flex-col border-l border-border bg-bg max-[1100px]:w-[300px]" aria-label={tr("calendar:eventLabel")}>
      <div className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-3">
        <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ background: cal?.color }} />
        <span className="min-w-0 flex-1 truncate text-[12.5px] text-muted">{cal ? calendarName(cal) : ""}</span>
        {detail && !detail.readOnly && <IconButton label={tr("calendar:delete")} onClick={() => void remove()}><Trash2 size={15} /></IconButton>}
        <IconButton label={tr("calendar:close")} kbd="Esc" onClick={() => void select(null)}><X size={16} /></IconButton>
      </div>
      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-5 py-4 text-[13px]">
        <h2 className={cn("select-text text-[18px] font-semibold leading-snug tracking-tight", selected.cancelled && "line-through")}>{summaryOf(selected)}</h2>
        {selected.cancelled && <p className="text-[12.5px] font-medium text-danger">{tr("calendar:cancelled")}</p>}
        <DetailRow icon={Clock}>
          <span className="first-letter:uppercase">{whenText(selected)}</span>
          {detail?.timezone && detail.timezone !== tz && !selected.allDay && <span className="block text-[12px] text-muted">{tr("calendar:eventZone", { zone: detail.timezone })}</span>}
        </DetailRow>
        {detail?.repeat && <DetailRow icon={RepeatIcon}><span className="first-letter:uppercase">{repeatText(detail.repeat)}</span></DetailRow>}
        {(detail?.location ?? selected.location) && <DetailRow icon={MapPin}><span className="select-text break-words">{detail?.location ?? selected.location}</span></DetailRow>}
        {detail?.url && (
          <DetailRow icon={Link2}>
            <button onClick={() => openExternal(detail.url!)} className="break-all text-left text-accent hover:underline">{detail.url}</button>
          </DetailRow>
        )}
        {!detail ? (
          <div className="flex justify-center pt-4"><Spinner /></div>
        ) : (
          <>
            {(detail.organizer || detail.attendees.length > 0) && (
              <div className="space-y-1.5">
                <p className="text-[10.5px] font-semibold uppercase tracking-wider text-faint">{tr("calendar:attendees", { count: detail.attendees.length })}</p>
                {detail.organizer && (
                  <p className="flex items-center gap-2"><Crown size={13} className="shrink-0 text-faint" /><span className="min-w-0 truncate">{displayName(detail.organizer.name, detail.organizer.email)}</span><span className="shrink-0 text-[11.5px] text-muted">{tr("calendar:organizer")}</span></p>
                )}
                {detail.attendees.map((a) => {
                  const s = STATUS[a.status];
                  const label = tr(`reader:invite.status.${a.status}`);
                  return (
                    <p key={a.email} className="flex items-center gap-2" title={`${a.email} · ${label}`}>
                      <s.icon size={13} className={cn("shrink-0", s.cls)} aria-label={label} />
                      <span className="min-w-0 truncate">{displayName(a.name, a.email)}</span>
                    </p>
                  );
                })}
              </div>
            )}
            {detail.description && <p className="select-text whitespace-pre-wrap break-words border-t border-border pt-4 text-[13px] leading-relaxed text-fg/90">{detail.description}</p>}
          </>
        )}
      </div>
    </aside>
  );
}

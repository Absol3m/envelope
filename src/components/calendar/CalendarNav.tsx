import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { ChevronLeft, ChevronRight, Download, Lock, Plus, Upload } from "lucide-react";
import { useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Calendar } from "@/lib/api";
import { CALENDAR_COLORS, calendarName, useCalendar, weekStart } from "@/lib/calendar";
import { rangeOf } from "@/lib/calendarLayout";
import { addDays, addMonths, asDate, nowIn, startOfMonth, systemTimeZone, type Day } from "@/lib/days";
import { dtf } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { cn } from "@/lib/utils";
import { ItemMenu, NameInput, NavHeading } from "../ui/nav";
import { IconButton, menuItemCls } from "../ui/primitives";

/** Barre latérale de l'espace « Agenda » : mini-calendrier, agendas (couleur, visibilité), fuseau d'affichage. */
export function CalendarNav() {
  return (
    <>
      <MiniMonth />
      <Calendars />
      <ZonePicker />
    </>
  );
}

/** Mois en miniature : la période affichée est surlignée, un jour choisi s'ouvre dans la vue courante. */
function MiniMonth() {
  const { anchor, view, tz, goTo } = useCalendar(useShallow((s) => ({ anchor: s.anchor, view: s.view, tz: s.tz, goTo: s.goTo })));
  const [month, setMonth] = useState<Day | null>(null);
  const shown = month ?? startOfMonth(anchor);
  const today = nowIn(tz).day;
  const { from: gridFrom } = rangeOf("month", shown, weekStart());
  const range = rangeOf(view === "list" ? "day" : view, anchor, weekStart());
  const cells = Array.from({ length: 42 }, (_, i) => addDays(gridFrom, i));
  const utc = { timeZone: "UTC" } as const;
  return (
    <div className="px-1.5 pb-2 max-[1100px]:hidden">
      <div className="flex items-center px-1 pb-1">
        <span className="min-w-0 flex-1 truncate text-[12.5px] font-semibold capitalize">{dtf({ month: "long", year: "numeric", ...utc }).format(asDate(shown))}</span>
        <IconButton label={tr("calendar:previousMonth")} onClick={() => setMonth(addMonths(shown, -1))}><ChevronLeft size={14} /></IconButton>
        <IconButton label={tr("calendar:nextMonth")} onClick={() => setMonth(addMonths(shown, 1))}><ChevronRight size={14} /></IconButton>
      </div>
      <div className="grid grid-cols-7 text-center text-[10.5px] text-faint">
        {cells.slice(0, 7).map((d) => <span key={d} className="py-0.5 capitalize">{dtf({ weekday: "narrow", ...utc }).format(asDate(d))}</span>)}
      </div>
      <div role="grid" aria-label={tr("calendar:miniMonth")} className="grid grid-cols-7 gap-y-px">
        {cells.map((d) => {
          const inRange = d >= range.from && d < range.to;
          return (
            <button
              key={d} onClick={() => { setMonth(null); goTo(d); }}
              aria-label={dtf({ dateStyle: "full", ...utc }).format(asDate(d))} aria-current={d === today ? "date" : undefined}
              className={cn("press tnum mx-auto grid h-6 w-6 place-items-center rounded-full text-[11.5px]",
                d === today ? "bg-accent font-semibold text-accent-fg" : inRange ? "bg-active text-fg" : d.slice(0, 7) !== shown.slice(0, 7) ? "text-faint hover:bg-hover" : "text-fg hover:bg-hover")}
            >
              {+d.slice(8)}
            </button>
          );
        })}
      </div>
    </div>
  );
}

function Calendars() {
  const { calendars, toggleVisible, createCalendar, updateCalendar, deleteCalendar, importIcs, exportIcs } = useCalendar(
    useShallow((s) => ({ calendars: s.calendars, toggleVisible: s.toggleVisible, createCalendar: s.createCalendar, updateCalendar: s.updateCalendar, deleteCalendar: s.deleteCalendar, importIcs: s.importIcs, exportIcs: s.exportIcs })),
  );
  const backend = useMail((s) => s.backend);
  const [naming, setNaming] = useState<{ id: number | null; name: string } | null>(null);
  const done = async () => {
    if (!naming) return;
    const name = naming.name.trim();
    setNaming(null);
    if (!name) return;
    if (naming.id === null) await createCalendar(name);
    else await updateCalendar(naming.id, { name });
  };
  const remove = async (c: Calendar) => {
    if (await backend.confirm(tr("calendar:confirmDeleteCalendar", { name: calendarName(c), count: c.count }), tr("calendar:delete"))) await deleteCalendar(c.id);
  };
  return (
    <>
      <NavHeading action={<IconButton label={tr("calendar:newCalendar")} tooltipSide="right" onClick={() => setNaming({ id: null, name: "" })}><Plus size={14} /></IconButton>}>
        {tr("calendar:calendars")}
      </NavHeading>
      {calendars.map((c) => naming?.id === c.id ? (
        <NameInput key={c.id} value={naming.name} onChange={(name) => setNaming({ id: c.id, name })} onDone={() => void done()} onCancel={() => setNaming(null)} label={tr("calendar:calendarName")} />
      ) : (
        <div key={c.id} className="group/item relative flex h-8 items-center gap-2.5 rounded-lg px-2.5 text-[13px] hover:bg-hover">
          <input
            type="checkbox" checked={c.visible} onChange={() => void toggleVisible(c.id)} aria-label={tr("calendar:showCalendar", { name: calendarName(c) })}
            className="h-3.5 w-3.5 shrink-0 cursor-pointer appearance-none rounded-[4px] border-2 checked:bg-[var(--c)]" style={{ borderColor: c.color, ["--c" as string]: c.color }}
          />
          <span className={cn("min-w-0 flex-1 truncate max-[1100px]:hidden", !c.visible && "text-muted")}>{calendarName(c)}</span>
          {c.readOnly && <Lock size={12} className="shrink-0 text-faint" aria-label={tr("calendar:readOnly")} />}
          <ItemMenu label={tr("calendar:optionsFor", { name: calendarName(c) })}>
            <div className="flex flex-wrap gap-1.5 px-2.5 py-2" role="group" aria-label={tr("calendar:color")}>
              {CALENDAR_COLORS.map((color) => (
                <Dropdown.Item key={color} onSelect={() => void updateCalendar(c.id, { color })} aria-label={color}
                  className={cn("h-5 w-5 cursor-default rounded-full outline-none ring-offset-2 ring-offset-elevated data-[highlighted]:ring-2 data-[highlighted]:ring-border", c.color === color && "ring-2 ring-fg/60")} style={{ background: color }} />
              ))}
            </div>
            {!c.syncAccountId && <Dropdown.Item className={menuItemCls} onSelect={() => setNaming({ id: c.id, name: c.name ?? calendarName(c) })}>{tr("calendar:rename")}</Dropdown.Item>}
            {!c.readOnly && <Dropdown.Item className={cn(menuItemCls, "flex items-center gap-2")} onSelect={() => void importIcs(c.id)}><Download size={13} /> {tr("calendar:import")}</Dropdown.Item>}
            <Dropdown.Item className={cn(menuItemCls, "flex items-center gap-2")} onSelect={() => void exportIcs(c)}><Upload size={13} /> {tr("calendar:export")}</Dropdown.Item>
            {c.deletable && <Dropdown.Item className={cn(menuItemCls, "text-danger")} onSelect={() => void remove(c)}>{tr("calendar:deleteCalendar")}</Dropdown.Item>}
          </ItemMenu>
        </div>
      ))}
      {naming?.id === null && <NameInput value={naming.name} onChange={(name) => setNaming({ id: null, name })} onDone={() => void done()} onCancel={() => setNaming(null)} label={tr("calendar:calendarName")} placeholder={tr("calendar:newCalendar")} />}
    </>
  );
}

/** Fuseau d'affichage : celui de la machine par défaut (il suit alors les voyages), ou un fuseau choisi. */
function ZonePicker() {
  const { tz, setTz } = useCalendar(useShallow((s) => ({ tz: s.tz, setTz: s.setTz })));
  const system = systemTimeZone();
  const zones = useMemo(() => {
    try { return Intl.supportedValuesOf("timeZone"); } catch { return [system]; }
  }, [system]);
  const chosen = tz === system ? "" : tz;
  return (
    <label className="mt-4 block px-2.5 max-[1100px]:hidden">
      <span className="text-[10.5px] font-semibold uppercase tracking-wider text-faint">{tr("calendar:timeZone")}</span>
      <select value={chosen} onChange={(e) => setTz(e.target.value || null)} className="mt-1 h-7 w-full rounded-md border border-border bg-bg px-1.5 text-[12px]">
        <option value="">{tr("calendar:systemZone", { zone: system })}</option>
        {zones.map((z) => <option key={z} value={z}>{z.replaceAll("_", " ")}</option>)}
      </select>
    </label>
  );
}

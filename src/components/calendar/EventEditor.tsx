import { Bell, Clock, Globe, Link2, MapPin, Plus, Repeat as RepeatIcon, Users, X } from "lucide-react";
import { useMemo, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import type { EventDraft, Repeat, RepeatFreq } from "@/lib/api";
import { calendarName, myAddresses, useCalendar } from "@/lib/calendar";
import { ALARM_CHOICES, alarmText, dayName, presetOf, presets, presetText, repeatText, WEEKDAYS, withPreset, type RepeatPreset } from "@/lib/calendarRepeat";
import { addDays, addMinutes, dayOf, minutesOf, timeZones, wallAt, wallDiff } from "@/lib/days";
import { displayName } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { isMac } from "@/lib/platform";
import { useMail } from "@/lib/store";
import { RecipientField } from "../RecipientField";
import { cn, sameAddr } from "@/lib/utils";
import { Switch } from "../ui/controls";
import { btnGhost, btnPrimary, IconButton, inputCls } from "../ui/primitives";

const field = cn(inputCls, "h-8 px-2");
const hhmm = (at: string) => at.slice(11, 16);


function Row({ icon: Icon, children }: { icon: React.ComponentType<{ size?: number; className?: string }>; children: ReactNode }) {
  return (
    <div className="flex gap-3 py-1.5">
      <Icon size={15} className="mt-2 shrink-0 text-faint" />
      <div className="min-w-0 flex-1 space-y-2">{children}</div>
    </div>
  );
}

/** Éditeur d'un événement (nouveau ou existant), à la place du détail. */
export function EventEditor() {
  const { editing, detail, calendars, tz, setDraft, cancelEdit, saveEdit } = useCalendar(useShallow((s) => ({ editing: s.editing, detail: s.detail, calendars: s.calendars, tz: s.tz, setDraft: s.setDraft, cancelEdit: s.cancelEdit, saveEdit: s.saveEdit })));
  if (!editing) return null;
  const d = editing.draft;
  // Invitation reçue : l'organisateur en décide ; seuls nos rappels, notre disponibilité et l'agenda changent ici.
  const invitedBy = editing.occ && detail && !detail.own ? detail.organizer : null;
  const cal = calendars.find((c) => c.id === d.calendarId);
  const writable = calendars.filter((c) => !c.readOnly);
  const valid = d.allDay ? d.end > d.start : d.end >= d.start;
  const save = () => { if (valid) void saveEdit(); };
  return (
    <aside
      className="anim-fade-in flex w-[340px] shrink-0 flex-col border-l border-border bg-bg max-[1100px]:w-[300px]"
      aria-label={tr(editing.occ ? "calendar:editEvent" : "calendar:newEvent")}
      onKeyDown={(e) => {
        if (e.key === "Escape") { e.stopPropagation(); cancelEdit(); }
        else if (e.key === "Enter" && (isMac ? e.metaKey : e.ctrlKey)) { e.preventDefault(); save(); }
      }}
    >
      <div className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-3">
        <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ background: cal?.color }} />
        <select value={d.calendarId} onChange={(e) => setDraft({ calendarId: +e.target.value })} aria-label={tr("calendar:calendar")} disabled={!!editing.occ?.rid} className="min-w-0 flex-1 truncate bg-transparent text-[12.5px] text-muted outline-none">
          {writable.map((c) => <option key={c.id} value={c.id}>{calendarName(c)}</option>)}
        </select>
        <IconButton label={tr("calendar:cancel")} kbd="Esc" onClick={cancelEdit}><X size={16} /></IconButton>
      </div>
      <div className="min-h-0 flex-1 space-y-1 overflow-y-auto px-5 py-4 text-[13px]">
        {invitedBy && <p className="mb-2 rounded-md bg-bg-subtle px-2.5 py-2 text-[12px] text-muted">{tr("calendar:invitedBy", { name: displayName(invitedBy.name, invitedBy.email) })}</p>}
        <fieldset disabled={!!invitedBy} className="contents [&_:disabled]:opacity-60">
        <input
          autoFocus value={d.summary} onChange={(e) => setDraft({ summary: e.target.value })} placeholder={tr("calendar:titlePlaceholder")} aria-label={tr("calendar:eventTitle")}
          className="selectable mb-2 w-full bg-transparent text-[18px] font-semibold tracking-tight outline-none placeholder:text-faint"
        />
        <Row icon={Clock}>
          <label className="flex items-center gap-2.5 text-[13px]">
            <Switch checked={d.allDay} onChange={(allDay) => setDraft(toggleAllDay(d, allDay, tz))} label={tr("calendar:allDay")} />
            {tr("calendar:allDay")}
          </label>
          <When draft={d} onChange={setDraft} />
          {!valid && <p className="text-[12px] text-danger">{tr("calendar:endBeforeStart")}</p>}
        </Row>
        {!d.allDay && (
          <Row icon={Globe}>
            <select value={d.timezone ?? ""} onChange={(e) => setDraft({ timezone: e.target.value || null })} aria-label={tr("calendar:timeZone")} className={field}>
              <option value="">{tr("calendar:floating")}</option>
              {timeZones().map((z) => <option key={z} value={z}>{z}</option>)}
            </select>
          </Row>
        )}
        <Row icon={RepeatIcon}><RepeatField draft={d} onChange={setDraft} /></Row>
        </fieldset>
        <Row icon={Bell}><Alarms draft={d} onChange={setDraft} /></Row>
        <div className="flex items-center gap-3 py-1.5">
          <span className="w-[15px]" />
          <select value={d.busy ? "busy" : "free"} onChange={(e) => setDraft({ busy: e.target.value === "busy" })} aria-label={tr("calendar:availability")} className={cn(field, "w-auto")}>
            <option value="busy">{tr("calendar:busy")}</option>
            <option value="free">{tr("calendar:free")}</option>
          </select>
        </div>
        <fieldset disabled={!!invitedBy} className="contents [&_:disabled]:opacity-60">
        {!invitedBy && <Row icon={Users}><Attendees draft={d} onChange={setDraft} /></Row>}
        <Row icon={MapPin}>
          <input value={d.location ?? ""} onChange={(e) => setDraft({ location: e.target.value || null })} placeholder={tr("calendar:location")} aria-label={tr("calendar:location")} className={field} />
        </Row>
        <Row icon={Link2}>
          <input type="url" value={d.url ?? ""} onChange={(e) => setDraft({ url: e.target.value || null })} placeholder={tr("calendar:link")} aria-label={tr("calendar:link")} className={field} />
        </Row>
        <textarea
          value={d.description ?? ""} onChange={(e) => setDraft({ description: e.target.value || null })} placeholder={tr("calendar:notes")} aria-label={tr("calendar:notes")} rows={5}
          className={cn(inputCls, "mt-2 h-auto resize-y py-2 leading-relaxed disabled:opacity-60")}
        />
        </fieldset>
      </div>
      <div className="flex shrink-0 justify-end gap-2 border-t border-border px-4 py-3">
        <button onClick={cancelEdit} className={btnGhost}>{tr("calendar:cancel")}</button>
        <button onClick={save} disabled={!valid} className={btnPrimary} title={isMac ? "⌘↵" : "Ctrl+↵"}>{tr("calendar:save")}</button>
      </div>
    </aside>
  );
}

/** Participants (invités par courrier à l'enregistrement) et, si on a plusieurs adresses, celle qui invite. */
function Attendees({ draft: d, onChange }: { draft: EventDraft; onChange(p: Partial<EventDraft>): void }) {
  const { backend, accounts } = useMail(useShallow((s) => ({ backend: s.backend, accounts: s.accounts })));
  const mine = useMemo(() => myAddresses(), [accounts]); // eslint-disable-line react-hooks/exhaustive-deps
  const organizer = d.organizer ?? mine[0] ?? null;
  const accountId = organizer && mine.find((m) => sameAddr(m.email, organizer.email))?.accountId;
  if (!accountId) return <p className="pt-1.5 text-[12px] text-muted">{tr("calendar:noAccountToInvite")}</p>;
  return (
    <>
      <RecipientField
        boxed label={tr("calendar:attendeesField")} placeholder={tr("calendar:addAttendees")} backend={backend} accountId={accountId}
        value={d.attendees.map((p) => ({ address: p.email, name: p.name }))}
        onChange={(list) => onChange({ attendees: list.map((r) => ({ email: r.address, name: r.name ?? null })), organizer: d.organizer ?? organizer })}
      />
      {d.attendees.length > 0 && mine.length > 1 && (
        <select value={organizer?.email ?? ""} onChange={(e) => onChange({ organizer: mine.find((m) => m.email === e.target.value) ?? null })} aria-label={tr("calendar:inviteFrom")} className={field}>
          {mine.map((m) => <option key={m.email} value={m.email}>{tr("calendar:inviteFromAddress", { address: m.email })}</option>)}
        </select>
      )}
      {d.attendees.length > 0 && <p className="text-[11.5px] text-muted">{tr("calendar:invitesSent")}</p>}
    </>
  );
}

/** Journée entière ↔ heures : la journée du début, de 9 h à 10 h ; ou les jours couverts. */
function toggleAllDay(d: EventDraft, allDay: boolean, tz: string): Partial<EventDraft> {
  const first = dayOf(d.start);
  if (allDay) {
    const last = d.end.length > 10 && minutesOf(d.end) === 0 ? addDays(dayOf(d.end), -1) : dayOf(d.end);
    return { allDay, start: first, end: addDays(last < first ? first : last, 1), timezone: null, busy: false, alarms: [] };
  }
  return { allDay, start: wallAt(first, 9 * 60), end: wallAt(first, 10 * 60), timezone: tz, busy: true, alarms: [] };
}

/** Début et fin : dates (journée entière, fin affichée incluse) ou dates et heures ; la durée suit le début. */
function When({ draft: d, onChange }: { draft: EventDraft; onChange(p: Partial<EventDraft>): void }) {
  if (d.allDay) {
    const last = addDays(d.end, -1);
    return (
      <div className="flex items-center gap-2">
        <input type="date" value={d.start} onChange={(e) => e.target.value && onChange({ start: e.target.value, end: addDays(e.target.value, Math.max(1, wallDiff(d.start, d.end) / 1440)) })} aria-label={tr("calendar:starts")} className={field} />
        <span className="text-faint">–</span>
        <input type="date" value={last} min={d.start} onChange={(e) => e.target.value && onChange({ end: addDays(e.target.value, 1) })} aria-label={tr("calendar:ends")} className={field} />
      </div>
    );
  }
  const span = wallDiff(d.start, d.end);
  const setStart = (start: string) => onChange({ start, end: addMinutes(start, span) });
  return (
    <div className="grid grid-cols-[1fr_auto] gap-2">
      <input type="date" value={dayOf(d.start)} onChange={(e) => e.target.value && setStart(`${e.target.value}T${hhmm(d.start)}`)} aria-label={tr("calendar:startDate")} className={field} />
      <input type="time" value={hhmm(d.start)} onChange={(e) => e.target.value && setStart(`${dayOf(d.start)}T${e.target.value}`)} aria-label={tr("calendar:startTime")} className={cn(field, "w-[96px]")} />
      <input type="date" value={dayOf(d.end)} onChange={(e) => e.target.value && onChange({ end: `${e.target.value}T${hhmm(d.end)}` })} aria-label={tr("calendar:endDate")} className={field} />
      <input type="time" value={hhmm(d.end)} onChange={(e) => e.target.value && onChange({ end: `${dayOf(d.end)}T${e.target.value}` })} aria-label={tr("calendar:endTime")} className={cn(field, "w-[96px]")} />
    </div>
  );
}

const FREQS: RepeatFreq[] = ["daily", "weekly", "monthly", "yearly"];

/** Répétition : préréglages selon le jour de début, ou règle personnalisée (rythme, jours, fin). */
function RepeatField({ draft: d, onChange }: { draft: EventDraft; onChange(p: Partial<EventDraft>): void }) {
  const start = dayOf(d.start);
  const preset = presetOf(d.repeat, start);
  const choices = useMemo(() => presets(start), [start]);
  const r = d.repeat;
  const set = (patch: Partial<Repeat>) => r && onChange({ repeat: { ...r, ...patch } });
  const end = !r ? "never" : r.count ? "count" : r.until ? "until" : "never";
  return (
    <>
      <select value={preset} onChange={(e) => onChange({ repeat: withPreset(e.target.value as RepeatPreset, start, r) })} aria-label={tr("calendar:repeats")} className={field}>
        <option value="none">{tr("calendar:preset.none")}</option>
        {choices.map((p) => <option key={p.key} value={p.key}>{presetText(p.key, start)}</option>)}
        <option value="custom">{preset === "custom" && r ? repeatText(r) : tr("calendar:preset.custom")}</option>
      </select>
      {preset === "custom" && r && (
        <div className="space-y-2 rounded-lg border border-border p-2.5">
          <div className="flex items-center gap-2">
            <span className="whitespace-nowrap text-[12.5px] text-muted">{tr(`calendar:every.${r.freq}`, { defaultValue: tr("calendar:every.daily") })}</span>
            <input type="number" min={1} max={999} value={r.interval} onChange={(e) => set({ interval: Math.max(1, Math.min(999, +e.target.value || 1)) })} aria-label={tr("calendar:interval")} className={cn(field, "w-16")} />
            <select value={r.freq} onChange={(e) => set({ freq: e.target.value as RepeatFreq, byDay: [], byMonthDay: [] })} aria-label={tr("calendar:frequency")} className={field}>
              {FREQS.map((f) => <option key={f} value={f}>{tr(`calendar:unit.${f}`, { count: r.interval })}</option>)}
            </select>
          </div>
          {r.freq === "weekly" && (
            <div className="flex gap-1" role="group" aria-label={tr("calendar:onDays")}>
              {WEEKDAYS.map((day) => {
                const on = r.byDay.some((x) => x.day === day);
                return (
                  <button
                    key={day} type="button" aria-pressed={on} title={dayName(day)}
                    onClick={() => set({ byDay: on ? r.byDay.filter((x) => x.day !== day) : [...r.byDay, { nth: null, day }].sort((a, b) => WEEKDAYS.indexOf(a.day) - WEEKDAYS.indexOf(b.day)) })}
                    className={cn("press grid h-7 w-7 place-items-center rounded-full text-[11.5px] font-medium", on ? "bg-accent text-accent-fg" : "bg-hover text-muted")}
                  >
                    {dayName(day, "short").replace(".", "")}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      )}
      {r && (
        <div className="flex items-center gap-2">
          <select
            value={end} aria-label={tr("calendar:repeatEnd")} className={cn(field, "w-auto")}
            onChange={(e) => set(e.target.value === "count" ? { count: r.count ?? 10, until: null } : e.target.value === "until" ? { count: null, until: r.until ?? addDays(start, 30) } : { count: null, until: null })}
          >
            <option value="never">{tr("calendar:endNever")}</option>
            <option value="until">{tr("calendar:endOn")}</option>
            <option value="count">{tr("calendar:endAfter")}</option>
          </select>
          {end === "until" && <input type="date" value={r.until ?? ""} min={start} onChange={(e) => e.target.value && set({ until: e.target.value })} aria-label={tr("calendar:endOn")} className={field} />}
          {end === "count" && (
            <>
              <input type="number" min={1} max={9999} value={r.count ?? 1} onChange={(e) => set({ count: Math.max(1, Math.min(9999, +e.target.value || 1)) })} aria-label={tr("calendar:endAfter")} className={cn(field, "w-20")} />
              <span className="text-[12.5px] text-muted">{tr("calendar:occurrences", { count: r.count ?? 1 })}</span>
            </>
          )}
        </div>
      )}
    </>
  );
}

/** Rappels : choix adaptés aux journées entières ; ceux venus d'ailleurs restent proposés tels quels. */
function Alarms({ draft: d, onChange }: { draft: EventDraft; onChange(p: Partial<EventDraft>): void }) {
  const base = d.allDay ? ALARM_CHOICES.allDay : ALARM_CHOICES.timed;
  const choices = (current: number) => (base.includes(current) ? base : [current, ...base]);
  const replace = (i: number, minutes: number) => onChange({ alarms: d.alarms.map((a, j) => (j === i ? { minutes } : a)) });
  const next = base.find((m) => !d.alarms.some((a) => a.minutes === m)) ?? base[0];
  return (
    <>
      {d.alarms.map((a, i) => (
        <div key={i} className="flex items-center gap-1">
          <select value={a.minutes} onChange={(e) => replace(i, +e.target.value)} aria-label={tr("calendar:reminder")} className={field}>
            {choices(a.minutes).map((m) => <option key={m} value={m}>{alarmText(m, d.allDay)}</option>)}
          </select>
          <IconButton label={tr("calendar:removeReminder")} onClick={() => onChange({ alarms: d.alarms.filter((_, j) => j !== i) })}><X size={14} /></IconButton>
        </div>
      ))}
      <button type="button" onClick={() => onChange({ alarms: [...d.alarms, { minutes: next }] })} className="press inline-flex items-center gap-1 pt-1 text-[12.5px] font-medium text-accent hover:underline">
        <Plus size={13} /> {tr("calendar:addReminder")}
      </button>
    </>
  );
}

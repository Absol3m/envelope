/** Répétitions et rappels d'un événement, en clair (calculs purs, testés dans `__tests__/calendarRepeat.test.ts`). */
import type { EventOccurrence, Repeat, RepeatDay, Weekday } from "./api";
import { addDays, asDate, dayOf, type Day } from "./days";
import { dtf } from "./format";
import { locale, t as tr } from "./i18n";

export const WEEKDAYS: Weekday[] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
/** Un lundi, pour nommer les jours. */
const A_MONDAY = "2024-01-01";

export const dayName = (code: Weekday, style: "long" | "short" | "narrow" = "long") =>
  dtf({ weekday: style, timeZone: "UTC" }).format(asDate(addDays(A_MONDAY, WEEKDAYS.indexOf(code))));
export const fullDate = (d: Day) => dtf({ weekday: "long", day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }).format(asDate(d));

/** Jour de la semaine d'une date. */
export const weekdayOf = (d: Day): Weekday => WEEKDAYS[(asDate(d).getUTCDay() + 6) % 7];
/** Rang du jour dans le mois : 1 à 5, et -1 si c'est le dernier de ce jour-là. */
export function nthOf(d: Day): { nth: number; last: boolean } {
  const date = +d.slice(8);
  return { nth: Math.ceil(date / 7), last: addDays(d, 7).slice(5, 7) !== d.slice(5, 7) };
}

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

export type RepeatPreset = "none" | "daily" | "weekdays" | "weekly" | "monthlyDay" | "monthlyNth" | "monthlyLast" | "yearly" | "custom";

const rule = (freq: Repeat["freq"], byDay: RepeatDay[] = [], byMonthDay: number[] = []): Repeat =>
  ({ freq, interval: 1, count: null, until: null, byDay, byMonthDay });

/** Répétitions proposées pour un événement qui commence ce jour-là (la fin de la répétition est reprise de `base`). */
export function presets(start: Day): { key: Exclude<RepeatPreset, "none" | "custom">; repeat: Repeat }[] {
  const wd = weekdayOf(start);
  const { nth, last } = nthOf(start);
  const out: { key: Exclude<RepeatPreset, "none" | "custom">; repeat: Repeat }[] = [
    { key: "daily", repeat: rule("daily") },
    { key: "weekdays", repeat: rule("weekly", WEEKDAYS.slice(0, 5).map((day) => ({ nth: null, day }))) },
    { key: "weekly", repeat: rule("weekly") },
    { key: "monthlyDay", repeat: rule("monthly") },
  ];
  if (nth <= 4) out.push({ key: "monthlyNth", repeat: rule("monthly", [{ nth, day: wd }]) });
  if (last) out.push({ key: "monthlyLast", repeat: rule("monthly", [{ nth: -1, day: wd }]) });
  out.push({ key: "yearly", repeat: rule("yearly") });
  return out;
}

/** Texte d'un préréglage pour ce jour (« Chaque semaine le mardi », « Chaque mois le 2e mardi »…). */
export function presetText(key: RepeatPreset, start: Day): string {
  const wd = weekdayOf(start);
  const { nth } = nthOf(start);
  switch (key) {
    case "weekly": return tr("calendar:preset.weekly", { day: dayName(wd) });
    case "monthlyDay": return tr("calendar:preset.monthlyDay", { day: +start.slice(8) });
    case "monthlyNth": return tr("calendar:preset.monthlyNth", { nth: tr(`calendar:ordinal.${nth}`), day: dayName(wd) });
    case "monthlyLast": return tr("calendar:preset.monthlyNth", { nth: tr("calendar:ordinal.-1"), day: dayName(wd) });
    case "yearly": return tr("calendar:preset.yearly", { date: dtf({ day: "numeric", month: "long", timeZone: "UTC" }).format(asDate(start)) });
    default: return tr(`calendar:preset.${key}`);
  }
}

const sameDays = (a: RepeatDay[], b: RepeatDay[]) => a.length === b.length && a.every((x, i) => x.day === b[i].day && x.nth === b[i].nth);

/** Préréglage qui décrit cette règle (sa fin mise à part), sinon « personnalisée ». */
export function presetOf(r: Repeat | null, start: Day): RepeatPreset {
  if (!r) return "none";
  if (r.interval !== 1) return "custom";
  const found = presets(start).find(({ repeat: p }) => p.freq === r.freq && sameDays(p.byDay, r.byDay) && p.byMonthDay.length === 0 && r.byMonthDay.length === 0);
  return found?.key ?? "custom";
}

/** Règle d'un préréglage, en gardant la fin (date ou nombre) de la règle précédente. */
export function withPreset(key: RepeatPreset, start: Day, previous: Repeat | null): Repeat | null {
  if (key === "none") return null;
  if (key === "custom") return previous ?? rule("weekly", [{ nth: null, day: weekdayOf(start) }]);
  const p = presets(start).find((x) => x.key === key)?.repeat ?? rule("weekly");
  return { ...p, count: previous?.count ?? null, until: previous?.until ?? null };
}

/** Rappels proposés : minutes avant le début (journée entière : -540 = le jour même à 9 h). */
export const ALARM_CHOICES = { timed: [0, 5, 10, 15, 30, 60, 120, 1440, 2880, 10080], allDay: [-540, 900, 2340, 9540] };

/** « 15 minutes avant », « La veille à 09:00 »… */
export function alarmText(minutes: number, allDay: boolean): string {
  if (allDay) {
    const at = -minutes;
    const day = Math.floor(at / 1440);
    const m = at - day * 1440;
    const time = dtf({ hour: "numeric", minute: "2-digit", timeZone: "UTC" }).format(Date.UTC(2000, 0, 1, Math.floor(m / 60), m % 60));
    if (day === 0) return tr("calendar:alarm.sameDay", { time });
    if (day === -1) return tr("calendar:alarm.dayBefore", { time });
    if (day < 0) return tr("calendar:alarm.daysBeforeAt", { count: -day, time });
    return tr("calendar:alarm.daysAfterAt", { count: day, time });
  }
  if (minutes === 0) return tr("calendar:alarm.atStart");
  const before = minutes > 0;
  const n = Math.abs(minutes);
  const [unit, count] = n % 10080 === 0 ? ["weeks", n / 10080] : n % 1440 === 0 ? ["days", n / 1440] : n % 60 === 0 ? ["hours", n / 60] : ["minutes", n];
  return tr(`calendar:alarm.${unit}${before ? "Before" : "After"}`, { count });
}

const wall = (at: string) => new Date(at.length > 10 ? `${at}:00Z` : `${at}T00:00:00Z`);
/** Heure d'une heure murale `AAAA-MM-JJTHH:MM`. */
export const timeText = (at: string) => dtf({ hour: "numeric", minute: "2-digit", timeZone: "UTC" }).format(wall(at));

/** Date et heures d'une occurrence, en clair. */
export function whenText(o: Pick<EventOccurrence, "start" | "end" | "allDay">): string {
  if (o.allDay) {
    const last = addDays(o.end, -1);
    return last > o.start ? dtf({ weekday: "long", day: "numeric", month: "long", timeZone: "UTC" }).formatRange(asDate(o.start), asDate(last)) : fullDate(o.start);
  }
  const sameDay = dayOf(o.start) === dayOf(o.end) || (o.end.endsWith("T00:00") && addDays(dayOf(o.start), 1) === dayOf(o.end));
  return sameDay
    ? tr("calendar:dayTime", { day: fullDate(dayOf(o.start)), from: timeText(o.start), to: timeText(o.end) })
    : tr("calendar:rangeTime", { from: `${fullDate(dayOf(o.start))} ${timeText(o.start)}`, to: `${fullDate(dayOf(o.end))} ${timeText(o.end)}` });
}

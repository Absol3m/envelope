import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import type { EventDraft, EventOccurrence, Repeat } from "../api";
import { addDays } from "../days";
import { demoCalendar } from "../mockCalendar";

/** Contrat des occurrences : même scénario que le moteur Rust (src-tauri/src/calendar/contract.rs), mêmes réponses. */
interface Scenario {
  tz: string;
  calendars: { key: string; visible: boolean }[];
  events: { key: string; calendar: string; summary?: string; location?: string; description?: string; allDay?: boolean; start: string; end: string; repeat: Repeat | null }[];
  changes: { event: string; occurrence: string; move?: [string, string]; delete?: boolean }[];
  queries: { name: string; from: string; to: string; expect: [string, string, string][] }[];
  searches: { name: string; query: string; today: string; expect: [string, string][] }[];
}
const scenario = JSON.parse(readFileSync(join(__dirname, "../../../src-tauri/tests/contract/calendar_occurrences.json"), "utf8")) as Scenario;

const texts = { request: { subject: "", body: "" }, cancel: { subject: "", body: "" } };

describe("occurrences de l'agenda : contrat moteur / démo", async () => {
  const { tz } = scenario;
  const calendars = new Map<string, number>();
  for (const c of scenario.calendars) {
    const id = await demoCalendar.createCalendar(c.key, "#3b82f6");
    await demoCalendar.updateCalendar(id, { name: null, color: null, visible: c.visible });
    calendars.set(c.key, id);
  }
  const events = new Map<string, { id: number; e: Scenario["events"][number] }>();
  const draft = (e: Scenario["events"][number], start: string, end: string): EventDraft => ({
    calendarId: calendars.get(e.calendar)!, summary: e.summary ?? e.key, location: e.location ?? null, description: e.description ?? null, url: null, allDay: !!e.allDay,
    start, end, timezone: e.allDay ? null : tz, repeat: e.repeat, alarms: [], busy: true, organizer: null, attendees: [],
  });
  for (const e of scenario.events) events.set(e.key, { id: await demoCalendar.createEvent(draft(e, e.start, e.end), tz, texts), e });
  for (const c of scenario.changes) {
    const { id, e } = events.get(c.event)!;
    const day = c.occurrence.slice(0, 10);
    const occ = (await demoCalendar.calendarOccurrences(day, addDays(day, 1), tz)).find((o) => o.eventId === id && o.start === c.occurrence);
    if (!occ) throw new Error(`occurrence ${c.occurrence} of ${c.event}`);
    if (c.move) await demoCalendar.updateEvent(id, occ.rid, "this", draft(e, ...c.move), tz, texts);
    else if (c.delete) await demoCalendar.deleteEvent(id, occ.rid, "this", texts);
  }
  // La démo a ses propres événements (semaine courante) : seuls ceux du scénario comptent.
  const names = new Map([...events].map(([key, { id }]) => [id, key]));
  const mine = (o: EventOccurrence) => names.has(o.eventId);

  for (const q of scenario.queries) {
    it(q.name, async () => {
      const got = (await demoCalendar.calendarOccurrences(q.from, q.to, tz)).filter(mine)
        .map((o): [string, string, string] => [names.get(o.eventId)!, o.start, o.end])
        .sort((a, b) => a[1].localeCompare(b[1]) || a[0].localeCompare(b[0]));
      expect(got).toEqual(q.expect);
    });
  }
  for (const q of scenario.searches) {
    it(`recherche : ${q.name}`, async () => {
      const got = (await demoCalendar.searchEvents(q.query, q.today, tz)).filter(mine).map((o) => [names.get(o.eventId)!, o.start]);
      expect(got).toEqual(q.expect);
    });
  }
});

import { describe, expect, it } from "vitest";
import type { EventOccurrence } from "../api";
import { blocks, inLane, rangeOf, spans } from "../calendarLayout";
import { addDays, addMonths, diffDays, firstDayOfWeek, minutesOf, startOfWeek, weekday } from "../days";

const occ = (id: number, start: string, end: string): EventOccurrence => ({
  eventId: id, calendarId: 1, comp: 0, summary: `e${id}`, location: null, start, end, allDay: start.length === 10, recurring: false, cancelled: false, rid: null, invited: false, busy: true,
});

describe("dates civiles", () => {
  it("additionne jours et mois sans fuseau", () => {
    expect(addDays("2026-03-28", 2)).toBe("2026-03-30"); // passage à l'heure d'été en Europe : sans effet
    expect(addMonths("2026-01-31", 1)).toBe("2026-02-28");
    expect(addMonths("2026-03-15", -3)).toBe("2025-12-15");
    expect(diffDays("2026-02-27", "2026-03-02")).toBe(3);
    expect(weekday("2027-01-01")).toBe(5);
    expect(startOfWeek("2027-01-01", 1)).toBe("2026-12-28");
    expect(startOfWeek("2027-01-01", 0)).toBe("2026-12-27");
    expect(minutesOf("2026-01-01T09:45")).toBe(585);
    expect([0, 1, 6]).toContain(firstDayOfWeek("en-US"));
  });

  it("donne la période de chaque vue", () => {
    expect(rangeOf("week", "2027-01-01", 1)).toEqual({ from: "2026-12-28", to: "2027-01-04" });
    expect(rangeOf("month", "2027-01-20", 1)).toEqual({ from: "2026-12-28", to: "2027-02-08" });
    expect(rangeOf("day", "2027-01-01", 1)).toEqual({ from: "2027-01-01", to: "2027-01-02" });
  });
});

describe("placement", () => {
  it("met au bandeau les journées entières et les événements de 24 h ou plus", () => {
    expect(inLane(occ(1, "2026-01-05", "2026-01-06"))).toBe(true);
    expect(inLane(occ(2, "2026-01-05T22:00", "2026-01-06T02:00"))).toBe(false);
    expect(inLane(occ(3, "2026-01-05T10:00", "2026-01-06T10:00"))).toBe(true);
  });

  it("range les bandes sur le moins de lignes, coupées aux bords de la rangée", () => {
    const s = spans([occ(1, "2026-01-03", "2026-01-07"), occ(2, "2026-01-06", "2026-01-07"), occ(3, "2026-01-07", "2026-01-08")], "2026-01-05", 7);
    const byId = Object.fromEntries(s.map((x) => [x.occ.eventId, x]));
    expect(byId[1]).toMatchObject({ col: 0, len: 2, row: 0, before: true, after: false });
    expect(byId[2]).toMatchObject({ col: 1, row: 1 });
    expect(byId[3]).toMatchObject({ col: 2, row: 0 });
  });

  it("partage la largeur entre événements qui se chevauchent", () => {
    const b = blocks([occ(1, "2026-01-05T09:00", "2026-01-05T10:00"), occ(2, "2026-01-05T09:30", "2026-01-05T11:00"), occ(3, "2026-01-05T10:00", "2026-01-05T10:30"), occ(4, "2026-01-05T12:00", "2026-01-05T13:00")], "2026-01-05");
    const byId = Object.fromEntries(b.map((x) => [x.occ.eventId, x]));
    expect([byId[1].column, byId[2].column, byId[3].column]).toEqual([0, 1, 0]);
    expect(byId[1].columns).toBe(2);
    expect(byId[4]).toMatchObject({ column: 0, columns: 1, top: 720, bottom: 780 });
  });

  it("coupe un événement qui passe minuit", () => {
    const e = occ(1, "2026-01-05T22:00", "2026-01-06T02:00");
    expect(blocks([e], "2026-01-05")[0]).toMatchObject({ top: 1320, bottom: 1440 });
    expect(blocks([e], "2026-01-06")[0]).toMatchObject({ top: 0, bottom: 120 });
    expect(blocks([e], "2026-01-07")).toHaveLength(0);
  });
});

// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { alarmText, nthOf, presetOf, presets, weekdayOf, withPreset } from "../calendarRepeat";
import { moveTo, resizeTo } from "../calendarLayout";
import { i18next } from "../i18n";

describe("répétitions proposées", () => {
  it("selon le jour de début", () => {
    expect(weekdayOf("2026-03-10")).toBe("TU");
    expect(nthOf("2026-03-10")).toEqual({ nth: 2, last: false });
    expect(nthOf("2026-03-31")).toEqual({ nth: 5, last: true });
    const keys = (d: string) => presets(d).map((p) => p.key);
    expect(keys("2026-03-10")).toEqual(["daily", "weekdays", "weekly", "monthlyDay", "monthlyNth", "yearly"]);
    // Le 5e mardi n'existe pas tous les mois : seul « le dernier » est proposé.
    expect(keys("2026-03-31")).toEqual(["daily", "weekdays", "weekly", "monthlyDay", "monthlyLast", "yearly"]);
  });

  it("retrouve le préréglage d'une règle, garde la fin en changeant", () => {
    const monthly = withPreset("monthlyNth", "2026-03-10", { freq: "daily", interval: 1, count: 4, until: null, byDay: [], byMonthDay: [] });
    expect(monthly).toEqual({ freq: "monthly", interval: 1, count: 4, until: null, byDay: [{ nth: 2, day: "TU" }], byMonthDay: [] });
    expect(presetOf(monthly, "2026-03-10")).toBe("monthlyNth");
    expect(presetOf({ ...monthly!, interval: 2 }, "2026-03-10")).toBe("custom");
    expect(presetOf(null, "2026-03-10")).toBe("none");
    expect(withPreset("none", "2026-03-10", monthly)).toBeNull();
  });
});

describe("rappels en clair", () => {
  it("heures et journées entières", async () => {
    const before = i18next.language;
    await i18next.changeLanguage("en");
    try {
      expect(alarmText(15, false)).toBe("15 minutes before");
      expect(alarmText(120, false)).toBe("2 hours before");
      expect(alarmText(1440, false)).toBe("1 day before");
      expect(alarmText(0, false)).toBe("At start time");
      expect(alarmText(-540, true)).toMatch(/^On the day at 9/);
      expect(alarmText(900, true)).toMatch(/^The day before at 9/);
      expect(alarmText(2340, true)).toMatch(/^2 days before at 9/);
    } finally {
      await i18next.changeLanguage(before);
    }
  });
});

describe("glisser", () => {
  const occ = { start: "2026-03-10T09:00", end: "2026-03-10T10:30", allDay: false };
  it("déplace en gardant la durée", () => {
    expect(moveTo(occ, "2026-03-10", "2026-03-12", 14 * 60, 30)).toEqual({ start: "2026-03-12T13:30", end: "2026-03-12T15:00" });
    // Dans une case du mois : même heure, autre jour.
    expect(moveTo(occ, "2026-03-10", "2026-03-09", null)).toEqual({ start: "2026-03-09T09:00", end: "2026-03-09T10:30" });
    expect(moveTo({ start: "2026-03-10", end: "2026-03-12", allDay: true }, "2026-03-11", "2026-03-14", null)).toEqual({ start: "2026-03-13", end: "2026-03-15" });
  });
  it("étire sans passer avant le début", () => {
    expect(resizeTo(occ, "2026-03-10", 12 * 60)).toBe("2026-03-10T12:00");
    expect(resizeTo(occ, "2026-03-10", 8 * 60)).toBe("2026-03-10T09:15");
    expect(resizeTo(occ, "2026-03-11", 60)).toBe("2026-03-11T01:00");
  });
});

describe("invitations", () => {
  it("participants repris seulement pour un événement qu'on organise ; textes des messages", async () => {
    const { draftOf, inviteTexts } = await import("../calendar");
    const occ = { eventId: 1, calendarId: 1, comp: 0, summary: "Point", location: null, start: "2026-03-02T09:00", end: "2026-03-02T10:00", allDay: false, recurring: false, cancelled: false, rid: null, invited: false, busy: true };
    const detail = {
      id: 1, calendarId: 1, summary: "Point", location: "Salle 3", description: null, url: null, repeat: null, timezone: "Europe/Paris", alarms: [], busy: true, readOnly: false,
      organizer: { email: "alice@a.org", name: "Alice" }, attendees: [{ email: "bob@b.org", name: null, status: "accepted" as const }], own: true, me: null,
    };
    expect(draftOf(occ, detail)).toMatchObject({ organizer: detail.organizer, attendees: [{ email: "bob@b.org", name: null }] });
    expect(draftOf(occ, { ...detail, own: false, me: "moi@x.fr" })).toMatchObject({ organizer: null, attendees: [] });

    const before = i18next.language;
    await i18next.changeLanguage("en");
    try {
      const texts = inviteTexts({ ...occ, location: "Salle 3" }, "Europe/Paris");
      expect(texts.request.subject).toBe("Invitation: Point");
      expect(texts.cancel.subject).toBe("Cancelled: Point");
      expect(texts.request.body.split("\n")).toEqual(["You're invited to “Point”.", "", expect.stringContaining("(Europe/Paris)"), "Salle 3"]);
    } finally {
      await i18next.changeLanguage(before);
    }
  });
});

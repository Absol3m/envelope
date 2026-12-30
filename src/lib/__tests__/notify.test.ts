import { describe, expect, it } from "vitest";
import { dndUntil, inQuietHours, inScope, nextMorning, notificationText, notifyScope, type NotifyPrefs } from "../notify";

describe("notification de nouveaux messages", () => {
  it("aucun message : pas de notification", () => {
    expect(notificationText({ fresh: [], freshTotal: 0 })).toBeNull();
  });
  it("un message : expéditeur en titre, objet en corps", () => {
    expect(notificationText({ fresh: [{ from: "Léa", subject: "Photos", priority: true }], freshTotal: 1 })).toEqual({ title: "Léa", body: "Photos" });
    expect(notificationText({ fresh: [{ from: "Léa", subject: " ", priority: true }], freshTotal: 1 })?.body).toBe("(sans objet)");
  });
  it("plusieurs : récapitulatif avec le reste", () => {
    const fresh = [{ from: "A", subject: "x", priority: true }, { from: "B", subject: "y", priority: true }, { from: "A", subject: "z", priority: true }];
    expect(notificationText({ fresh, freshTotal: 5 })).toEqual({ title: "5 nouveaux messages", body: "A, B et 3 autres" });
  });
  it("tronque les textes trop longs", () => {
    expect(notificationText({ fresh: [{ from: "x", subject: "s".repeat(500), priority: true }], freshTotal: 1 })?.body.length).toBe(120);
  });
});

describe("ne pas déranger et zone de focus", () => {
  // Heure locale construite par composants : indépendante du fuseau de la machine de test.
  const at = (h: number, m = 0) => new Date(2027, 0, 4, h, m);
  const prefs = (p: Partial<NotifyPrefs> = {}): NotifyPrefs => ({ enabled: true, dnd: null, quiet: { on: false, from: "22:00", to: "07:00" }, focus: false, ...p });

  it("heures calmes, y compris à cheval sur minuit", () => {
    const night = { on: true, from: "22:00", to: "07:00" };
    expect(inQuietHours(night, at(23))).toBe(true);
    expect(inQuietHours(night, at(6, 59))).toBe(true);
    expect(inQuietHours(night, at(7))).toBe(false);
    expect(inQuietHours({ on: true, from: "12:00", to: "14:00" }, at(13))).toBe(true);
    expect(inQuietHours({ ...night, on: false }, at(23))).toBe(false);
    expect(inQuietHours({ on: true, from: "09:00", to: "09:00" }, at(9))).toBe(false);
    expect(inQuietHours({ on: true, from: "n'importe", to: "07:00" }, at(3))).toBe(false);
    expect(notifyScope(prefs({ quiet: night }), at(23))).toBe("none");
  });

  it("demain matin : le prochain 8 h", () => {
    expect(nextMorning(at(23))).toBe(new Date(2027, 0, 5, 8).getTime());
    expect(nextMorning(at(5))).toBe(new Date(2027, 0, 4, 8).getTime());
  });

  it("une pause se termine toute seule ; « jusqu'à réactivation » reste", () => {
    const now = at(10).getTime();
    const paused = prefs({ dnd: now + 3_600_000 });
    expect(dndUntil(paused, now)).toBe(now + 3_600_000);
    expect(notifyScope(paused, at(10))).toBe("none");
    expect(dndUntil(paused, now + 3_600_000)).toBeNull();
    expect(notifyScope(paused, at(11))).toBe("all");
    expect(dndUntil(prefs({ dnd: Infinity }), now + 1e12)).toBe(Infinity);
    expect(notifyScope(prefs({ enabled: false }), at(10))).toBe("none");
  });

  it("zone de focus : seuls les prioritaires, avec leur total", () => {
    expect(notifyScope(prefs({ focus: true }), at(10))).toBe("priority");
    const p = { accountId: "a", newMessages: 3, fresh: [{ from: "Léa", subject: "x", priority: true }, { from: "Lettre", subject: "y", priority: false }], freshTotal: 3, freshPriority: 1 };
    expect(notificationText(inScope(p, "priority"))).toEqual({ title: "Léa", body: "x" });
    expect(notificationText(inScope({ ...p, freshPriority: 0, fresh: [p.fresh[1]] }, "priority"))).toBeNull();
    expect(notificationText(inScope(p, "all"))?.title).toBe("3 nouveaux messages");
  });
});

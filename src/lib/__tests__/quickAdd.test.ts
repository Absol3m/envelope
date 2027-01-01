import { describe, expect, it } from "vitest";
import { parseQuickAdd } from "../quickAdd";

/** Lundi 4 janvier 2027, 10 h (heure murale du fuseau d'affichage : aucune horloge réelle). */
const now = { day: "2027-01-04", minutes: 600 };

describe("saisie rapide", () => {
  it.each([
    ["fr", "Déjeuner avec Paul demain 12h30 @ Café des Arts", { summary: "Déjeuner avec Paul", location: "Café des Arts", allDay: false, start: "2027-01-05T12:30", end: "2027-01-05T13:30" }],
    ["fr", "Réunion lundi prochain de 14h à 16h", { summary: "Réunion", location: null, allDay: false, start: "2027-01-11T14:00", end: "2027-01-11T16:00" }],
    ["fr", "Dentiste le 12 mars à 9h", { summary: "Dentiste", location: null, allDay: false, start: "2027-03-12T09:00", end: "2027-03-12T10:00" }],
    ["fr", "Anniversaire de Léa vendredi", { summary: "Anniversaire de Léa", location: null, allDay: true, start: "2027-01-08", end: "2027-01-09" }],
    ["fr", "Vacances du 3 au 10 août", { summary: "Vacances", location: null, allDay: true, start: "2027-08-03", end: "2027-08-11" }],
    ["fr", "Revue jeudi 15:00-16:30", { summary: "Revue", location: null, allDay: false, start: "2027-01-07T15:00", end: "2027-01-07T16:30" }],
    ["en", "Lunch with Paul tomorrow at 12:30pm @ Café", { summary: "Lunch with Paul", location: "Café", allDay: false, start: "2027-01-05T12:30", end: "2027-01-05T13:30" }],
    ["en", "Meeting next monday 2-4pm", { summary: "Meeting", location: null, allDay: false, start: "2027-01-11T14:00", end: "2027-01-11T16:00" }],
    ["en", "standup at noon", { summary: "standup", location: null, allDay: false, start: "2027-01-04T12:00", end: "2027-01-04T13:00" }],
    // Langue de l'interface sans résultat : l'anglais prend le relais.
    ["fr", "Call tomorrow 9am", { summary: "Call", location: null, allDay: false, start: "2027-01-05T09:00", end: "2027-01-05T10:00" }],
  ])("%s : %s", (lang, text, expected) => {
    expect(parseQuickAdd(text, now, lang)).toEqual(expected);
  });

  it("sans date reconnue : rien", () => {
    expect(parseQuickAdd("Acheter du pain", now, "fr")).toBeNull();
  });

  it("une heure déjà passée aujourd'hui tombe demain", () => {
    expect(parseQuickAdd("Point à 9h", now, "fr")?.start).toBe("2027-01-05T09:00");
  });
});

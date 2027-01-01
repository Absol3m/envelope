// Saisie rapide d'un événement en langage naturel (« Déjeuner avec Paul demain 12h30 @ Café des Arts »). Les dates et
// heures sont lues par chrono-node (bibliothèque éprouvée, sans dépendance, une grammaire par langue) : rien de maison
// hormis le découpage titre / lieu autour de ce qu'elle a reconnu.
import type { Chrono, ParsedResult } from "chrono-node";
import * as en from "chrono-node/en";
import * as fr from "chrono-node/fr";
import { addDays, addMinutes, dayOf, wallAt, type Day } from "./days";

export interface QuickEvent {
  summary: string;
  location: string | null;
  allDay: boolean;
  /** Heures murales `AAAA-MM-JJTHH:MM`, ou jours `AAAA-MM-JJ` (fin exclue) pour une journée entière. */
  start: string;
  end: string;
}

/** Grammaires des langues de l'interface (l'anglais sert aussi de repli) : en ajouter une avec sa traduction
 *  (`chrono-node/<langue>`, voir TRANSLATING.md). Seules celles-ci sont chargées. */
const PARSERS: Record<string, Chrono> = { en: en.casual, fr: fr.casual };

/** Durée d'un événement sans fin donnée (minutes). */
const DEFAULT_MINUTES = 60;

/** Mots de liaison laissés au bord du titre par la date retirée (« … à », « … du », « … on »). */
const JOINERS = /(?:^|\s)(?:à|a|au|le|la|du|de|des|dès|en|pour|at|on|from|in|for|by)$/iu;

/** Date rendue par chrono (calculée en UTC, voir `parseQuickAdd`) → heure murale. */
const wallOf = (d: Date) => d.toISOString().slice(0, 16);

function tidy(s: string): string {
  let out = s.replace(/\s+/g, " ").trim().replace(/[\s,;:–-]+$/u, "");
  while (JOINERS.test(out)) out = out.replace(JOINERS, "").replace(/[\s,;:–-]+$/u, "");
  return out;
}

/** Lit `text` à partir de `now` (jour et minutes, heure murale du fuseau d'affichage), dans la langue `lang` et en
 *  anglais. Sans date reconnue : `null`. Sans heure : journée entière ; sans fin : une heure. Le lieu suit un `@`. */
export function parseQuickAdd(text: string, now: { day: Day; minutes: number }, lang: string): QuickEvent | null {
  const at = text.lastIndexOf(" @");
  const [body, place] = at >= 0 ? [text.slice(0, at), text.slice(at + 2)] : [text, ""];
  // Calcul en UTC sur l'heure murale : aucune conversion de fuseau (celui d'affichage n'est pas celui du navigateur).
  const instant = new Date(`${wallAt(now.day, now.minutes)}:00Z`);
  const reference = { instant, timezone: 0 };
  const options = { forwardDate: true };
  const parsers = [PARSERS[lang.slice(0, 2)], PARSERS.en].filter((p, i, all) => p && all.indexOf(p) === i);
  // La lecture la plus longue l'emporte (à égalité, la langue de l'interface) : « Call tomorrow 9am » en français ne
  // reconnaît que « 9am ».
  const found = parsers
    .map((p) => p.parse(body, reference, options)[0])
    .reduce<ParsedResult | undefined>((best, r) => (r && (!best || r.text.length > best.text.length) ? r : best), undefined);
  if (!found) return null;
  const summary = tidy(`${body.slice(0, found.index)} ${body.slice(found.index + found.text.length)}`);
  const location = place.trim() || null;
  const timed = found.start.isCertain("hour");
  const start = found.start.date();
  if (!timed) {
    const first = dayOf(wallOf(start));
    const last = found.end ? dayOf(wallOf(found.end.date())) : first;
    return { summary, location, allDay: true, start: first, end: addDays(last < first ? first : last, 1) };
  }
  const from = wallOf(start);
  let to = found.end?.isCertain("hour") ? wallOf(found.end.date()) : null;
  if (!to || to <= from) to = addMinutes(from, DEFAULT_MINUTES);
  return { summary, location, allDay: false, start: from, end: to };
}

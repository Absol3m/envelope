import { t } from "./i18n";
import type { Category as MailCategory } from "./bindings/Category";

/** Onglets de la boîte intelligente : « tout », ou une catégorie calculée par le moteur (`envelope_core::category`). */
export type Category = "all" | MailCategory;

/** Libellés lus à l'affichage (langue active). */
export const CATEGORY_LABELS: Record<Category, string> = {
  get all() { return t("list:categories.all"); },
  get priority() { return t("list:categories.priority"); },
  get newsletters() { return t("list:categories.newsletters"); },
  get notifications() { return t("list:categories.notifications"); },
};

/** Port de `envelope_core::category::MACHINE_SENDERS` (démo et contrat de la liste). */
export const MACHINE_SENDERS = ["noreply", "no-reply", "no_reply", "donotreply", "do-not-reply", "do_not_reply", "ne-pas-repondre", "nepasrepondre", "ne_pas_repondre", "notification", "notify", "alert", "mailer-daemon", "postmaster", "bounce"];

/** Port de `envelope_core::category::classify` : `list` = en-têtes de liste de diffusion, `auto` = Auto-Submitted. */
export function classify(s: { fromAddr: string; list: boolean; auto: boolean }): MailCategory {
  const at = s.fromAddr.lastIndexOf("@");
  const local = (at >= 0 ? s.fromAddr.slice(0, at) : s.fromAddr).toLowerCase();
  if (s.auto || MACHINE_SENDERS.some((m) => local.includes(m))) return "notifications";
  return s.list ? "newsletters" : "priority";
}

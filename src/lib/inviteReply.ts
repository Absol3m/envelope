/** Réponse à une invitation (accepter, peut-être, refuser) : boutons et message à l'organisateur, communs à la carte
 *  d'invitation du lecteur et au panneau de l'agenda. */
import { Check, HelpCircle, X } from "lucide-react";
import type { InviteReply, MailText, Person } from "./api";
import { displayName } from "./format";
import { t as tr } from "./i18n";

export const REPLIES: { reply: InviteReply; icon: typeof Check }[] = [
  { reply: "accepted", icon: Check },
  { reply: "tentative", icon: HelpCircle },
  { reply: "declined", icon: X },
];

/** Objet et texte du message de réponse (`name` : le nôtre). */
export const replyMail = (reply: InviteReply, summary: string, name: string): MailText => ({
  subject: tr(`reader:invite.subject.${reply}`, { summary }),
  body: tr(`reader:invite.body.${reply}`, { name, summary }),
});

/** « Réponse envoyée à … ». */
export const replySent = (reply: InviteReply, organizer: Person | null) =>
  tr("reader:invite.sent", { status: tr(`reader:invite.status.${reply}`), organizer: displayName(organizer?.name, organizer?.email) });

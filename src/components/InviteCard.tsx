import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { CalendarDays, CalendarPlus, Check, HelpCircle, MapPin, Repeat, X } from "lucide-react";
import type { Invite, InviteReply, PartStat } from "@/lib/api";
import { displayName, eventRange } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { cn, errText } from "@/lib/utils";
import { btnGhost } from "./ui/primitives";

const REPLIES: { reply: InviteReply; icon: typeof Check }[] = [
  { reply: "accepted", icon: Check },
  { reply: "tentative", icon: HelpCircle },
  { reply: "declined", icon: X },
];

/** Libellé d'une participation (« a accepté », « peut-être »…). */
const statusLabel = (s: PartStat) => tr(`reader:invite.status.${s}`);

/** Invitation d'agenda jointe au message : quand, où, qui, et la réponse (envoyée à l'organisateur). Le contenu vient de
 *  l'expéditeur : affiché comme texte seulement. */
export function InviteCard({ messageId, myName }: { messageId: number; myName: string }) {
  const { backend, toast } = useMail(useShallow((s) => ({ backend: s.backend, toast: s.toast })));
  const [invite, setInvite] = useState<Invite | null>(null);
  const [busy, setBusy] = useState<InviteReply | null>(null);

  useEffect(() => {
    let live = true;
    backend.messageInvite(messageId).then((i) => live && setInvite(i), () => {});
    return () => { live = false; };
  }, [backend, messageId]);

  if (!invite) return null;
  const summary = invite.summary ?? tr("reader:invite.untitled");
  const canReply = invite.method === "request" && !invite.cancelled && invite.me !== null && invite.organizer !== null;
  const canAdd = (invite.method === "request" || invite.method === "publish") && !invite.cancelled;
  const others = invite.attendees.filter((a) => a.email !== invite.me);
  const replier = invite.method === "reply" ? invite.attendees[0] : undefined;

  const reply = async (r: InviteReply) => {
    setBusy(r);
    try {
      const name = myName || invite.me || "";
      await backend.replyToInvite(messageId, r, tr(`reader:invite.subject.${r}`, { summary }), tr(`reader:invite.body.${r}`, { name, summary }));
      setInvite({ ...invite, replied: r });
      toast({ message: tr("reader:invite.sent", { status: statusLabel(r), organizer: displayName(invite.organizer?.name, invite.organizer?.email) }) });
    } catch (e) {
      toast({ message: tr("reader:invite.failed", { error: errText(e) }), tone: "error", duration: 6000 });
    } finally {
      setBusy(null);
    }
  };
  const open = () => backend.openInvite(messageId).catch((e) => toast({ message: errText(e), tone: "error" }));

  return (
    <section aria-label={tr("reader:invite.label")} className="anim-fade-in mt-3 rounded-lg border border-border bg-bg-subtle px-3.5 py-3 text-[13px]">
      <div className="flex items-start gap-3">
        <CalendarDays size={18} className={cn("mt-0.5 shrink-0", invite.cancelled ? "text-danger" : "text-accent")} />
        <div className="selectable min-w-0 flex-1 space-y-1">
          <p className="flex flex-wrap items-baseline gap-2">
            <span className={cn("font-semibold", invite.cancelled && "line-through")}>{summary}</span>
            {invite.cancelled && <span className="rounded bg-danger/10 px-1.5 text-[11.5px] font-medium text-danger">{tr("reader:invite.cancelled")}</span>}
          </p>
          {invite.start && <p className="first-letter:uppercase">{eventRange(invite.start, invite.end, invite.allDay)}</p>}
          {invite.recurring && <p className="flex items-center gap-1.5 text-muted"><Repeat size={12} />{tr("reader:invite.recurring")}</p>}
          {invite.location && <p className="flex items-center gap-1.5 text-muted"><MapPin size={12} className="shrink-0" /><span className="truncate">{invite.location}</span></p>}
          {invite.organizer && <p className="text-muted">{tr("reader:invite.organizer", { name: displayName(invite.organizer.name, invite.organizer.email) })}</p>}
          {replier && <p>{tr("reader:invite.replied", { name: displayName(replier.name, replier.email), status: statusLabel(replier.status) })}</p>}
          {!replier && others.length > 0 && (
            <p className="text-muted" title={others.map((a) => `${displayName(a.name, a.email)} — ${statusLabel(a.status)}`).join("\n")}>
              {tr("reader:invite.attendees", { count: invite.attendeeCount })}
            </p>
          )}
        </div>
      </div>
      {(canReply || canAdd) && (
        <div className="mt-2.5 flex flex-wrap items-center gap-1.5 pl-[30px]">
          {canReply && REPLIES.map(({ reply: r, icon: Icon }) => (
            <button key={r} className={cn(btnGhost, invite.replied === r && "bg-accent-soft text-accent")} disabled={busy !== null} aria-pressed={invite.replied === r} onClick={() => void reply(r)}>
              <Icon size={14} />{tr(`reader:invite.reply.${r}`)}
            </button>
          ))}
          {canAdd && <button className={btnGhost} onClick={() => void open()}><CalendarPlus size={14} />{tr("reader:invite.addToCalendar")}</button>}
          {canReply && invite.replied && <span className="text-[12px] text-muted">{tr("reader:invite.youReplied", { status: statusLabel(invite.replied) })}</span>}
        </div>
      )}
    </section>
  );
}

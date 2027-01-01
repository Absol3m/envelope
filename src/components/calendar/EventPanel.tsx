import { Bell, Check, Circle, Clock, Crown, HelpCircle, Link2, MapPin, Pencil, Repeat as RepeatIcon, Trash2, UserRound, X } from "lucide-react";
import { useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { EventDetail, InviteReply } from "@/lib/api";
import { REPLIES } from "@/lib/inviteReply";
import { calendarName, summaryOf, useCalendar } from "@/lib/calendar";
import { alarmText, repeatText, whenText } from "@/lib/calendarRepeat";
import { displayName } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { cn, openExternal, sameAddr } from "@/lib/utils";
import { btnGhost, DetailRow, IconButton, Spinner } from "../ui/primitives";

const STATUS = {
  accepted: { icon: Check, cls: "text-green-600" },
  tentative: { icon: HelpCircle, cls: "text-amber-500" },
  declined: { icon: X, cls: "text-danger" },
  delegated: { icon: UserRound, cls: "text-muted" },
  needsAction: { icon: Circle, cls: "text-faint" },
} as const;

/** Événement choisi : détail en lecture (le texte vient de l'organisateur ou d'un fichier : affiché comme texte). */
export function EventPanel() {
  const { selected, detail, calendars, tz, select, editSelected, removeSelected } = useCalendar(useShallow((s) => ({ selected: s.selected, detail: s.detail, calendars: s.calendars, tz: s.tz, select: s.select, editSelected: s.editSelected, removeSelected: s.removeSelected })));
  if (!selected) return null;
  const cal = calendars.find((c) => c.id === selected.calendarId);
  return (
    <aside className="anim-fade-in flex w-[340px] shrink-0 flex-col border-l border-border bg-bg max-[1100px]:w-[300px]" aria-label={tr("calendar:eventLabel")}>
      <div className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-3">
        <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ background: cal?.color }} />
        <span className="min-w-0 flex-1 truncate text-[12.5px] text-muted">{cal ? calendarName(cal) : ""}</span>
        {detail && !detail.readOnly && (
          <>
            <IconButton label={tr("calendar:edit")} kbd="E" onClick={() => void editSelected()}><Pencil size={15} /></IconButton>
            <IconButton label={tr("calendar:delete")} kbd="⌫" onClick={() => void removeSelected()}><Trash2 size={15} /></IconButton>
          </>
        )}
        <IconButton label={tr("calendar:close")} kbd="Esc" onClick={() => void select(null)}><X size={16} /></IconButton>
      </div>
      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-5 py-4 text-[13px]">
        <h2 className={cn("select-text text-[18px] font-semibold leading-snug tracking-tight", selected.cancelled && "line-through")}>{summaryOf(selected)}</h2>
        {selected.cancelled && <p className="text-[12.5px] font-medium text-danger">{tr("calendar:cancelled")}</p>}
        <DetailRow icon={Clock}>
          <span className="first-letter:uppercase">{whenText(selected)}</span>
          {detail?.timezone && detail.timezone !== tz && !selected.allDay && <span className="block text-[12px] text-muted">{tr("calendar:eventZone", { zone: detail.timezone })}</span>}
        </DetailRow>
        {detail?.repeat && <DetailRow icon={RepeatIcon}><span className="first-letter:uppercase">{repeatText(detail.repeat)}</span></DetailRow>}
        {detail && detail.alarms.length > 0 && (
          <DetailRow icon={Bell}>{detail.alarms.map((a) => <span key={a.minutes} className="block first-letter:uppercase">{alarmText(a.minutes, selected.allDay)}</span>)}</DetailRow>
        )}
        {(detail?.location ?? selected.location) && <DetailRow icon={MapPin}><span className="select-text break-words">{detail?.location ?? selected.location}</span></DetailRow>}
        {detail?.url && (
          <DetailRow icon={Link2}>
            <button onClick={() => openExternal(detail.url!)} className="break-all text-left text-accent hover:underline">{detail.url}</button>
          </DetailRow>
        )}
        {!detail ? (
          <div className="flex justify-center pt-4"><Spinner /></div>
        ) : (
          <>
            {(detail.organizer || detail.attendees.length > 0) && (
              <div className="space-y-1.5">
                <p className="text-[10.5px] font-semibold uppercase tracking-wider text-faint">{tr("calendar:attendees", { count: new Set([detail.organizer?.email.toLowerCase(), ...detail.attendees.map((a) => a.email.toLowerCase())].filter(Boolean)).size })}</p>
                {detail.organizer && (
                  <p className="flex items-center gap-2"><Crown size={13} className="shrink-0 text-faint" /><span className="min-w-0 truncate">{displayName(detail.organizer.name, detail.organizer.email)}</span><span className="shrink-0 text-[11.5px] text-muted">{tr("calendar:organizer")}</span></p>
                )}
                {/* L'organisateur figure souvent aussi parmi les participants : une seule ligne. */}
                {detail.attendees.filter((a) => !detail.organizer || !sameAddr(a.email, detail.organizer.email)).map((a) => {
                  const s = STATUS[a.status];
                  const label = tr(`reader:invite.status.${a.status}`);
                  return (
                    <p key={a.email} className="flex items-center gap-2" title={`${a.email} · ${label}`}>
                      <s.icon size={13} className={cn("shrink-0", s.cls)} aria-label={label} />
                      <span className="min-w-0 truncate">{displayName(a.name, a.email)}</span>
                    </p>
                  );
                })}
              </div>
            )}
            {detail.me && !selected.cancelled && <MyAnswer detail={detail} />}
            {detail.description && <p className="select-text whitespace-pre-wrap break-words border-t border-border pt-4 text-[13px] leading-relaxed text-fg/90">{detail.description}</p>}
          </>
        )}
      </div>
    </aside>
  );
}

/** Notre réponse à une invitation reçue (envoyée à l'organisateur). */
function MyAnswer({ detail }: { detail: EventDetail }) {
  const respond = useCalendar((s) => s.respond);
  const [replying, setReplying] = useState(false);
  const mine = detail.attendees.find((a) => sameAddr(a.email, detail.me!))?.status;
  const answer = async (r: InviteReply) => {
    setReplying(true);
    try { await respond(r); } finally { setReplying(false); }
  };
  return (
    <div className="space-y-1.5 border-t border-border pt-3">
      <p className="text-[12px] text-muted">{tr("calendar:yourAnswer")}</p>
      <div className="flex flex-wrap gap-1.5">
        {REPLIES.map(({ reply: r, icon: Icon }) => (
          <button key={r} className={cn(btnGhost, mine === r && "bg-accent-soft text-accent")} disabled={replying} aria-pressed={mine === r} onClick={() => void answer(r)}>
            <Icon size={14} />{tr(`reader:invite.reply.${r}`)}
          </button>
        ))}
      </div>
    </div>
  );
}

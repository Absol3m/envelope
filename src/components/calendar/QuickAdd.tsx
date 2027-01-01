import { CalendarPlus } from "lucide-react";
import { useMemo, useState } from "react";
import { summaryOf, useCalendar } from "@/lib/calendar";
import { whenText } from "@/lib/calendarRepeat";
import { nowIn } from "@/lib/days";
import { locale, t as tr } from "@/lib/i18n";
import { parseQuickAdd } from "@/lib/quickAdd";
import { btnGhost, btnPrimary, DialogFrame, inputCls } from "../ui/primitives";
import { cn } from "@/lib/utils";

/** Saisie rapide (Q) : une phrase (« Déjeuner avec Paul demain 12h30 @ Café des Arts »), l'aperçu de ce qui sera créé ;
 *  Entrée crée l'événement, ⌘Entrée (ou sans date reconnue) ouvre l'éditeur prérempli. */
export function QuickAddDialog() {
  const [text, setText] = useState("");
  const tz = useCalendar((s) => s.tz);
  const parsed = useMemo(() => (text.trim() ? parseQuickAdd(text, nowIn(tz), locale()) : null), [text, tz]);
  const s = useCalendar.getState();
  const onClose = () => s.setQuickAdding(false);
  const edit = () => {
    onClose();
    s.newEvent(parsed ?? { summary: text.trim() });
  };
  const create = () => {
    if (!parsed) return edit();
    onClose();
    void s.quickAdd(parsed);
  };
  return (
    <DialogFrame onOpenChange={(open) => !open && onClose()} className="w-[480px] p-4">
      <h2 className="sr-only">{tr("calendar:quickAdd.title")}</h2>
      <div className="flex items-center gap-2">
        <CalendarPlus size={16} className="shrink-0 text-muted" />
        <input autoFocus value={text} onChange={(e) => setText(e.target.value)} aria-label={tr("calendar:quickAdd.title")} placeholder={tr("calendar:quickAdd.placeholder")}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || !text.trim()) return;
            e.preventDefault();
            if (e.metaKey || e.ctrlKey) edit();
            else create();
          }}
          className={cn(inputCls, "h-9 flex-1")} />
      </div>
      <p className="mt-3 min-h-[2.5em] text-[12.5px]" aria-live="polite">
        {parsed ? (
          <>
            <span className="font-medium">{summaryOf(parsed)}</span>
            <span className="block text-muted">{[whenText(parsed), parsed.location].filter(Boolean).join(" · ")}</span>
          </>
        ) : (
          <span className="text-muted">{tr(text.trim() ? "calendar:quickAdd.noDate" : "calendar:quickAdd.hint")}</span>
        )}
      </p>
      <div className="mt-3 flex justify-end gap-2">
        <button onClick={edit} disabled={!text.trim()} className={btnGhost}>{tr("calendar:quickAdd.more")}</button>
        <button onClick={create} disabled={!text.trim()} className={btnPrimary}>{tr(parsed ? "calendar:quickAdd.create" : "calendar:quickAdd.edit")}</button>
      </div>
    </DialogFrame>
  );
}

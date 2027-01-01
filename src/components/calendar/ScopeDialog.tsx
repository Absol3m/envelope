import { useShallow } from "zustand/react/shallow";
import type { EditScope } from "@/lib/api";
import { useCalendar } from "@/lib/calendar";
import { t as tr } from "@/lib/i18n";
import { btnGhost, btnPrimary, DialogFrame } from "../ui/primitives";

/** Occurrence d'une série : modifier (ou supprimer) celle-ci, celle-ci et les suivantes, ou toute la série. */
export function ScopeDialog() {
  const { question, answer } = useCalendar(useShallow((s) => ({ question: s.scopeQuestion, answer: s.answerScope })));
  if (!question) return null;
  const verb = question.kind === "delete" ? "delete" : "edit";
  return (
    <DialogFrame onOpenChange={(open) => !open && answer(null)} className="w-[360px] p-5">
      <h2 className="text-[15px] font-semibold">{tr(`calendar:scope.${verb}Title`)}</h2>
      <p className="mt-1 text-[12.5px] text-muted">{tr(`calendar:scope.${verb}Hint`)}</p>
      <div className="mt-4 flex flex-col gap-2">
        {question.options.map((scope: EditScope, i) => (
          <button key={scope} autoFocus={i === 0} onClick={() => answer(scope)} className={i === 0 ? btnPrimary : btnGhost}>
            {tr(`calendar:scope.${scope}`)}
          </button>
        ))}
        <button onClick={() => answer(null)} className="press mt-1 h-8 text-[12.5px] text-muted hover:text-fg">{tr("calendar:cancel")}</button>
      </div>
    </DialogFrame>
  );
}

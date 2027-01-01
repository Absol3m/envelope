import { useEffect, useRef } from "react";
import { useComposer } from "@/lib/composer";
import type { AppModule } from "@/lib/store";
import { useMail } from "@/lib/store";

/** Touches propres à un espace (agenda, contacts) : `onKey` n'est appelé que si cet espace est affiché et
 *  qu'aucune fenêtre (palette, réglages, aide, rédaction) n'est ouverte par-dessus. */
export function useModuleKeys(module: AppModule, onKey: (e: KeyboardEvent) => void) {
  const handler = useRef(onKey);
  handler.current = onKey;
  useEffect(() => {
    const listener = (e: KeyboardEvent) => {
      const mail = useMail.getState();
      if (mail.module !== module || mail.paletteOpen || mail.settingsTab || mail.helpOpen || useComposer.getState().draft) return;
      handler.current(e);
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [module]);
}

import { Markdown } from "@tiptap/markdown";
import { Plugin } from "@tiptap/pm/state";
import { Extension } from "@tiptap/react";
import { pref } from "./pref";

/** Mode d'écriture retenu d'un message à l'autre : texte mis en forme ou source Markdown. */
export type EditorMode = "rich" | "markdown";
export const editorMode = (): EditorMode => (pref.get<string>("editor.mode", "rich") === "markdown" ? "markdown" : "rich");
export const setEditorMode = (m: EditorMode) => pref.set("editor.mode", m);

/** Signes de Markdown en début de ligne (titre, liste, citation, bloc de code) ou dans le texte
 *  (gras, lien, code). Filtre bon marché avant l'analyseur, et volontairement plus strict que lui :
 *  pour marked, une phrase ordinaire (« 3 * 4 », un `_` isolé) contient déjà de l'emphase ; un
 *  texte sans aucun de ces signes reste tel quel. */
const BLOCK = /^(?:#{1,6} |[-*+] |\d{1,3}[.)] |> |```|~~~)/m;
const INLINE = /\*\*[^*\n]+\*\*|__[^_\n]+__|~~[^~\n]+~~|\[[^\]\n]+\]\([^)\s]+\)|`[^`\n]+`/;

export function looksLikeMarkdown(text: string): boolean {
  return BLOCK.test(text) || INLINE.test(text);
}

/** HTML porteur d'une vraie mise en forme (page web, traitement de texte), par opposition à
 *  l'enveloppe que d'autres sources ajoutent au texte brut (éditeur de code : `<div><span>` colorés,
 *  `<pre>`). */
const SEMANTIC_HTML = /<(?:p|h[1-6]|strong|b|em|i|u|li|a|blockquote|table)[\s>]/i;

/** Collage d'un texte écrit en Markdown (note, README, éditeur de code, réponse d'un outil) : mis
 *  en forme au lieu d'être inséré tel quel. Le HTML collé avec une vraie mise en forme garde le
 *  chemin habituel de l'éditeur. L'analyse est celle de `@tiptap/markdown` (marked) : le résultat
 *  passe par le schéma de l'éditeur, comme tout contenu, et ne garde que ce qu'il sait représenter. */
export const MarkdownPaste = Extension.create({
  name: "markdownPaste",
  addExtensions() {
    return [Markdown];
  },
  addProseMirrorPlugins() {
    const editor = this.editor;
    return [
      new Plugin({
        props: {
          handlePaste(_view, event) {
            const data = event.clipboardData;
            if (!data || SEMANTIC_HTML.test(data.getData("text/html"))) return false;
            const text = data.getData("text/plain");
            if (!looksLikeMarkdown(text)) return false;
            return editor.commands.insertContent(text, { contentType: "markdown" });
          },
        },
      }),
    ];
  },
});

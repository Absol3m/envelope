import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Color } from "@tiptap/extension-color";
import Placeholder from "@tiptap/extension-placeholder";
import TextAlign from "@tiptap/extension-text-align";
import { TextStyle } from "@tiptap/extension-text-style";
import { EditorContent, useEditor, useEditorState, type Editor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import { AlignCenter, AlignLeft, AlignRight, Bold, Code2, Heading2, Italic, Link2, List, ListOrdered, Palette, Quote, Redo2, RemoveFormatting, Strikethrough, Underline, Undo2 } from "lucide-react";
import { useState, type ReactNode } from "react";
import { isEmail, isNeutralColor } from "@/lib/compose";
import { cn } from "@/lib/utils";
import { isMac } from "@/lib/platform";
import { editorMode, MarkdownPaste, setEditorMode, type EditorMode } from "@/lib/markdown";
import { btnGhost, IconButton } from "./ui/primitives";
import { t as tr } from "@/lib/i18n";

/** Couleur de texte : tout HTML qui entre dans l'éditeur (collage, citation, brouillon) perd ses
 *  couleurs neutres (le noir ou le blanc de sa source) et prend celle du thème, lisible en sombre
 *  comme en clair. Les vraies couleurs (rouge, bleu…) sont gardées. */
let probe: HTMLElement | undefined;
export const ThemedColor = Color.extend({
  addGlobalAttributes() {
    return (this.parent?.() ?? []).map((g) => {
      const color = g.attributes.color;
      const parse = color?.parseHTML;
      if (!parse) return g;
      const parseHTML = (el: HTMLElement) => {
        const v = parse(el);
        if (typeof v !== "string") return v;
        // Valeur brute du style (`#000`, `black`…) ramenée à la forme normalisée (`rgb(0, 0, 0)`).
        probe ??= document.createElement("span");
        probe.style.color = "";
        probe.style.color = v;
        return isNeutralColor(probe.style.color) ? null : v;
      };
      return { ...g, attributes: { ...g.attributes, color: { ...color, parseHTML } } };
    });
  },
});

/** Barre du bas de l'éditeur (mise en forme, lien, mode Markdown) : même hauteur dans tous les modes. */
const barCls = "flex h-10 shrink-0 items-center gap-2 border-t border-border px-3";

const COLORS = ["#15151a", "#dc2626", "#ea580c", "#ca8a04", "#16a34a", "#0891b2", "#2563eb", "#7c3aed", "#6b6b78"];

/** Adresse saisie → URL autorisée (http, https, mailto) ou null. Jamais de `javascript:`. */
export function normalizeUrl(input: string): string | null {
  const v = input.trim();
  if (!v) return null;
  if (/^mailto:/i.test(v)) return v;
  if (isEmail(v)) return `mailto:${v}`;
  const withScheme = /^[a-z][a-z0-9+.-]*:/i.test(v) ? v : `https://${v}`;
  try {
    const u = new URL(withScheme);
    return u.protocol === "http:" || u.protocol === "https:" ? u.href : null;
  } catch { return null; }
}

/** Les boutons ne doivent pas voler le focus : la sélection du texte reste active dans l'éditeur. */
const keepFocus = { onMouseDown: (e: React.MouseEvent) => e.preventDefault() };

function Sep() {
  return <span aria-hidden className="mx-1 h-4 w-px shrink-0 bg-border" />;
}

function Tool({ label, kbd, active, disabled, onClick, children }: { label: string; kbd?: string; active?: boolean; disabled?: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <IconButton label={label} kbd={kbd} active={active} disabled={disabled} tooltipSide="top" className={cn(active && "bg-accent-soft")} onClick={onClick} {...keepFocus}>
      {children}
    </IconButton>
  );
}

function FormatBar({ editor, onMarkdown }: { editor: Editor; onMarkdown: () => void }) {
  const [linkOpen, setLinkOpen] = useState(false);
  const [url, setUrl] = useState("");
  const [linkError, setLinkError] = useState(false);
  const st = useEditorState({
    editor,
    selector: ({ editor: e }) => ({
      bold: e.isActive("bold"), italic: e.isActive("italic"), underline: e.isActive("underline"), strike: e.isActive("strike"),
      h2: e.isActive("heading", { level: 2 }), bullet: e.isActive("bulletList"), ordered: e.isActive("orderedList"), quote: e.isActive("blockquote"),
      link: e.isActive("link"), left: e.isActive({ textAlign: "left" }), center: e.isActive({ textAlign: "center" }), right: e.isActive({ textAlign: "right" }),
      canUndo: e.can().undo(), canRedo: e.can().redo(),
    }),
  });
  const chain = () => editor.chain().focus();

  const openLink = () => {
    setUrl((editor.getAttributes("link").href as string | undefined) ?? "");
    setLinkError(false);
    setLinkOpen(true);
  };
  const applyLink = () => {
    if (!url.trim()) { chain().extendMarkRange("link").unsetLink().run(); return setLinkOpen(false); }
    const href = normalizeUrl(url);
    if (!href) return setLinkError(true);
    chain().extendMarkRange("link").setLink({ href }).run();
    setLinkOpen(false);
  };

  if (linkOpen) {
    return (
      <div className={barCls}>
        <Link2 size={15} className="shrink-0 text-muted" />
        <input
          autoFocus
          aria-label={tr("editor:linkAddress")}
          placeholder={tr("editor:linkPlaceholder")}
          value={url}
          spellCheck={false}
          onChange={(e) => { setUrl(e.target.value); setLinkError(false); }}
          onKeyDown={(e) => {
            if (e.key === "Enter") { e.preventDefault(); applyLink(); }
            else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setLinkOpen(false); editor.commands.focus(); }
          }}
          className={cn("min-w-0 flex-1 bg-transparent text-[13px] outline-none", linkError && "text-danger")}
        />
        {linkError && <span className="text-[11.5px] text-danger">{tr("editor:invalidAddress")}</span>}
        <button type="button" className={btnGhost} onClick={applyLink}>{url.trim() ? tr("editor:apply") : tr("editor:removeLink")}</button>
      </div>
    );
  }

  return (
    <div className="flex h-10 shrink-0 items-center gap-0.5 overflow-x-auto border-t border-border px-2" role="toolbar" aria-label={tr("editor:formatting")}>
      <Tool label={tr("editor:bold")} kbd="mod+b" active={st.bold} onClick={() => chain().toggleBold().run()}><Bold size={15} /></Tool>
      <Tool label={tr("editor:italic")} kbd="mod+i" active={st.italic} onClick={() => chain().toggleItalic().run()}><Italic size={15} /></Tool>
      <Tool label={tr("editor:underline")} kbd="mod+u" active={st.underline} onClick={() => chain().toggleUnderline().run()}><Underline size={15} /></Tool>
      <Tool label={tr("editor:strike")} active={st.strike} onClick={() => chain().toggleStrike().run()}><Strikethrough size={15} /></Tool>
      <Sep />
      <Tool label={tr("editor:heading")} active={st.h2} onClick={() => chain().toggleHeading({ level: 2 }).run()}><Heading2 size={15} /></Tool>
      <Tool label={tr("editor:bulletList")} active={st.bullet} onClick={() => chain().toggleBulletList().run()}><List size={15} /></Tool>
      <Tool label={tr("editor:orderedList")} active={st.ordered} onClick={() => chain().toggleOrderedList().run()}><ListOrdered size={15} /></Tool>
      <Tool label={tr("editor:quote")} active={st.quote} onClick={() => chain().toggleBlockquote().run()}><Quote size={15} /></Tool>
      <Sep />
      <Tool label={tr("editor:alignLeft")} active={st.left} onClick={() => chain().setTextAlign("left").run()}><AlignLeft size={15} /></Tool>
      <Tool label={tr("editor:center")} active={st.center} onClick={() => chain().setTextAlign("center").run()}><AlignCenter size={15} /></Tool>
      <Tool label={tr("editor:alignRight")} active={st.right} onClick={() => chain().setTextAlign("right").run()}><AlignRight size={15} /></Tool>
      <Sep />
      <Tool label={tr("editor:link")} kbd="mod+k" active={st.link} onClick={openLink}><Link2 size={15} /></Tool>
      <Dropdown.Root>
        <Dropdown.Trigger asChild>
          <IconButton label={tr("editor:textColor")} tooltipSide="top" {...keepFocus}><Palette size={15} /></IconButton>
        </Dropdown.Trigger>
        <Dropdown.Portal>
          <Dropdown.Content side="top" align="start" sideOffset={8} onCloseAutoFocus={(e) => { e.preventDefault(); editor.commands.focus(); }} className="anim-fade-in z-[70] grid grid-cols-5 gap-1.5 rounded-xl bg-elevated p-2 shadow-pop">
            {COLORS.map((c) => (
              <Dropdown.Item key={c} aria-label={c} onSelect={() => (c === COLORS[0] ? chain().unsetColor().run() : chain().setColor(c).run())} className="h-6 w-6 cursor-default rounded-full outline-none ring-1 ring-border-strong data-[highlighted]:ring-2 data-[highlighted]:ring-accent" style={{ background: c }} />
            ))}
          </Dropdown.Content>
        </Dropdown.Portal>
      </Dropdown.Root>
      <Tool label={tr("editor:clearFormatting")} onClick={() => chain().unsetAllMarks().clearNodes().unsetTextAlign().run()}><RemoveFormatting size={15} /></Tool>
      <span className="flex-1" />
      <Tool label={tr("editor:writeMarkdown")} onClick={onMarkdown}><Code2 size={15} /></Tool>
      <Sep />
      <Tool label={tr("editor:undo")} kbd="mod+z" disabled={!st.canUndo} onClick={() => chain().undo().run()}><Undo2 size={15} /></Tool>
      <Tool label={tr("editor:redo")} kbd={isMac ? "shift+mod+z" : "mod+y"} disabled={!st.canRedo} onClick={() => chain().redo().run()}><Redo2 size={15} /></Tool>
    </div>
  );
}

/** Texte Markdown en cours d'écriture. L'éditeur n'est réécrit qu'à la première frappe : ouvrir
 *  puis refermer le mode source sans rien changer garde la mise en forme d'origine. `lossy` (figé
 *  à l'ouverture) : le contenu porte une couleur ou un alignement, que le Markdown n'écrit pas. */
type Source = { text: string; lossy: boolean };

function openSource(editor: Editor): Source {
  let lossy = false;
  editor.state.doc.descendants((node) => {
    lossy ||= node.attrs.textAlign != null || node.marks.some((m) => m.attrs.color != null);
    return !lossy;
  });
  return { text: editor.getMarkdown().trimEnd(), lossy };
}

function MarkdownSource({ text, lossy, onChange, onDone }: { text: string; lossy: boolean; onChange: (text: string) => void; onDone: () => void }) {
  return (
    <>
      <textarea
        autoFocus
        aria-label={tr("editor:markdownSource")}
        placeholder={tr("editor:placeholder")}
        value={text}
        spellCheck
        onChange={(e) => onChange(e.target.value)}
        className="selectable min-h-0 flex-1 resize-none bg-transparent px-4 py-3 font-mono text-[13px] leading-relaxed outline-none placeholder:text-faint"
      />
      <div className={cn(barCls, "text-[12px] text-muted")}>
        <Code2 size={15} className="shrink-0" />
        <span className="min-w-0 flex-1 truncate">{lossy ? tr("editor:markdownLossy") : tr("editor:markdownHint")}</span>
        <button type="button" className={btnGhost} onClick={onDone}>{tr("editor:richText")}</button>
      </div>
    </>
  );
}

/** Éditeur de message : gras, italique, listes, citation, alignement, couleur, liens. Sortie en HTML.
 *  Le Markdown s'écrit de trois façons : raccourcis à la frappe (`**`, `#`, `-`, `>`), collage d'un
 *  texte Markdown (mis en forme), ou mode source (texte Markdown converti à chaque frappe ; le mode
 *  choisi est retenu pour les messages suivants). */
export function RichEditor({ html, onChange, focusAtStart }: { html: string; onChange: (html: string) => void; focusAtStart: boolean }) {
  const [mode, setMode] = useState(editorMode);
  const [source, setSource] = useState<Source | null>(null);
  const editor = useEditor({
    extensions: [
      StarterKit.configure({ heading: { levels: [1, 2, 3] }, link: { openOnClick: false, autolink: true, protocols: ["mailto"], HTMLAttributes: { rel: "noopener noreferrer" } } }),
      TextAlign.configure({ types: ["heading", "paragraph"] }),
      TextStyle,
      ThemedColor,
      Placeholder.configure({ placeholder: tr("editor:placeholder") }),
      MarkdownPaste,
    ],
    content: html,
    autofocus: focusAtStart ? "start" : false,
    onUpdate: ({ editor: e }) => onChange(e.isEmpty ? "" : e.getHTML()),
    editorProps: { attributes: { "aria-label": "Message", spellcheck: "true", class: "selectable" } },
  });
  if (!editor) return null;

  const switchTo = (m: EditorMode) => {
    setEditorMode(m);
    setMode(m);
    setSource(null);
    if (m === "rich") editor.commands.focus("end");
  };

  if (mode === "markdown") {
    // Converti à l'ouverture, gardé dès la première frappe.
    const src = source ?? openSource(editor);
    const write = (text: string) => {
      setSource({ ...src, text });
      // Chaque frappe réécrit le document : hors de l'historique d'annulation (celui du texte suffit).
      editor.chain().setMeta("addToHistory", false).setContent(text, { contentType: "markdown", emitUpdate: true }).run();
    };
    return <MarkdownSource text={src.text} lossy={src.lossy} onChange={write} onDone={() => switchTo("rich")} />;
  }
  return (
    <>
      <div
        className="composer-editor min-h-0 flex-1 cursor-text overflow-y-auto px-4 py-3"
        onKeyDown={(e) => {
          // ⌘K / Ctrl+K dans l'éditeur : lien (et non la palette de commandes).
          if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") e.stopPropagation();
        }}
        onClick={(e) => { if (e.target === e.currentTarget) editor.commands.focus("end"); }}
      >
        <EditorContent editor={editor} />
      </div>
      <FormatBar editor={editor} onMarkdown={() => switchTo("markdown")} />
    </>
  );
}

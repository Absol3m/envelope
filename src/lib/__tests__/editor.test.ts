// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { Editor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import { TextStyle } from "@tiptap/extension-text-style";
import { Markdown } from "@tiptap/markdown";
import { ThemedColor } from "@/components/RichEditor";
import { looksLikeMarkdown } from "@/lib/markdown";

/** HTML tel que l'éditeur le garde après l'avoir lu (collage, citation, brouillon). */
const kept = (html: string) => {
  const editor = new Editor({ extensions: [StarterKit, TextStyle, ThemedColor], content: html });
  const out = editor.getHTML();
  editor.destroy();
  return out;
};

describe("couleur de texte dans l'éditeur", () => {
  it("le noir et le blanc d'origine disparaissent, le texte prend la couleur du thème", () => {
    const out = kept('<p><span style="color:#000">noir</span> <span style="color:white">blanc</span> <span style="color:rgb(34,34,34)">gris</span></p>');
    expect(out).toBe("<p><span>noir</span> <span>blanc</span> <span>gris</span></p>"); // spans sans style : sans effet
  });
  it("les vraies couleurs et celles de la palette restent", () => {
    const out = kept('<p><span style="color:#dc2626">rouge</span> <span style="color:#6b6b78">gris palette</span></p>');
    expect(out).toBe('<p><span style="color: rgb(220, 38, 38);">rouge</span> <span style="color: rgb(107, 107, 120);">gris palette</span></p>');
  });
});

describe("Markdown dans l'éditeur", () => {
  const md = (text: string) => {
    const editor = new Editor({ extensions: [StarterKit.configure({ link: { protocols: ["mailto"] } }), Markdown] });
    editor.commands.setContent(text, { contentType: "markdown" });
    const out = editor.getHTML();
    const back = editor.getMarkdown().trimEnd();
    editor.destroy();
    return { out, back };
  };

  it("reconnaît un texte Markdown, pas une phrase ordinaire", () => {
    expect(looksLikeMarkdown("# Ordre du jour\n- budget")).toBe(true);
    expect(looksLikeMarkdown("Voir **ce point** demain")).toBe(true);
    expect(looksLikeMarkdown("Le [site](https://exemple.fr)")).toBe(true);
    expect(looksLikeMarkdown("Bonjour, à demain 3 * 4 = 12 #réunion")).toBe(false);
    expect(looksLikeMarkdown("nom_de_fichier.txt et 2. place")).toBe(false);
  });

  it("met en forme titres, gras, listes, citations et liens", () => {
    const { out } = md("## Titre\n\n**gras** et *italique*\n\n- un\n- deux\n\n> cité\n\n[lien](https://exemple.fr)");
    expect(out).toContain("<h2>Titre</h2>");
    expect(out).toContain("<strong>gras</strong>");
    expect(out).toContain("<em>italique</em>");
    expect(out).toContain("<ul>");
    expect(out).toContain("<blockquote>");
    expect(out).toContain('href="https://exemple.fr"');
  });

  it("ne garde ni script, ni gestionnaire d'événement, ni lien javascript:", () => {
    const { out } = md('<script>alert(1)</script>\n\n<img src=x onerror="alert(1)">\n\n[clic](javascript:alert(1)) <b onclick="x()">b</b>');
    expect(out).not.toMatch(/<script|onerror|onclick|javascript:/i);
  });

  it("le contenu revient en Markdown pour le mode source", () => {
    expect(md("**gras**\n\n- un").back).toBe("**gras**\n\n- un");
  });
});

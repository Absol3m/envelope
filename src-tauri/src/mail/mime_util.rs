//! Aides MIME partagées par la lecture OpenPGP et S/MIME.

use std::borrow::Cow;

use mail_parser::{html_to_text, text_to_html, Message, MessageParser, MessagePart, PartKind};

/// Mêmes octets avec des fins de ligne CRLF, comme les signe un client (RFC 3156 §5) : le transport peut les avoir normalisées.
pub fn crlf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 40);
    let mut prev = 0u8;
    for &b in data {
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        prev = b;
    }
    out
}

/// Corps texte et HTML (RFC 8621 `textBody` / `htmlBody`) : toutes leurs parties dans l'ordre de lecture, pas
/// seulement la première (Apple Mail coupe le texte autour de chaque image « inline » : « texte, image, texte »), sauf
/// celles qui sont des fichiers (`is_body_file`).
pub fn bodies(m: &Message) -> (Option<String>, Option<String>) {
    let text = read(m.text_body(), |p| match p.kind() {
        PartKind::Text => p.text().map(Cow::into_owned),
        PartKind::Html => p.text().map(|h| html_to_text(&h)),
        _ => None,
    });
    let html = read(m.html_body(), |p| match p.kind() {
        PartKind::Html => p.text().map(Cow::into_owned),
        PartKind::Text => p.text().map(|t| text_to_html(&t)),
        _ => None,
    });
    (text.map(|v| v.join("\n\n")), html.map(|v| v.join("\n")))
}

fn read<'m>(
    list: impl Iterator<Item = MessagePart<'m>>,
    render: impl Fn(&MessagePart<'m>) -> Option<String>,
) -> Option<Vec<String>> {
    let parts: Vec<String> = list
        .enumerate()
        .filter(|(i, p)| !is_body_file(*i, p))
        .filter_map(|(_, p)| render(&p))
        .collect();
    (!parts.is_empty()).then_some(parts)
}

/// Partie d'un corps (rang `index` dans sa liste) à ranger en pièce jointe : un média « inline » (image d'Apple Mail
/// sans `cid:`), ou un texte nommé après la première partie (fichier .txt joint « inline ») ; la première partie est
/// le message lui-même, même nommée.
pub fn is_body_file(index: usize, part: &MessagePart) -> bool {
    !part.is_text() || (index > 0 && part.attachment_name().is_some())
}

pub fn text_of(data: &[u8], mime: bool) -> (Option<String>, Option<String>) {
    if mime {
        if let Some(m) = MessageParser::default().parse(data) {
            return bodies(&m);
        }
    }
    (Some(String::from_utf8_lossy(data).into_owned()), None)
}

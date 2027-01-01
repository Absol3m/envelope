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
/// celles qui sont des fichiers (`is_body_file`). Comme dans Mail, une image du corps HTML s'y affiche à sa place
/// (`cid:`, voir `body_image_cid`), servie par la pièce jointe enregistrée avec le même identifiant.
pub fn bodies(m: &Message) -> (Option<String>, Option<String>) {
    render(m, true)
}

/// `images` : citer les images du corps ; non pour un contenu déchiffré, dont les parties ne sont pas enregistrées.
fn render(m: &Message, images: bool) -> (Option<String>, Option<String>) {
    let text: Vec<String> = body_texts(m.text_body())
        .filter_map(|p| match p.kind() {
            PartKind::Html => p.text().map(|h| html_to_text(&h)),
            _ => p.text().map(Cow::into_owned),
        })
        .collect();
    let mut html: Vec<Option<String>> = Vec::new();
    let mut cids = Vec::new();
    for (i, p) in m.html_body().enumerate() {
        match p.kind() {
            PartKind::Html | PartKind::Text if is_body_file(i, &p) => {}
            PartKind::Html => html.push(p.text().map(Cow::into_owned)),
            PartKind::Text => html.push(p.text().map(|t| text_to_html(&t))),
            _ => {
                if let Some(cid) = body_image_cid(&p).filter(|_| images) {
                    cids.push((html.len(), cid));
                    html.push(None);
                }
            }
        }
    }
    // Image déjà citée par le HTML du message (`<img src="cid:…">`) : pas de seconde copie.
    for (slot, cid) in cids {
        let cited = html
            .iter()
            .flatten()
            .any(|h| h.contains(&format!("cid:{cid}")));
        if !cited {
            html[slot] = Some(format!("<div><img src=\"cid:{cid}\" alt=\"\"></div>"));
        }
    }
    let html: Vec<String> = html.into_iter().flatten().collect();
    let join = |v: Vec<String>, sep: &str| (!v.is_empty()).then(|| v.join(sep));
    (join(text, "\n\n"), join(html, "\n"))
}

/// Parties textuelles d'un corps, sans les textes nommés placés après la première (des fichiers).
fn body_texts<'m>(
    list: impl Iterator<Item = MessagePart<'m>>,
) -> impl Iterator<Item = MessagePart<'m>> {
    list.enumerate()
        .filter(|(i, p)| p.is_text() && !is_body_file(*i, p))
        .map(|(_, p)| p)
}

/// Content-ID d'une partie, sans les chevrons.
pub fn content_id<'m>(part: &MessagePart<'m>) -> Option<&'m str> {
    part.content_id()
        .map(|c| c.trim_matches(|ch| ch == '<' || ch == '>'))
        .filter(|c| !c.is_empty())
}

/// Identifiant `cid:` d'une image affichable (`is_image`) du corps HTML (média « inline » d'Apple Mail), citée à sa
/// place : son Content-ID s'il se cite sans risque dans le HTML, sinon, s'il n'en a pas, un identifiant tiré de son
/// numéro de partie (stable pour un même message brut). Un Content-ID exotique n'est pas cité (l'image reste une pièce
/// jointe) mais reste enregistré tel quel : le HTML du message peut le citer. Même valeur pour le corps et la pièce
/// jointe enregistrée (`content_id`).
pub fn body_image_cid(part: &MessagePart) -> Option<String> {
    let image = part.content_type().is_some_and(|c| {
        envelope_core::attachment::is_image(&format!("{}/{}", c.ctype(), c.subtype().unwrap_or("")))
    });
    if !image || !part.in_html_body() {
        return None;
    }
    match content_id(part) {
        None => Some(format!("part{}@envelope", part.id())),
        Some(c)
            if c.len() <= 200
                && c.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"@._-+$%=".contains(&b)) =>
        {
            Some(c.to_string())
        }
        Some(_) => None,
    }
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
            return render(&m, false);
        }
    }
    (Some(String::from_utf8_lossy(data).into_owned()), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixed(parts: &str) -> String {
        format!("From: a@x.fr\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n{parts}--b--\r\n")
    }

    const PHOTO: &str = "--b\r\nContent-Disposition: inline; filename=p.jpg\r\nContent-Type: image/jpeg\r\nContent-ID: <p1@x>\r\n\
                         Content-Transfer-Encoding: base64\r\n\r\n/9j/4AAQ\r\n";

    /// Image déjà citée par le HTML du message : une seule copie dans le corps.
    #[test]
    fn image_deja_citee_sans_doublon() {
        let raw = mixed(&format!(
            "--b\r\nContent-Type: text/html\r\n\r\n<p>Voici <img src=\"cid:p1@x\"></p>\r\n{PHOTO}"
        ));
        let m = MessageParser::default().parse(raw.as_bytes()).unwrap();
        let html = bodies(&m).1.unwrap();
        assert_eq!(html.matches("cid:p1@x").count(), 1, "{html}");
    }

    /// Contenu déchiffré : ses parties ne sont pas enregistrées, aucune image n'est citée.
    #[test]
    fn contenu_dechiffre_sans_image_citee() {
        let raw = mixed(&format!(
            "--b\r\nContent-Type: text/plain\r\n\r\nBonjour\r\n{PHOTO}"
        ));
        let (_, html) = text_of(raw.as_bytes(), true);
        let html = html.unwrap();
        assert!(html.contains("Bonjour") && !html.contains("cid:"), "{html}");
        let m = MessageParser::default().parse(raw.as_bytes()).unwrap();
        assert!(bodies(&m).1.unwrap().contains("cid:p1@x"));
    }
}

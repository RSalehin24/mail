//! The HTML of a message as the webmail frames it (R9 10.5 security review). The frame is
//! sandboxed (no scripts, forms or same-origin access) and its response's policy blocks every
//! load but inline styles and embedded images. What a policy cannot stop is removed here:
//! `<meta>` (a refresh would take the frame to the sender's server and tell them the mail was
//! read), `<link>` (DNS prefetch, preconnect) and `<base>` (where links lead). A removed tag
//! leaves a space, so the text on either side cannot join into a new tag (`<<meta>meta ...>`).
//! The page's own `<base target="_blank">` comes first, so a link opens in a new tab and never
//! moves the frame.

const OPENING: &str = "<base target=\"_blank\">";
/// Embedded images shown in all (a message is at most 25 MiB anyway).
const MOST_INLINE_BYTES: usize = 16 * 1024 * 1024;

/// An image carried in the message itself, which the HTML names as `cid:<id>`.
pub(crate) struct Inline {
    pub(crate) id: String,
    pub(crate) content_type: String,
    pub(crate) bytes: Vec<u8>,
}

/// The HTML with each `cid:` image it names turned into a `data:` image, which the frame's
/// policy allows (it loads nothing from anywhere). Only image types are taken.
pub(crate) fn with_inline_images(html: &str, images: &[Inline]) -> String {
    let mut out = html.to_owned();
    let mut budget = MOST_INLINE_BYTES;
    for image in images {
        let usable = image.content_type.starts_with("image/")
            && !image.id.is_empty()
            && image.bytes.len() <= budget
            && image
                .content_type
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/.+-".contains(&byte));
        if !usable {
            continue;
        }
        let reference = format!("cid:{}", image.id);
        if !out.contains(&reference) && !out.contains(&format!("CID:{}", image.id)) {
            continue;
        }
        budget -= image.bytes.len();
        let encoded =
            String::from_utf8(mailadmin_core::encode_base64(&image.bytes)).unwrap_or_default();
        let data = format!("data:{};base64,{encoded}", image.content_type);
        out = out
            .replace(&reference, &data)
            .replace(&format!("CID:{}", image.id), &data);
    }
    out
}
/// Tags taken out of a message's HTML, wherever they appear.
const REMOVED: [&str; 3] = ["meta", "link", "base"];

/// The message's HTML ready for the frame.
pub(crate) fn framed(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + OPENING.len());
    out.push_str(OPENING);
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        out.push_str(before);
        if removed_tag(tag) {
            out.push(' ');
            rest = tag.get(tag_end(tag)..).unwrap_or_default();
        } else {
            out.push('<');
            rest = tag.get(1..).unwrap_or_default();
        }
    }
    out.push_str(rest);
    out
}

/// Whether `text` (starting at `<`) opens one of the removed tags, in any letter case.
fn removed_tag(text: &str) -> bool {
    let name = text.get(1..).unwrap_or_default();
    REMOVED.iter().any(|removed| {
        name.get(..removed.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(removed))
            && name.as_bytes().get(removed.len()).is_none_or(|&next| {
                matches!(next, b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
            })
    })
}

/// Where the tag at the start of `text` ends: after its `>` outside quotes, or the end of the
/// text when it never closes (so more is removed, never less).
fn tag_end(text: &str) -> usize {
    let mut quote = None;
    for (place, character) in text.char_indices() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), _) if open == character => quote = None,
            (None, '>') => return place + 1,
            _ => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_prefetches_and_bases_are_removed_and_links_open_apart() {
        let html = "<html><head><META HTTP-EQUIV=refresh content='0;url=https://x.example/?read'>\
            <link rel=dns-prefetch href=//t.example><base href=https://x.example/></head>\
            <body><p>Hi <a href=https://x.example>there</a></p><metadata>kept</metadata></body></html>";
        assert_eq!(
            framed(html),
            "<base target=\"_blank\"><html><head>   </head><body><p>Hi \
             <a href=https://x.example>there</a></p><metadata>kept</metadata></body></html>"
        );
    }

    #[test]
    fn quotes_hide_a_closing_bracket_and_an_unclosed_tag_takes_the_rest() {
        assert_eq!(
            framed("a<meta content=\"x>y\" http-equiv=refresh>b"),
            format!("{OPENING}a b")
        );
        assert_eq!(framed("a<link rel=x"), format!("{OPENING}a "));
        assert_eq!(framed("<meta/>x<meta\x0cy>z<"), format!("{OPENING} x z<"));
    }

    /// Review 2026-12-05: removing a tag once joined its neighbours into the same tag again.
    #[test]
    fn a_removal_cannot_splice_a_new_tag() {
        for spliced in [
            "<<meta>meta http-equiv=refresh content=0>",
            "<me<meta>ta http-equiv=refresh>",
            "<<link>link rel=preconnect href=https://t.example>",
            "<<<meta>meta>meta>",
        ] {
            let framed = framed(spliced).to_ascii_lowercase();
            assert!(
                !framed.contains("<meta") && !framed.contains("<link"),
                "{framed}"
            );
        }
    }

    #[test]
    fn embedded_images_become_data_and_nothing_else_does() {
        let image = |id: &str, kind: &str| Inline {
            id: id.to_owned(),
            content_type: kind.to_owned(),
            bytes: b"GIF".to_vec(),
        };
        let html = "<img src=\"cid:logo@x\"><img src=cid:script@x><img src=\"cid:missing@x\">";
        let out = with_inline_images(
            html,
            &[image("logo@x", "image/gif"), image("script@x", "text/html")],
        );
        assert_eq!(
            out,
            "<img src=\"data:image/gif;base64,R0lG\"><img src=cid:script@x><img src=\"cid:missing@x\">"
        );
    }

    #[test]
    fn text_with_other_tags_and_unicode_is_kept() {
        let html = "<p>3 < 4 — ünïcode</p><img src=data:x>";
        assert_eq!(framed(html), format!("{OPENING}{html}"));
    }
}

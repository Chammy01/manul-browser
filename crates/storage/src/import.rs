//! M7 (W2): bookmark import from a Netscape bookmark file (the HTML export
//! written by Brave, Chrome, Edge and Firefox).
//!
//! CONTRACT (frozen for M7): the public types, `parse_bookmarks_html` and
//! `SessionStore::import_bookmarks`. The parser keeps only http/https links,
//! flattens nested folders, decodes HTML entities and caps title length; the
//! store inserts everything into one new folder in a single transaction and
//! skips URLs that are already bookmarked.

use rusqlite::params;

use crate::{Result, SessionStore};

/// Largest import file accepted, in bytes.
pub const IMPORT_MAX_BYTES: usize = 5 * 1024 * 1024;
/// Titles longer than this many characters are truncated.
pub const IMPORT_TITLE_MAX_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedBookmark {
    pub title: String,
    pub url: String,
    /// `ADD_DATE` (Unix seconds) when present and valid.
    pub added_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportSummary {
    /// Bookmarks inserted.
    pub added: usize,
    /// Bookmarks skipped because their URL was already bookmarked (or
    /// repeated within the file).
    pub skipped: usize,
}

/// The input is not a Netscape bookmark file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAnExport;

impl std::fmt::Display for NotAnExport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("not a bookmarks export")
    }
}

impl std::error::Error for NotAnExport {}

/// Parse a Netscape bookmark file in document order, flattening folders.
pub fn parse_bookmarks_html(html: &str) -> std::result::Result<Vec<ImportedBookmark>, NotAnExport> {
    let mut rest = html.trim_start_matches('\u{feff}').trim_start();
    let mut export = false;
    let mut items = Vec::new();
    let mut anchor: Option<(ImportedBookmark, String)> = None;
    while let Some((text, tag_start)) = rest.split_once('<') {
        if let Some((_, title)) = anchor.as_mut() {
            title.push_str(text);
        }
        if let Some(comment) = tag_start.strip_prefix("!--") {
            let Some((_, next)) = comment.split_once("-->") else {
                rest = "";
                break;
            };
            rest = next;
            continue;
        }
        let Some(end) = tag_end(tag_start) else {
            rest = "";
            break;
        };
        let tag = tag_start[..end].trim();
        rest = &tag_start[end + 1..];
        let name_end = tag
            .find(|ch: char| ch.is_ascii_whitespace())
            .unwrap_or(tag.len());
        let (name, attrs) = tag.split_at(name_end);
        if name.eq_ignore_ascii_case("!doctype")
            && attrs
                .trim()
                .eq_ignore_ascii_case("netscape-bookmark-file-1")
        {
            export = true;
        }
        if !export {
            continue;
        }
        if ["a", "/a", "dt", "h3", "/dl"]
            .iter()
            .any(|tag| name.eq_ignore_ascii_case(tag))
        {
            finish_anchor(&mut items, anchor.take());
        }
        if name.eq_ignore_ascii_case("a")
            && let Some(item) = parse_link(attrs)
        {
            anchor = Some((item, String::new()));
        }
    }
    if let Some((_, title)) = anchor.as_mut() {
        title.push_str(rest.split('<').next().unwrap_or_default());
    }
    finish_anchor(&mut items, anchor);
    export.then_some(items).ok_or(NotAnExport)
}

fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in tag.bytes().enumerate() {
        if let Some(delimiter) = quote {
            if byte == delimiter {
                quote = None;
            }
        } else {
            match byte {
                b'>' => return Some(index),
                b'\'' | b'"' => quote = Some(byte),
                _ => {}
            }
        }
    }
    None
}

fn parse_link(mut attrs: &str) -> Option<ImportedBookmark> {
    let mut href = None;
    let mut added_at = None;
    loop {
        attrs = attrs.trim_start();
        if attrs.is_empty() {
            break;
        }
        let end = attrs
            .find(|ch: char| ch.is_ascii_whitespace() || ch == '=')
            .unwrap_or(attrs.len());
        let (name, tail) = attrs.split_at(end);
        attrs = tail.trim_start();
        let Some(value) = attrs.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let (value, tail) = if let Some(quote @ ('\'' | '"')) = value.chars().next() {
            value[1..].split_once(quote)?
        } else {
            value.split_at(
                value
                    .find(|ch: char| ch.is_ascii_whitespace())
                    .unwrap_or(value.len()),
            )
        };
        attrs = tail;
        if name.eq_ignore_ascii_case("href") && href.is_none() {
            href = Some(decode_entities(value));
        } else if name.eq_ignore_ascii_case("add_date") && added_at.is_none() {
            added_at = value
                .parse()
                .ok()
                .filter(|at| (0..=253_402_300_799).contains(at));
        }
    }

    let href = href?;
    let url = href.trim();
    let (scheme, address) = url.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || address.is_empty()
    {
        return None;
    }
    Some(ImportedBookmark {
        title: String::new(),
        url: url.to_owned(),
        added_at,
    })
}

fn finish_anchor(items: &mut Vec<ImportedBookmark>, anchor: Option<(ImportedBookmark, String)>) {
    if let Some((mut item, raw_title)) = anchor {
        let title = decode_entities(&raw_title);
        let title = title.trim();
        let title = if title.is_empty() { &item.url } else { title };
        item.title = title.chars().take(IMPORT_TITLE_MAX_CHARS).collect();
        items.push(item);
    }
}

fn decode_entities(mut text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    while let Some((plain, entity)) = text.split_once('&') {
        decoded.push_str(plain);
        let end = entity
            .bytes()
            .take(32)
            .position(|byte| !byte.is_ascii_alphanumeric() && byte != b'#');
        if let Some(end) = end
            && entity.as_bytes()[end] == b';'
            && let Some(character) = entity_char(&entity[..end])
        {
            decoded.push(character);
            text = &entity[end + 1..];
        } else {
            decoded.push('&');
            text = entity;
        }
    }
    decoded.push_str(text);
    decoded
}

fn entity_char(entity: &str) -> Option<char> {
    if let Some(number) = entity.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        }
        .ok()?;
        return Some(
            char::from_u32(code)
                .filter(|ch| *ch != '\0')
                .unwrap_or('\u{fffd}'),
        );
    }
    Some(match entity {
        "amp" | "AMP" => '&',
        "lt" | "LT" => '<',
        "gt" | "GT" => '>',
        "quot" | "QUOT" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" | "COPY" => '©',
        "reg" | "REG" => '®',
        "trade" => '™',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        _ => return None,
    })
}

impl SessionStore {
    /// Insert items into a new folder in one transaction, skipping saved URLs.
    pub fn import_bookmarks(
        &self,
        folder_name: &str,
        items: &[ImportedBookmark],
        now: i64,
    ) -> Result<ImportSummary> {
        self.import_bookmarks_with_folder(folder_name, items, now)
            .map(|(_, summary)| summary)
    }

    /// Import bookmarks and return the new folder's id so callers can select it.
    pub fn import_bookmarks_with_folder(
        &self,
        folder_name: &str,
        items: &[ImportedBookmark],
        now: i64,
    ) -> Result<(i64, ImportSummary)> {
        let tx = self.conn.unchecked_transaction()?;
        let folder = self.add_bookmark_folder(folder_name)?;
        let mut summary = ImportSummary::default();
        {
            let mut insert = tx.prepare(
                "INSERT INTO bookmarks (folder_id, title, url, position, added_at)
                 SELECT ?1, ?2, ?3, ?4, ?5
                 WHERE NOT EXISTS (SELECT 1 FROM bookmarks WHERE url = ?3)",
            )?;
            for item in items {
                let inserted = insert.execute(params![
                    folder,
                    item.title,
                    item.url,
                    summary.added as i64,
                    item.added_at.unwrap_or(now)
                ])?;
                summary.added += inserted;
                summary.skipped += 1 - inserted;
            }
        }
        tx.commit()?;
        Ok((folder, summary))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is an automatically generated file. -->
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3>
    <DL><p>
        <DT><H3>Nested</H3>
        <DL><p>
            <DT><A HREF="https://example.org/?a=1&amp;b=2" ADD_DATE="123">Tea &amp; &#x2615;</A>
            <DT><A HREF="javascript:alert(1)">Shortcut</A>
            <DT><A HREF="data:text/html,hi">Data</A>
            <DT><A HREF="file:///local.html">Local</A>
            <DT><A HREF="ftp://example.org">FTP</A>
        </DL><p>
    </DL><p>
</DL><p>"#;

    const FIREFOX: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks Menu</H1>
<DL><p>
    <DT><H3 ADD_DATE="1690000000" LAST_MODIFIED="1690000001">Mozilla Firefox</H3>
    <DL><p>
        <DT><A ADD_DATE='invalid' HREF='http://example.net/?q=&#34;yes&#34;' ICON_URI="data:x>y"></A>
        <DT><A HREF="place:sort=8&maxResults=10">Recent Tags</A>
        <DT><A HREF="https://example.org/?a=1&amp;b=2">Already imported</A>
    </DL><p>
</DL>"#;

    #[test]
    fn chrome_and_firefox_exports_flatten_and_decode() {
        let chrome = parse_bookmarks_html(CHROME).unwrap();
        assert_eq!(
            chrome,
            [ImportedBookmark {
                title: "Tea & ☕".into(),
                url: "https://example.org/?a=1&b=2".into(),
                added_at: Some(123),
            }]
        );
        let firefox = parse_bookmarks_html(FIREFOX).unwrap();
        assert_eq!(firefox.len(), 2);
        assert_eq!(firefox[0].url, "http://example.net/?q=\"yes\"");
        assert_eq!(firefox[0].title, firefox[0].url);
        assert_eq!(firefox[0].added_at, None);
    }

    #[test]
    fn rejects_other_html_and_caps_unicode_titles() {
        assert_eq!(
            parse_bookmarks_html("<!DOCTYPE html><a href='https://a.test'>A</a>"),
            Err(NotAnExport)
        );
        let title = "é".repeat(IMPORT_TITLE_MAX_CHARS + 1);
        let input =
            format!("\u{feff}<!doctype netscape-bookmark-file-1><a href=HTTPS://a.test>{title}");
        assert_eq!(
            parse_bookmarks_html(&input).unwrap()[0]
                .title
                .chars()
                .count(),
            IMPORT_TITLE_MAX_CHARS
        );
    }

    #[test]
    fn import_appends_one_folder_and_counts_both_kinds_of_duplicates() {
        let store = SessionStore::open_in_memory().unwrap();
        let existing_folder = store.add_bookmark_folder("Existing").unwrap();
        let mut items = parse_bookmarks_html(CHROME).unwrap();
        store
            .add_bookmark(Some(existing_folder), "Existing", &items[0].url, 1)
            .unwrap();
        items.extend(parse_bookmarks_html(FIREFOX).unwrap());
        items.extend(parse_bookmarks_html(FIREFOX).unwrap());
        assert_eq!(
            store.import_bookmarks("Imported", &items, 99).unwrap(),
            ImportSummary {
                added: 1,
                skipped: 4,
            }
        );
        let folders = store.bookmark_folders().unwrap();
        assert_eq!(folders[1].name, "Imported");
        let saved = store.bookmarks().unwrap();
        assert_eq!(saved[1].folder_id, Some(folders[1].id));
        assert_eq!(saved[1].added_at, 99);
    }

    #[test]
    fn import_rolls_back_folder_and_earlier_bookmarks_on_error() {
        let store = SessionStore::open_in_memory().unwrap();
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER fail_import BEFORE INSERT ON bookmarks WHEN NEW.added_at = 99
             BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
            )
            .unwrap();
        let mut items = parse_bookmarks_html(CHROME).unwrap();
        items.extend(parse_bookmarks_html(FIREFOX).unwrap());
        assert!(store.import_bookmarks("Imported", &items, 99).is_err());
        assert!(store.bookmark_folders().unwrap().is_empty());
        assert!(store.bookmarks().unwrap().is_empty());
    }
}

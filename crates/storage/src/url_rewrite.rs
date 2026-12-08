//! Schema v6: one-time rewrite of stored internal URLs from the pre-rebrand
//! origin (`https://velin.localhost`) to `https://manul.localhost`.
//!
//! Deliberately not a blind SQL `REPLACE`: only a URL that *starts* with the old
//! origin, followed by end / `/` / `?` / `#`, is rewritten.

use rusqlite::Transaction;
use serde_json::Value;

use crate::Result;

const OLD_ORIGIN: &str = "https://velin.localhost";
const NEW_ORIGIN: &str = "https://manul.localhost";

/// New URL if `url` is on the old internal origin, else `None`.
pub(crate) fn rewrite_url(url: &str) -> Option<String> {
    let head = url.get(..OLD_ORIGIN.len())?;
    if !head.eq_ignore_ascii_case(OLD_ORIGIN) {
        return None;
    }
    let rest = &url[OLD_ORIGIN.len()..];
    match rest.as_bytes().first() {
        None | Some(b'/' | b'?' | b'#') => Some(format!("{NEW_ORIGIN}{rest}")),
        _ => None,
    }
}

fn walk(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (key, child) in map.iter_mut() {
                if key == "url"
                    && let Value::String(s) = child
                {
                    if let Some(new) = rewrite_url(s) {
                        *s = new;
                        changed = true;
                    }
                } else {
                    changed |= walk(child);
                }
            }
            changed
        }
        Value::Array(items) => items.iter_mut().fold(false, |acc, v| walk(v) | acc),
        _ => false,
    }
}

/// Rewritten JSON text, or `None` if nothing changed (or it is not valid JSON).
fn rewrite_json(text: &str) -> Option<String> {
    let mut value: Value = serde_json::from_str(text).ok()?;
    walk(&mut value).then(|| value.to_string())
}

fn rewrite_json_table(tx: &Transaction<'_>, table: &str) -> Result<()> {
    let rows: Vec<(i64, String)> = tx
        .prepare(&format!("SELECT id, data FROM {table}"))?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, data) in rows {
        if let Some(new) = rewrite_json(&data) {
            tx.execute(
                &format!("UPDATE {table} SET data = ?1 WHERE id = ?2"),
                rusqlite::params![new, id],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn run(tx: &Transaction<'_>) -> Result<()> {
    rewrite_json_table(tx, "session")?;
    rewrite_json_table(tx, "closed_tabs")?;
    let rows: Vec<(i64, String)> = tx
        .prepare("SELECT id, url FROM bookmarks WHERE lower(url) LIKE 'https://velin.localhost%'")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, url) in rows {
        if let Some(new) = rewrite_url(&url) {
            tx.execute(
                "UPDATE bookmarks SET url = ?1 WHERE id = ?2",
                rusqlite::params![new, id],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::rewrite_url;

    #[test]
    fn matches_only_on_origin_boundary() {
        let m = |u| rewrite_url(u);
        assert_eq!(
            m("https://velin.localhost"),
            Some("https://manul.localhost".into())
        );
        assert_eq!(
            m("HTTPS://Velin.LocalHost/a?b#c"),
            Some("https://manul.localhost/a?b#c".into())
        );
        assert_eq!(
            m("https://velin.localhost?x=1"),
            Some("https://manul.localhost?x=1".into())
        );
        assert_eq!(
            m("https://velin.localhost#f"),
            Some("https://manul.localhost#f".into())
        );
        assert_eq!(m("https://velin.localhost.example/x"), None);
        assert_eq!(m("https://velin.localhost:8080/"), None);
        assert_eq!(m("https://evil.test/https://velin.localhost/"), None);
        assert_eq!(m("https://velin.locali"), None);
    }
}

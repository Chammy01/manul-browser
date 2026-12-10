use manul_storage::{GroupColor, GroupRecord, Result, Session, SessionStore, TabRecord};

fn tab(id: u32) -> TabRecord {
    TabRecord {
        url: format!("https://example.test/{id}"),
        title: format!("Tab {id}"),
        group_id: Some(7),
        container: None,
        pinned: false,
    }
}

fn session() -> Session {
    Session {
        tabs: vec![tab(0), tab(1)],
        groups: vec![GroupRecord {
            id: 7,
            name: "Research".into(),
            color: GroupColor::Teal,
            collapsed: true,
        }],
        active: 1,
    }
}

#[test]
fn empty_database_has_no_session() -> Result<()> {
    assert_eq!(SessionStore::open_in_memory()?.load()?, None);
    Ok(())
}

#[test]
fn session_round_trips() -> Result<()> {
    let store = SessionStore::open_in_memory()?;
    let session = session();
    store.save(&session)?;
    assert_eq!(store.load()?, Some(session));
    Ok(())
}

#[test]
fn save_overwrites_previous_session() -> Result<()> {
    let store = SessionStore::open_in_memory()?;
    store.save(&session())?;
    let replacement = Session::default();
    store.save(&replacement)?;
    assert_eq!(store.load()?, Some(replacement));
    Ok(())
}

#[test]
fn closed_tabs_pop_in_lifo_order() -> Result<()> {
    let store = SessionStore::open_in_memory()?;
    store.push_closed_tab(&tab(1))?;
    store.push_closed_tab(&tab(2))?;
    assert_eq!(store.pop_closed_tab()?, Some(tab(2)));
    assert_eq!(store.pop_closed_tab()?, Some(tab(1)));
    assert_eq!(store.pop_closed_tab()?, None);
    Ok(())
}

#[test]
fn closed_tabs_retain_the_latest_25() -> Result<()> {
    let store = SessionStore::open_in_memory()?;
    for id in 0..30 {
        store.push_closed_tab(&tab(id))?;
    }
    for id in (5..30).rev() {
        assert_eq!(store.pop_closed_tab()?, Some(tab(id)));
    }
    assert_eq!(store.pop_closed_tab()?, None);
    Ok(())
}

#[test]
fn clear_closed_tabs_empties_the_recently_closed_list() -> Result<()> {
    let store = SessionStore::open_in_memory()?;
    store.push_closed_tab(&tab(1))?;
    store.push_closed_tab(&tab(2))?;
    store.clear_closed_tabs()?;
    assert_eq!(store.pop_closed_tab()?, None);
    Ok(())
}

#[test]
fn file_database_persists_across_reopening() -> Result<()> {
    let directory = tempfile::tempdir().expect("create database directory");
    let path = directory.path().join("manul.db");
    let session = session();
    {
        let store = SessionStore::open(&path)?;
        store.save(&session)?;
        store.push_closed_tab(&tab(2))?;
    }
    let store = SessionStore::open(&path)?;
    assert_eq!(store.load()?, Some(session));
    assert_eq!(store.pop_closed_tab()?, Some(tab(2)));
    Ok(())
}

#[test]
fn shields_settings_and_stats_round_trip() {
    use manul_storage::ShieldsPrefs;
    let store = SessionStore::open_in_memory().unwrap();
    assert_eq!(store.shields_prefs().unwrap(), ShieldsPrefs::default());
    assert!(store.site_shields("example.org").unwrap());
    store.set_site_shields("example.org", false).unwrap();
    assert!(!store.site_shields("example.org").unwrap());
    assert!(store.site_shields("other.org").unwrap());
    assert!(
        store
            .shields_disabled_hosts()
            .unwrap()
            .contains("example.org")
    );
    store.set_site_shields("example.org", true).unwrap();
    assert!(store.site_shields("example.org").unwrap());
    assert!(store.shields_disabled_hosts().unwrap().is_empty());

    let prefs = ShieldsPrefs {
        upgrade_https: false,
        hide_ad_boxes: false,
        ..ShieldsPrefs::default()
    };
    store.set_shields_prefs(prefs).unwrap();
    assert_eq!(store.shields_prefs().unwrap(), prefs);
    assert_eq!(store.blocked_requests().unwrap(), 0);
    store.add_blocked_requests(14).unwrap();
    store.add_blocked_requests(5).unwrap();
    assert_eq!(store.blocked_requests().unwrap(), 19);
}

#[test]
fn migrates_m1_database_without_losing_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manul.db");
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(
        "PRAGMA user_version = 1;
         CREATE TABLE session (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL);
         CREATE TABLE closed_tabs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);",
    )
    .unwrap();
    let tab = TabRecord {
        url: "https://example.org".into(),
        title: "Example".into(),
        group_id: None,
        container: None,
        pinned: false,
    };
    let session = Session {
        tabs: vec![tab.clone()],
        ..Session::default()
    };
    old.execute(
        "INSERT INTO session VALUES (1, ?1)",
        [serde_json::to_string(&session).unwrap()],
    )
    .unwrap();
    old.execute(
        "INSERT INTO closed_tabs VALUES (1, ?1)",
        [serde_json::to_string(&tab).unwrap()],
    )
    .unwrap();
    drop(old);
    let store = SessionStore::open(&path).unwrap();
    assert_eq!(store.load().unwrap(), Some(session));
    assert_eq!(store.pop_closed_tab().unwrap(), Some(tab));
    assert_eq!(
        store.shields_prefs().unwrap(),
        manul_storage::ShieldsPrefs::default()
    );
    assert_eq!(
        rusqlite::Connection::open(&path)
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
}

fn user_version(path: &std::path::Path) -> u32 {
    rusqlite::Connection::open(path)
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn v5_to_v6_rewrites_internal_urls_only_on_origin_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manul.db");
    drop(SessionStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mk = |url: &str| serde_json::json!({"url": url, "title": "t", "group_id": null, "container": null});
    let session = serde_json::json!({
        "tabs": [
            mk("https://velin.localhost/settings"),
            mk("HTTPS://Velin.Localhost"),
            mk("https://velin.localhost.example/x"),
            mk("https://evil.test/https://velin.localhost/"),
            mk("https://example.org/")
        ],
        "groups": [],
        "active": 0
    });
    conn.execute("INSERT INTO session VALUES (1, ?1)", [session.to_string()])
        .unwrap();
    conn.execute(
        "INSERT INTO closed_tabs VALUES (1, ?1)",
        [mk("https://velin.localhost/history?q=1").to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO closed_tabs VALUES (2, ?1)",
        [mk("https://velin.localhost.example/").to_string()],
    )
    .unwrap();
    for (i, url) in [
        "https://velin.localhost/bookmarks",
        "https://velin.localhost#frag",
        "https://velin.localhost.example/",
        "https://evil.test/https://velin.localhost/",
    ]
    .iter()
    .enumerate()
    {
        conn.execute(
            "INSERT INTO bookmarks (title, url, position, added_at) VALUES ('b', ?1, ?2, 0)",
            rusqlite::params![url, i as i64],
        )
        .unwrap();
    }
    // Roll back the M6 (v7) tables too, so this is a real v5 file.
    conn.execute_batch("DROP TABLE stats_hourly; DROP TABLE blocked_domains; DROP TABLE favicons;")
        .unwrap();
    conn.pragma_update(None, "user_version", 5).unwrap();
    drop(conn);

    let store = SessionStore::open(&path).unwrap();
    let urls: Vec<String> = store
        .load()
        .unwrap()
        .unwrap()
        .tabs
        .into_iter()
        .map(|t| t.url)
        .collect();
    assert_eq!(
        urls,
        [
            "https://manul.localhost/settings",
            "https://manul.localhost",
            "https://velin.localhost.example/x",
            "https://evil.test/https://velin.localhost/",
            "https://example.org/"
        ]
    );
    assert_eq!(
        store.pop_closed_tab().unwrap().unwrap().url,
        "https://velin.localhost.example/"
    );
    assert_eq!(
        store.pop_closed_tab().unwrap().unwrap().url,
        "https://manul.localhost/history?q=1"
    );
    let bookmarks: Vec<String> = store
        .bookmarks()
        .unwrap()
        .into_iter()
        .map(|b| b.url)
        .collect();
    assert_eq!(
        bookmarks,
        [
            "https://manul.localhost/bookmarks",
            "https://manul.localhost#frag",
            "https://velin.localhost.example/",
            "https://evil.test/https://velin.localhost/"
        ]
    );
    drop(store);
    assert_eq!(user_version(&path), 10);
    // Reopen is a no-op.
    drop(SessionStore::open(&path).unwrap());
    assert_eq!(user_version(&path), 10);
}

use super::*;

const RULES: &str = r"||ads.example^$script
@@||ads.example/allowed.js$script
||ads.example/important.js$script,important
@@||ads.example/important.js$script
||tracker.example^$third-party
||redirect.example^$script,redirect=unavailable.js
news.example##.page-ad
##.generic-ad
except.example#@#.generic-ad
@@||no-generic.example^$generichide
";

fn config(dir: &tempfile::TempDir) -> ShieldsConfig {
    ShieldsConfig {
        data_dir: dir.path().to_owned(),
    }
}

fn fixture() -> Shields {
    let dir = tempfile::tempdir().unwrap();
    let mut shields = Shields::new(config(&dir));
    shields.engine = build_engine(RULES);
    shields
}

#[test]
fn matches_network_rules_and_exceptions() {
    use BlockDecision::{Allow, Block};
    let shields = fixture();
    let source = "https://news.example/";
    for (url, kind, expected) in [
        ("https://ads.example/asset.js", "script", Block),
        ("https://ads.example/asset.js", "image", Allow),
        ("https://ads.example/asset.js", "document", Allow),
        ("https://ads.example/allowed.js", "script", Allow),
        ("https://ads.example/important.js", "script", Block),
        ("https://tracker.example/a", "image", Block),
        ("https://redirect.example/a", "script", Block),
        ("not a URL", "script", Allow),
    ] {
        assert_eq!(shields.check_request(url, source, kind), expected, "{url}");
    }
    assert_eq!(
        shields.check_request(
            "https://tracker.example/a",
            "https://tracker.example/",
            "image"
        ),
        Allow
    );
}

#[test]
fn cosmetic_selectors_respect_page_exceptions() {
    let shields = fixture();
    let classes = ["generic-ad".to_owned()];
    let news = "https://news.example/";
    assert_eq!(
        shields.page_cosmetics(news).css,
        ".page-ad{display:none!important}\n"
    );
    assert_eq!(
        shields.generic_hide_css(news, &classes, &[]),
        ".generic-ad{display:none!important}\n"
    );
    assert_eq!(
        shields.generic_hide_css("https://except.example/", &classes, &[]),
        ""
    );
    let no_generic = "https://no-generic.example/";
    assert!(shields.page_cosmetics(no_generic).generichide);
    assert_eq!(shields.generic_hide_css(no_generic, &classes, &[]), "");
    assert_eq!(
        hide_css((0..501).map(|i| format!(".ad-{i}")))
            .lines()
            .count(),
        2
    );
}

#[test]
fn cache_round_trip_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    assert!(update_due(&config));
    let mut shields = Shields::new(config.clone());
    let counts = || {
        vec![ListRuleCount {
            name: "Example List".to_owned(),
            rules: count_rules(RULES),
        }]
    };
    let downloaded_at = SystemTime::now() - LIST_MAX_AGE - Duration::from_secs(1);
    shields
        .install_update(ListUpdate::prepare(
            &config,
            RULES,
            counts(),
            downloaded_at,
            None,
        ))
        .unwrap();
    assert!(update_due(&config));
    // No scriptlet library is cached here; a recent failed download keeps it
    // from making the lists "due" again.
    library::note_failure(&config);
    shields
        .install_update(ListUpdate::prepare(
            &config,
            RULES,
            counts(),
            SystemTime::now(),
            None,
        ))
        .unwrap();
    assert!(!update_due(&config));
    assert_eq!(shields.status().rule_count, RULES.lines().count());
    assert_eq!(shields.status().per_list, counts());
    assert_eq!(Shields::new(config.clone()).status(), shields.status());
    let path = config.data_dir.join("filters.cache");
    let mut data = std::fs::read(&path).unwrap();
    data[36] ^= 1;
    std::fs::write(&path, data).unwrap();
    assert_eq!(Shields::new(config.clone()).status(), shields.status());
    std::fs::write(path, b"broken").unwrap();
    assert!(update_due(&config));
    assert_eq!(Shields::new(config).status().rule_count, 0);
}

#[test]
fn upgrades_public_domains_preserving_url_parts() {
    let url = "HTTP://example.com:80/a?q=1#hash";
    assert_eq!(
        upgrade_https(url).as_deref(),
        Some("https://example.com:80/a?q=1#hash")
    );
    for host in [
        "localhost",
        "127.0.0.1",
        "[::1]",
        "printer",
        "a.local.",
        "a.lan",
        "a.internal",
        "a.home.arpa",
        "home.arpa",
    ] {
        assert_eq!(upgrade_https(&format!("http://{host}/")), None, "{host}");
    }
    assert_eq!(upgrade_https("https://example.com/"), None);
}

#[test]
fn removes_tracking_keys_without_reencoding_other_pairs() {
    assert_eq!(
        strip_tracking_params(
            "https://example.com/?x=%20&utm_custom=foo&x=+&%67clid=1&empty&ref_src=z#hash"
        )
        .as_deref(),
        Some("https://example.com/?x=%20&x=+&empty#hash")
    );
    assert_eq!(
        strip_tracking_params("https://example.com/?fbclid=1#hash").as_deref(),
        Some("https://example.com/#hash")
    );
    assert_eq!(strip_tracking_params("https://example.com/?#hash"), None);
    assert_eq!(
        strip_tracking_params("https://example.com/?x=1#utm_source=y"),
        None
    );
}

#[test]
#[ignore = "downloads the live filter lists"]
fn downloads_real_lists() {
    fn assert_send<T: Send>() {}
    assert_send::<ListUpdate>();
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let start = std::time::Instant::now();
    let update = download_lists(&config).unwrap();
    let download = start.elapsed();
    let mut shields = Shields::new(config.clone());
    let install_start = std::time::Instant::now();
    shields.install_update(update).unwrap();
    let install = install_start.elapsed();
    let count = shields.status().rule_count;
    println!(
        "Downloaded + built {count} rules in {download:.2?} (background), UI-thread install {install:.2?}"
    );
    assert!(count > 0);
    // The pinned scriptlet library was fetched, verified and cached, and the
    // YouTube lists now yield an injectable script for the watch page.
    assert!(library::load(&config).is_some());
    let youtube = shields
        .page_cosmetics("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        .script
        .expect("YouTube scriptlets");
    println!("YouTube script: {} bytes", youtube.len());
    assert!(youtube.contains("adPlacements") || youtube.contains("playerResponse"));
    assert!(
        shields
            .page_cosmetics("https://example.com/")
            .script
            .is_none()
    );
}

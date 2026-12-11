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
        501
    );
}

#[test]
fn procedural_selector_cannot_disable_valid_ones() {
    // Before v0.1.3 these shared one rule, and the browser dropped all of them
    // because `:has-text(...)` is not CSS (YouTube's feed ad hiding broke so).
    let css = hide_css(
        [
            "ytd-rich-item-renderer:has(> #content > ytd-ad-slot-renderer)",
            ".yt-virtual-list__item:has-text(Ad)",
            "#masthead-ad",
            "div:upward(2)",
            ".x:xpath(..)",
            "  ",
        ]
        .map(String::from),
    );
    assert_eq!(
        css,
        "ytd-rich-item-renderer:has(> #content > ytd-ad-slot-renderer){display:none!important}\n\
         #masthead-ad{display:none!important}\n"
    );
    // Every rule stands alone.
    assert!(
        css.lines()
            .all(|line| line.ends_with("{display:none!important}"))
    );
}

#[test]
fn bare_hostnames_become_hostname_rules() {
    // Peter Lowe's list as served now: bare hostnames, some with `*.`.
    let pgl = "[Adblock]\n! comment\n*.t.co\nt.co\n*.207.net\n1.2.3.4\n||already.example^\n";
    let normalized = normalize_hostnames(pgl);
    assert_eq!(
        normalized,
        "[Adblock]\n! comment\n||t.co^\n||t.co^\n||207.net^\n1.2.3.4\n||already.example^\n"
    );
    let shields = Shields {
        engine: build_engine(&normalized),
        ..fixture()
    };
    let check = |url: &str| shields.check_request(url, "https://www.youtube.com/", "image");
    // Hosts containing "t.co" as a substring stay reachable.
    for url in [
        "https://yt3.ggpht.com/ytc/abc=s88-c-k-c0x00ffffff-no-rj",
        "https://lh3.googleusercontent.com/a/ACg8oc=s96-c",
        "https://www.microsoft.com/favicon.ico",
        "https://example.com/t.co/x.png",
    ] {
        assert_eq!(check(url), BlockDecision::Allow, "{url}");
    }
    for url in [
        "https://t.co/abc",
        "https://x.t.co/abc",
        "https://ads.207.net/a.gif",
    ] {
        assert_eq!(check(url), BlockDecision::Block, "{url}");
    }
    // The old reading blocked them: proof the test exercises the bug.
    let raw = Shields {
        engine: build_engine(pgl),
        ..fixture()
    };
    assert_eq!(
        raw.check_request(
            "https://yt3.ggpht.com/ytc/abc=s88",
            "https://www.youtube.com/",
            "image"
        ),
        BlockDecision::Block
    );
}

#[test]
fn hostname_normalization_leaves_filters_alone() {
    // EasyPrivacy-style substring filters and other syntax are not hostnames.
    for line in [
        "-didomi.js",
        "_chartbeat.js",
        "/ads/banner.",
        "example.com##.ad",
        "||a.example^$third-party",
        "@@||b.example^",
        "ads.js",
        "x.1",
    ] {
        let expected = if line == "ads.js" { "||ads.js^\n" } else { "" };
        let normalized = normalize_hostnames(line);
        if expected.is_empty() {
            assert_eq!(normalized, format!("{line}\n"), "{line}");
        } else {
            // A two-letter alphabetic last label is a valid hostname shape;
            // only hosts-style lists are normalized, so this never reaches
            // EasyList-style lists.
            assert_eq!(normalized, expected);
        }
    }
    assert!(
        !DEFAULT_LISTS
            .iter()
            .any(|list| list.hostnames && list.trusted)
    );
    let hostname_lists: Vec<&str> = DEFAULT_LISTS
        .iter()
        .filter(|list| list.hostnames)
        .map(|list| list.name)
        .collect();
    assert_eq!(hostname_lists, ["Peter Lowe's ad and tracking server list"]);
}

fn sources() -> Vec<ListSource> {
    ["A", "B", "C"]
        .into_iter()
        .map(|name| ListSource {
            trusted: name == "B",
            ..list(name, name)
        })
        .collect()
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn refresh_keeps_the_old_engine_when_a_cached_list_fails() {
    let fetch = |url: &str| match url {
        "B" => Err("timed out".to_owned()),
        _ => Ok(format!(
            "||{url}.example^
"
        )),
    };
    let error = collect_lists(&sources(), &names(&["A", "B"]), fetch).unwrap_err();
    assert!(error.0.contains('B'), "{error}");
    assert!(!error.0.contains('A'), "{error}");
    // An empty body counts as a failure too.
    let empty = |url: &str| {
        Ok(if url == "A" {
            String::new()
        } else {
            "||x.example^
"
            .into()
        })
    };
    assert!(collect_lists(&sources(), &names(&["A"]), empty).is_err());
}

#[test]
fn refresh_skips_a_new_list_that_fails() {
    let fetch = |url: &str| match url {
        "C" => Err("404".to_owned()),
        _ => Ok(format!(
            "||{url}.example^
"
        )),
    };
    let (lists, per_list) = collect_lists(&sources(), &names(&["A", "B"]), fetch).unwrap();
    assert_eq!(per_list.len(), 2);
    assert_eq!(lists.len(), 2);
    // Trust follows the source, not the position.
    assert_eq!(
        lists
            .iter()
            .map(|(_, trusted)| *trusted)
            .collect::<Vec<_>>(),
        [false, true]
    );
    // With no engine yet, anything that downloads is installed; all failing is an error.
    assert!(collect_lists(&sources(), &[], fetch).is_ok());
    assert!(collect_lists(&sources(), &[], |_| Err("offline".to_owned())).is_err());
}

#[test]
fn cache_round_trip_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    assert!(update_due(&config, &library::never_verify()));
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
            &[(RULES, false)],
            counts(),
            downloaded_at,
            None,
        ))
        .unwrap();
    assert!(update_due(&config, &library::never_verify()));
    // No scriptlet library is cached here; a recent failed download keeps it
    // from making the lists "due" again.
    library::note_failure(&config);
    shields
        .install_update(ListUpdate::prepare(
            &config,
            &[(RULES, false)],
            counts(),
            SystemTime::now(),
            None,
        ))
        .unwrap();
    assert!(!update_due(&config, &library::never_verify()));
    assert_eq!(shields.status().rule_count, RULES.lines().count());
    assert_eq!(shields.status().per_list, counts());
    assert_eq!(Shields::new(config.clone()).status(), shields.status());
    let path = config.data_dir.join("filters.cache");
    let mut data = std::fs::read(&path).unwrap();
    data[36] ^= 1;
    std::fs::write(&path, data).unwrap();
    assert_eq!(Shields::new(config.clone()).status(), shields.status());
    std::fs::write(path, b"broken").unwrap();
    assert!(update_due(&config, &library::never_verify()));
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
    let update = download_lists(&config, &[], &library::never_verify()).unwrap();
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
    assert!(library::load(&config, &library::never_verify()).is_some());
    let youtube = shields
        .page_cosmetics("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        .script
        .expect("YouTube scriptlets");
    println!("YouTube script: {} bytes", youtube.len());
    assert!(youtube.contains("adPlacements") || youtube.contains("playerResponse"));
    // v0.1.3: uBO's trusted YouTube rules (filters + Quick fixes) are included...
    assert!(
        shields
            .status()
            .per_list
            .iter()
            .any(|list| list.name == "uBlock Origin quick fixes")
    );
    assert!(
        youtube.contains("trustedReplaceXhrResponse"),
        "trusted rules missing"
    );
    // ...and withheld in strict mode.
    shields.set_trusted_scriptlets(false);
    let strict = shields
        .page_cosmetics("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        .script
        .unwrap_or_default();
    println!(
        "YouTube script: {} bytes, strict mode {} bytes",
        youtube.len(),
        strict.len()
    );
    assert!(!strict.contains("trustedReplaceXhrResponse"));
    shields.set_trusted_scriptlets(true);
    assert!(
        shields
            .page_cosmetics("https://example.com/")
            .script
            .is_none()
    );
    // Peter Lowe's bare hostnames no longer block avatars and profile photos.
    for url in [
        "https://yt3.ggpht.com/ytc/AIdro_kX4Yz=s88-c-k-c0x00ffffff-no-rj",
        "https://lh3.googleusercontent.com/a/ACg8ocKabc=s96-c",
    ] {
        assert_eq!(
            shields.check_request(url, "https://www.youtube.com/", "image"),
            BlockDecision::Allow,
            "{url}"
        );
    }
    assert_eq!(
        // A Peter Lowe host still blocks (t.co itself is lifted by uBO unbreak's `||t.co^$badfilter`).
        shields.check_request(
            "https://ads.1-1ads.com/x.js",
            "https://example.com/",
            "script"
        ),
        BlockDecision::Block
    );
    // No procedural selector reaches the page CSS.
    let css = shields.page_cosmetics("https://www.youtube.com/").css;
    assert!(!css.contains(":has-text("), "{css}");
}

/// One-shot local HTTP server: answers the first request with `body`.
fn serve_once(body: Vec<u8>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/list.txt", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    url
}

#[test]
fn list_agent_refuses_plain_http() {
    let url = serve_once(b"||ads.example^\n".to_vec());
    let error = fetch_text(&list_agent(), &url, MAX_LIST_BYTES).unwrap_err();
    assert!(!error.is_empty(), "http must be rejected: {error}");
    let library = library::agent();
    assert!(library.get(&url).call().is_err());
}

#[test]
fn list_body_over_the_cap_is_rejected() {
    let plain: ureq::Agent = ureq::Agent::config_builder().build().into();
    let ok = fetch_text(&plain, &serve_once(vec![b'a'; 100]), 100).unwrap();
    assert_eq!(ok.len(), 100);
    let over = fetch_text(&plain, &serve_once(vec![b'a'; 101]), 100);
    assert!(over.is_err(), "101 bytes over a 100 byte cap");
}

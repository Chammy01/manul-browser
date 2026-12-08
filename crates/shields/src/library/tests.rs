use super::*;
use crate::build_engine;

/// Mini library in uBO's layout: both registration styles, a helper, a class,
/// a trusted scriptlet and an ISOLATED one.
const SCRIPTLETS: &str = r#"
import { registerScriptlet } from './base.js';

/******************************************************************************/

export function safeSelf() {
    return { log: console.log.bind(console) };
}
registerScriptlet(safeSelf, {
    name: 'safe-self.fn',
});

/******************************************************************************/

function jsonPrune(rawPrunePaths = '') {
    const safe = safeSelf();
    const original = JSON.parse;
    JSON.parse = function(...args) {
        const result = original.apply(this, args);
        for ( const path of String(rawPrunePaths).split(' ') ) {
            if ( path === '' ) { continue; }
            delete result?.[path];
        }
        return result;
    };
    safe.log('pruning');
}
registerScriptlet(jsonPrune, {
    name: 'json-prune.js',
    aliases: [
        'json-prune',
    ],
    dependencies: [
        safeSelf,
    ],
});

/******************************************************************************/

function trustedEval(code = '') {
    (0, eval)(code);
}
registerScriptlet(trustedEval, {
    name: 'trusted-eval.js',
    requiresTrust: true,
    dependencies: [
        'safe-self.fn',
    ],
});

/******************************************************************************/

function isolatedOnly() {
    chrome.runtime.sendMessage('x');
}
registerScriptlet(isolatedOnly, {
    name: 'isolated-only.js',
    world: 'ISOLATED',
});

/******************************************************************************/

class Matcher {
    test(text) { return text.length !== 0; }
}
registerScriptlet(Matcher, {
    name: 'matcher.fn',
});

function usesClass(value = '') {
    return new Matcher().test(value);
}
registerScriptlet(usesClass, {
    name: 'uses-class.js',
    dependencies: [
        Matcher,
    ],
});

builtinScriptlets.push({
    name: 'noop.js',
    fn: noopFn,
});

function noopFn() {
}
"#;

fn mini() -> Vec<Resource> {
    convert(&[("scriptlets.js".to_owned(), SCRIPTLETS.to_owned())])
        .unwrap_or_else(|error| panic!("{error:?}"))
}

fn find<'a>(resources: &'a [Resource], name: &str) -> &'a Resource {
    resources
        .iter()
        .find(|resource| resource.name == name)
        .unwrap_or_else(|| panic!("missing resource {name}"))
}

fn decoded(resource: &Resource) -> String {
    String::from_utf8(STANDARD.decode(&resource.content).unwrap()).unwrap()
}

#[test]
fn converts_both_registration_styles() {
    let resources = mini();
    let prune = find(&resources, "json-prune.js");
    assert_eq!(prune.aliases, ["json-prune"]);
    assert_eq!(prune.dependencies, ["safe-self.fn"]);
    assert!(decoded(prune).starts_with("function jsonPrune("));
    assert!(decoded(prune).ends_with('}'));
    assert!(matches!(
        prune.kind,
        ResourceType::Mime(MimeType::ApplicationJavascript)
    ));
    // The `fn: ident` style and `.fn` helpers.
    assert!(decoded(find(&resources, "noop.js")).starts_with("function noopFn("));
    assert!(matches!(
        find(&resources, "safe-self.fn").kind,
        ResourceType::Mime(MimeType::FnJavascript)
    ));
}

#[test]
fn skips_isolated_world_scriptlets() {
    assert!(
        !mini()
            .iter()
            .any(|resource| resource.name == "isolated-only.js")
    );
}

#[test]
fn keeps_the_trust_requirement() {
    let resources = mini();
    assert_ne!(find(&resources, "trusted-eval.js").permission.to_bits(), 0);
    assert_eq!(find(&resources, "json-prune.js").permission.to_bits(), 0);
}

#[test]
fn conversion_fails_loudly_instead_of_guessing() {
    let missing = "registerScriptlet(nowhere, {\n    name: 'x.js',\n});\n";
    assert!(convert(&[("a.js".to_owned(), missing.to_owned())]).is_err());
    assert!(convert(&[("a.js".to_owned(), "const nothing = 1;\n".to_owned())]).is_err());
    let depends_on_isolated = "function a() {\n}\nregisterScriptlet(a, {\n    name: 'a.js',\n    dependencies: [ 'gone.fn' ],\n});\n";
    assert!(convert(&[("a.js".to_owned(), depends_on_isolated.to_owned())]).is_err());
}

#[test]
fn pinned_hash_mismatch_is_rejected() {
    let good = hex(&Sha256::digest(b"abc"));
    assert!(verify("f.js", b"abc", &good).is_ok());
    let error = verify("f.js", b"abd", &good).unwrap_err();
    assert!(error.0.contains("SHA-256 mismatch"), "{error:?}");
}

#[test]
fn every_pinned_file_has_a_sha256() {
    assert!(!FILES.is_empty());
    for (name, hash) in FILES {
        assert!(name.ends_with(".js"), "{name}");
        assert_eq!(hash.len(), 64, "{name}");
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
    }
}

fn config(dir: &tempfile::TempDir) -> ShieldsConfig {
    ShieldsConfig {
        data_dir: dir.path().to_owned(),
    }
}

#[test]
fn cache_round_trip_and_retry_throttle() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    assert!(load(&config).is_none());
    assert!(fetch_due(&config));
    note_failure(&config);
    assert!(
        !fetch_due(&config),
        "a recent failure must throttle retries"
    );
    let resources = mini();
    save(&config, &resources).unwrap();
    let loaded = load(&config).unwrap();
    assert_eq!(loaded.len(), resources.len());
    assert_eq!(find(&loaded, "json-prune.js").aliases, ["json-prune"]);
    assert!(!fetch_due(&config));
    // A cache written for another pin is ignored.
    fs::write(
        cache_path(&config),
        br#"{"id":"some-other-pin","resources":[]}"#,
    )
    .unwrap();
    assert!(load(&config).is_none());
    fs::write(cache_path(&config), b"not json").unwrap();
    assert!(load(&config).is_none());
}

const YOUTUBE_RULES: &str = "\
www.youtube.com##+js(json-prune, playerResponse.adPlacements)
youtube.com,youtubekids.com##+js(trusted-eval, window.evil=1)
";

fn engine_with(resources: Vec<Resource>) -> adblock::Engine {
    let mut engine = build_engine(YOUTUBE_RULES);
    engine.use_resources(resources);
    engine
}

#[test]
fn youtube_rules_yield_a_script_only_with_the_library() {
    let without = build_engine(YOUTUBE_RULES);
    assert!(
        without
            .url_cosmetic_resources("https://www.youtube.com/watch?v=x")
            .injected_script
            .is_empty(),
        "no resources means no script (the v0.1.1 behaviour)"
    );
    let engine = engine_with(mini());
    let script = engine
        .url_cosmetic_resources("https://www.youtube.com/watch?v=x")
        .injected_script;
    assert!(script.contains("jsonPrune"), "{script}");
    assert!(script.contains("playerResponse.adPlacements"), "{script}");
    assert!(
        script.contains("function safeSelf"),
        "dependency included: {script}"
    );
}

#[test]
fn trusted_scriptlets_are_never_injected() {
    let engine = engine_with(mini());
    for url in ["https://www.youtube.com/", "https://youtubekids.com/"] {
        let script = engine.url_cosmetic_resources(url).injected_script;
        assert!(!script.contains("trustedEval"), "{url}: {script}");
        assert!(!script.contains("window.evil"), "{url}: {script}");
    }
}

#[test]
fn unrelated_sites_get_no_script() {
    let engine = engine_with(mini());
    for url in [
        "https://example.com/",
        "https://notyoutube.com/",
        "https://youtube.com.evil.example/",
    ] {
        assert!(
            engine
                .url_cosmetic_resources(url)
                .injected_script
                .is_empty(),
            "{url}"
        );
    }
}

const TRUSTED_RULES: &str = "trusted.example##+js(trusted-eval, window.fromTrusted=1)\n";
const UNTRUSTED_RULES: &str = "\
untrusted.example##+js(trusted-eval, window.fromUntrusted=1)
untrusted.example##+js(json-prune, ads)
";

fn trust_shields(dir: &tempfile::TempDir) -> crate::Shields {
    let config = config(dir);
    save(&config, &mini()).unwrap();
    let mut shields = crate::Shields::new(config.clone());
    let update = crate::ListUpdate::prepare(
        &config,
        &[(TRUSTED_RULES, true), (UNTRUSTED_RULES, false)],
        Vec::new(),
        std::time::SystemTime::now(),
        None,
    );
    // Through serialize/deserialize, as a real list update goes.
    shields.install_update(update).unwrap();
    shields
}

fn script(shields: &crate::Shields, url: &str) -> String {
    shields.page_cosmetics(url).script.unwrap_or_default()
}

#[test]
fn trusted_scriptlets_run_only_from_trusted_lists() {
    let dir = tempfile::tempdir().unwrap();
    let shields = trust_shields(&dir);
    assert!(shields.trusted_scriptlets(), "on by default");
    let trusted = script(&shields, "https://trusted.example/");
    assert!(trusted.contains("window.fromTrusted=1"), "{trusted}");
    let untrusted = script(&shields, "https://untrusted.example/");
    assert!(!untrusted.contains("fromUntrusted"), "{untrusted}");
    // The untrusted list's ordinary scriptlets still run.
    assert!(untrusted.contains("jsonPrune"), "{untrusted}");
}

#[test]
fn strict_mode_withholds_trusted_scriptlets() {
    let dir = tempfile::tempdir().unwrap();
    let mut shields = trust_shields(&dir);
    shields.set_trusted_scriptlets(false);
    assert!(!script(&shields, "https://trusted.example/").contains("fromTrusted"));
    assert!(script(&shields, "https://untrusted.example/").contains("jsonPrune"));
    shields.set_trusted_scriptlets(true);
    assert!(script(&shields, "https://trusted.example/").contains("fromTrusted"));
}

#[test]
fn only_first_party_ubo_lists_are_trusted() {
    let trusted: Vec<&str> = crate::DEFAULT_LISTS
        .iter()
        .filter(|list| list.trusted)
        .map(|list| list.name)
        .collect();
    assert_eq!(
        trusted,
        ["uBlock Origin filters", "uBlock Origin quick fixes"]
    );
    for list in crate::DEFAULT_LISTS.iter().filter(|list| list.trusted) {
        assert!(
            list.url
                .starts_with("https://ublockorigin.github.io/uAssetsCDN/filters/"),
            "{}",
            list.url
        );
    }
}

#[test]
fn status_reports_missing_failed_and_ready() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    assert_eq!(status(&config), LibraryStatus::Missing);
    note_failure(&config);
    assert_eq!(status(&config), LibraryStatus::Failed);
    save(&config, &mini()).unwrap();
    assert_eq!(status(&config), LibraryStatus::Ready);
}

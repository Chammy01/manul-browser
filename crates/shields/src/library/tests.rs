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

fn mini_sources() -> Vec<(String, String)> {
    vec![("scriptlets.js".to_owned(), SCRIPTLETS.to_owned())]
}

/// Pin the mini library for this test thread and return its sources.
fn pin_mini() -> Vec<(String, String)> {
    let sources = mini_sources();
    let pins = sources
        .iter()
        .map(|(name, text)| (name.clone(), hex(&Sha256::digest(text.as_bytes()))))
        .collect();
    PIN_OVERRIDE.with(|cell| *cell.borrow_mut() = Some(pins));
    sources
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
    assert!(load(&config, &never_verify()).is_none());
    assert!(fetch_due(&config, &never_verify()));
    note_failure(&config);
    assert!(
        !fetch_due(&config, &never_verify()),
        "a recent failure must throttle retries"
    );
    let resources = mini();
    save(&config, &pin_mini()).unwrap();
    let loaded = load(&config, &never_verify()).unwrap();
    assert_eq!(loaded.len(), resources.len());
    assert_eq!(find(&loaded, "json-prune.js").aliases, ["json-prune"]);
    assert!(!fetch_due(&config, &never_verify()));
    // A cache written for another pin is ignored.
    fs::write(
        cache_path(&config),
        br#"{"id":"some-other-pin","sources":[]}"#,
    )
    .unwrap();
    assert!(load(&config, &never_verify()).is_none());
    fs::write(cache_path(&config), b"not json").unwrap();
    assert!(load(&config, &never_verify()).is_none());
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
    save(&config, &pin_mini()).unwrap();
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

fn youtube_shields(dir: &tempfile::TempDir) -> crate::Shields {
    let config = config(dir);
    save(&config, &pin_mini()).unwrap();
    let mut shields = crate::Shields::new(config.clone());
    let update = crate::ListUpdate::prepare(
        &config,
        &[(YOUTUBE_RULES, false)],
        Vec::new(),
        std::time::SystemTime::now(),
        None,
    );
    shields.install_update(update).unwrap();
    shields
}

#[test]
fn youtube_nocookie_direct_visits_get_youtube_scriptlets() {
    let dir = tempfile::tempdir().unwrap();
    let shields = youtube_shields(&dir);
    for url in [
        "https://www.youtube-nocookie.com/watch?v=x",
        "https://youtube-nocookie.com/watch?v=x",
        "https://WWW.YouTube-NoCookie.com/embed/abc",
    ] {
        let text = script(&shields, url);
        assert!(text.contains("jsonPrune"), "{url}: {text}");
        assert!(
            text.contains("playerResponse.adPlacements"),
            "{url}: {text}"
        );
    }
    // Lookalikes and other hosts are not aliased.
    for url in [
        "https://www.youtube-nocookie.com.evil.example/",
        "https://notyoutube-nocookie.com/",
        "https://youtube-nocookie.com.evil.example/watch",
        "https://example.com/",
    ] {
        assert_eq!(script(&shields, url), "", "{url}");
    }
    assert_eq!(
        crate::youtube_alias_url("https://youtube-nocookie.com/embed/x?a=1#t"),
        Some("https://www.youtube.com/embed/x?a=1#t".into())
    );
    assert_eq!(crate::youtube_alias_url("https://example.com/"), None);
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
fn cached_sources_must_match_their_pins() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let sources = pin_mini();
    save(&config, &sources).unwrap();
    // Untouched cache loads, and equals a direct conversion of the sources.
    let loaded = load(&config, &never_verify()).unwrap();
    let direct = convert(&sources).unwrap();
    assert_eq!(loaded.len(), direct.len());
    for (a, b) in loaded.iter().zip(&direct) {
        assert_eq!((&a.name, &a.content), (&b.name, &b.content));
    }
    // One changed byte in a cached source: treated as missing.
    let mut tampered = sources.clone();
    tampered[0].1.push(' ');
    save(&config, &tampered).unwrap();
    assert!(
        load(&config, &never_verify()).is_none(),
        "tampered source must not load"
    );
    assert_eq!(status(&config, &never_verify()), LibraryStatus::Missing);
    assert!(fetch_due(&config, &never_verify()));
    // A pinned file missing from the cache: also missing.
    save(&config, &[]).unwrap();
    assert!(load(&config, &never_verify()).is_none());
}

#[test]
fn real_pins_reject_a_foreign_cache() {
    // No override: the compiled-in FILES pins apply. A cache holding other
    // text under the right names cannot load.
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let forged: Vec<(String, String)> = FILES
        .iter()
        .map(|(name, _)| ((*name).to_owned(), "// forged".to_owned()))
        .collect();
    save(&config, &forged).unwrap();
    assert!(load(&config, &never_verify()).is_none());
}

#[test]
fn status_reports_missing_failed_and_ready() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    assert_eq!(status(&config, &never_verify()), LibraryStatus::Missing);
    note_failure(&config);
    assert_eq!(status(&config, &never_verify()), LibraryStatus::Failed);
    save(&config, &pin_mini()).unwrap();
    assert_eq!(status(&config, &never_verify()), LibraryStatus::Ready);
}

// ------------------------------------------------------------- signed manifest

use ed25519_dalek::{Signer, SigningKey};

const TEST_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn manifest_for(sequence: u64, sources: &[(String, String)]) -> manifest::Manifest {
    let files = sources
        .iter()
        .map(|(path, text)| manifest::ManifestFile {
            path: path.clone(),
            sha256: hex(&Sha256::digest(text.as_bytes())),
        })
        .collect();
    manifest::Manifest::build(
        sequence,
        "1.78.0",
        TEST_COMMIT,
        "2026-01-01T00:00:00Z",
        files,
    )
}

/// Throwaway signing key, its public key, and a detached signature line.
fn test_sign(seed: u8, domain: &[u8], message: &[u8]) -> (SigningKey, String, Vec<u8>) {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let public = STANDARD.encode(key.verifying_key().to_bytes());
    let mut signed = domain.to_vec();
    signed.extend_from_slice(message);
    let sig = format!(
        "{}{}\n",
        manifest::SIG_PREFIX,
        STANDARD.encode(key.sign(&signed).to_bytes())
    )
    .into_bytes();
    (key, public, sig)
}

fn test_verifier(public: &str) -> ManifestVerifier {
    let public = public.to_owned();
    Arc::new(move |message, sig| {
        verify_detached(
            manifest::MANIFEST_SIG_DOMAIN,
            message,
            sig,
            &[public.as_str()],
        )
    })
}

#[test]
fn manifest_round_trips_through_bytes() {
    let manifest = manifest_for(3, &mini_sources());
    assert_eq!(
        manifest::Manifest::parse(&manifest.to_bytes()).unwrap(),
        manifest
    );
}

#[test]
fn manifest_validation_rejects_bad_inputs() {
    let good = manifest_for(1, &mini_sources());
    let mut cases: Vec<manifest::Manifest> = Vec::new();
    let mut case = |mutate: &dyn Fn(&mut manifest::Manifest)| {
        let mut manifest = good.clone();
        mutate(&mut manifest);
        cases.push(manifest);
    };
    case(&|m| m.schema = 2);
    case(&|m| m.sequence = 0);
    case(&|m| m.commit = "abc".into());
    case(&|m| m.commit = "A".repeat(40));
    case(&|m| m.commit = "g".repeat(40));
    case(&|m| m.ubo_version = "1.78/../x".into());
    case(&|m| m.ubo_version = String::new());
    case(&|m| m.created = "2026\tbad".into());
    case(&|m| m.files = Vec::new());
    case(&|m| {
        m.files = (0..65)
            .map(|i| manifest::ManifestFile {
                path: format!("f{i}.js"),
                sha256: "a".repeat(64),
            })
            .collect();
    });
    case(&|m| m.files.push(m.files[0].clone()));
    case(&|m| m.files[0].path = "../evil.js".into());
    case(&|m| m.files[0].path = "a/../../evil.js".into());
    case(&|m| m.files[0].path = "/abs.js".into());
    case(&|m| m.files[0].path = "a//b.js".into());
    case(&|m| m.files[0].path = "a\\b.js".into());
    case(&|m| m.files[0].path = "./a.js".into());
    case(&|m| m.files[0].path = "a.txt".into());
    case(&|m| m.files[0].sha256 = "a".repeat(63));
    case(&|m| m.files[0].sha256 = "A".repeat(64));
    case(&|m| m.files[0].sha256 = "g".repeat(64));
    for (index, manifest) in cases.iter().enumerate() {
        assert!(manifest.validate().is_err(), "case {index}: {manifest:?}");
        assert!(
            manifest::Manifest::parse(&manifest.to_bytes()).is_err(),
            "parse case {index}"
        );
    }
    // Oversize body and unknown fields are refused at parse.
    assert!(manifest::Manifest::parse(&vec![b' '; 70 * 1024]).is_err());
    assert!(manifest::Manifest::parse(br#"{"schema":1,"sequence":1,"ubo_version":"1.78.0","commit":"0123456789abcdef0123456789abcdef01234567","created":"2026-01-01T00:00:00Z","files":[{"path":"a.js","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],"extra":1}"#).is_err());
}

#[test]
fn manifest_signature_accepts_and_rejects() {
    let manifest = manifest_for(1, &mini_sources());
    let bytes = manifest.to_bytes();
    let (_, public, sig) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes);
    let verifier = test_verifier(&public);
    assert!(verifier(&bytes, &sig));
    // Wrong key, tampered manifest, tampered signature.
    let (_, other_public, _) = test_sign(2, manifest::MANIFEST_SIG_DOMAIN, &bytes);
    assert!(!test_verifier(&other_public)(&bytes, &sig));
    let mut tampered = bytes.clone();
    tampered[20] ^= 1;
    assert!(!verifier(&tampered, &sig));
    let mut bad_sig = sig.clone();
    bad_sig[30] ^= 1;
    assert!(!verifier(&bytes, &bad_sig));
    assert!(!verifier(&bytes, b""));
    assert!(!verifier(&bytes, b"garbage"));
    // A signature made for the updater's sums domain must not verify here.
    let (_, _, sums_sig) = test_sign(1, b"manul-release-sums-v1\n", &bytes);
    assert!(!verifier(&bytes, &sums_sig));
    // Throwaway-key sign/verify round trip through the shared routine.
    assert!(verify_detached(
        manifest::MANIFEST_SIG_DOMAIN,
        &bytes,
        &sig,
        &[&public]
    ));
}

#[test]
fn manifest_sequence_and_floor_rules() {
    assert_eq!(manifest::MIN_MANIFEST_SEQUENCE, 1);
    assert!(manifest::sequence_acceptable(1, 0));
    assert!(
        !manifest::sequence_acceptable(1, 1),
        "replay of the active one"
    );
    assert!(!manifest::sequence_acceptable(0, 0), "below the floor");
    assert!(manifest::sequence_acceptable(9, 3));
    assert!(!manifest::sequence_acceptable(3, 9), "rollback");
}

#[test]
fn manifest_url_allowlist_is_https_only() {
    assert!(manifest::https_url_on_hosts(
        manifest::MANIFEST_URL,
        manifest::MANIFEST_HOSTS
    ));
    assert!(manifest::https_url_on_hosts(
        manifest::MANIFEST_SIG_URL,
        manifest::MANIFEST_HOSTS
    ));
    let url = manifest::file_url(TEST_COMMIT, "resources/set-constant.js").unwrap();
    assert!(manifest::https_url_on_hosts(&url, manifest::SOURCE_HOSTS));
    for bad in [
        "http://github.com/x",
        "https://evil.example/x",
        "https://github.com@evil.example/x",
        "https://github.com:8443/x",
        "https://raw.githubusercontent.com.evil.example/x",
        "not a url",
    ] {
        assert!(
            !manifest::https_url_on_hosts(bad, manifest::MANIFEST_HOSTS),
            "{bad}"
        );
        assert!(
            !manifest::https_url_on_hosts(bad, manifest::SOURCE_HOSTS),
            "{bad}"
        );
    }
    assert!(manifest::file_url("../etc", "a.js").is_err());
    assert!(manifest::file_url(TEST_COMMIT, "../a.js").is_err());
}

#[test]
fn refresh_schedule_weekly_with_daily_failure_backoff() {
    use std::time::SystemTime;
    let day = Duration::from_secs(24 * 60 * 60);
    let now = SystemTime::UNIX_EPOCH + day * 100;
    let at = |days: u32| now - day * days;
    assert!(refresh_due_at(now, None, None));
    assert!(!refresh_due_at(now, Some(at(6)), None), "checked this week");
    assert!(refresh_due_at(now, Some(at(8)), None), "a week has passed");
    assert!(
        !refresh_due_at(now, Some(at(30)), Some(at(0))),
        "failed just now: 24 h backoff"
    );
    assert!(
        refresh_due_at(now, Some(at(30)), Some(at(2))),
        "backoff over"
    );
    assert!(
        !refresh_due_at(now, Some(now + day), None),
        "future marker counts as recent"
    );
}

/// Fake network for refresh tests: serves manifest/sig/sources by URL.
fn fake_fetch(
    manifest_bytes: Vec<u8>,
    sig_bytes: Vec<u8>,
    sources: Vec<(String, String)>,
) -> impl Fn(&str, u64, &[&str]) -> Result<Vec<u8>> {
    move |url, _cap, _hosts| {
        if url == manifest::MANIFEST_URL {
            return Ok(manifest_bytes.clone());
        }
        if url == manifest::MANIFEST_SIG_URL {
            return Ok(sig_bytes.clone());
        }
        for (path, text) in &sources {
            if url == manifest::file_url(TEST_COMMIT, path).unwrap() {
                return Ok(text.clone().into_bytes());
            }
        }
        Err(ShieldsError(format!("no fixture for {url}")))
    }
}

#[test]
fn refresh_installs_then_prev_fallback_on_tamper() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let sources1 = mini_sources();
    let manifest1 = manifest_for(1, &sources1);
    let bytes1 = manifest1.to_bytes();
    let (_, public, sig1) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes1);
    let verifier = test_verifier(&public);

    let fetch = fake_fetch(bytes1.clone(), sig1.clone(), sources1.clone());
    let resources = refresh_with(&config, &verifier, &fetch).unwrap().unwrap();
    assert_eq!(resources.len(), mini().len());
    assert_eq!(active_sequence(&config, &verifier), 1);
    assert!(version_label(&config, &verifier).contains("sequence 1"));
    assert!(config.data_dir.join(REFRESH_MARKER).exists());
    assert!(!refresh_due(&config), "just refreshed: not due again");

    // A second, newer manifest replaces seq 1 and keeps it as `.prev`.
    let mut sources2 = mini_sources();
    sources2[0].1.push_str("\n// v2\n");
    let bytes2 = manifest_for(2, &sources2).to_bytes();
    let (_, _, sig2) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes2);
    let fetch = fake_fetch(bytes2, sig2, sources2);
    refresh_with(&config, &verifier, &fetch).unwrap().unwrap();
    assert_eq!(active_sequence(&config, &verifier), 2);
    assert!(cache_prev_path(&config).exists());

    // Tamper with the active cache's stored signature: load falls back to
    // `.prev` (sequence 1); with the wrong verifier it falls back likewise.
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(cache_path(&config)).unwrap()).unwrap();
    value["sig"] = serde_json::Value::String("manul-sig-v1 AAAA\n".into());
    fs::write(cache_path(&config), serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(active_sequence(&config, &verifier), 1);
    assert_eq!(load(&config, &verifier).unwrap().len(), mini().len());
}

#[test]
fn refreshed_install_preserves_pinned_prev() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    save(&config, &pin_mini()).unwrap();
    let sources = mini_sources();
    let bytes = manifest_for(1, &sources).to_bytes();
    let (_, public, sig) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes);
    let verifier = test_verifier(&public);
    install_refreshed(&config, &sources, &bytes, &sig).unwrap();
    assert_eq!(active_sequence(&config, &verifier), 1);
    // Corrupt the active cache: the pinned `.prev` loads even with no verifier.
    fs::write(cache_path(&config), b"garbage").unwrap();
    let loaded = load(&config, &never_verify()).unwrap();
    assert_eq!(loaded.len(), mini().len());
    assert!(version_label(&config, &never_verify()).contains(UBO_VERSION));
}

#[test]
fn refresh_failures_roll_back_and_back_off() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let sources1 = mini_sources();
    let bytes1 = manifest_for(1, &sources1).to_bytes();
    let (_, public, sig1) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes1);
    let verifier = test_verifier(&public);
    install_refreshed(&config, &sources1, &bytes1, &sig1).unwrap();
    let before = fs::read(cache_path(&config)).unwrap();

    // Hash mismatch in a downloaded file.
    let mut sources2 = mini_sources();
    sources2[0].1.push_str("\n// v2\n");
    let bytes2 = manifest_for(2, &sources2).to_bytes();
    let (_, _, sig2) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes2);
    let mut wrong = sources2.clone();
    wrong[0].1.push_str("// tampered after hashing\n");
    assert!(
        refresh_with(
            &config,
            &verifier,
            &fake_fetch(bytes2.clone(), sig2.clone(), wrong)
        )
        .is_err()
    );
    assert_eq!(fs::read(cache_path(&config)).unwrap(), before);
    assert_eq!(active_sequence(&config, &verifier), 1);
    assert!(!refresh_due(&config), "failure marker backs off 24 h");

    // Conversion failure (valid hashes, unconvertible sources).
    let _ = fs::remove_file(config.data_dir.join(FAILURE_MARKER));
    let garbage = vec![("scriptlets.js".to_owned(), "const x = 1;\n".to_owned())];
    let bytes3 = manifest_for(2, &garbage).to_bytes();
    let (_, _, sig3) = test_sign(1, manifest::MANIFEST_SIG_DOMAIN, &bytes3);
    assert!(refresh_with(&config, &verifier, &fake_fetch(bytes3, sig3, garbage)).is_err());
    assert_eq!(fs::read(cache_path(&config)).unwrap(), before);
    assert_eq!(active_sequence(&config, &verifier), 1);

    // Bad signature: rejected before anything is parsed or downloaded.
    let _ = fs::remove_file(config.data_dir.join(FAILURE_MARKER));
    let (_, _, sig_forged) = test_sign(9, manifest::MANIFEST_SIG_DOMAIN, &bytes2);
    assert!(
        refresh_with(
            &config,
            &verifier,
            &fake_fetch(bytes2.clone(), sig_forged, sources2.clone())
        )
        .is_err()
    );
    assert_eq!(fs::read(cache_path(&config)).unwrap(), before);

    // Not newer than the active library: Ok, current resources, no swap.
    let _ = fs::remove_file(config.data_dir.join(FAILURE_MARKER));
    let resources = refresh_with(
        &config,
        &verifier,
        &fake_fetch(bytes1.clone(), sig1, sources1),
    )
    .unwrap()
    .unwrap();
    assert_eq!(resources.len(), mini().len());
    assert_eq!(active_sequence(&config, &verifier), 1);
    assert_eq!(fs::read(cache_path(&config)).unwrap(), before);
}

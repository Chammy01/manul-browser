//! Weak/reused password audit (C3): local only, no network lookups.
//!
//! Weak rules: shorter than 8 characters; in the embedded common-password
//! list (case-insensitive); all one repeated character; a run of 4+
//! ascending/descending characters; estimated entropy below
//! [`MIN_ENTROPY_BITS`] bits (length × log2 of the character-class pool
//! actually present); equal to the username; or equal to a host label of the
//! site. Reuse is grouped by HMAC-SHA256 under a random per-run key, so the
//! grouping map never holds plaintext, and the report handed to the page
//! carries only ids and flags. Every decrypted buffer is owned by the caller
//! and dropped (zeroized) when the audit finishes.

use std::collections::{HashMap, HashSet};

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Estimated-entropy floor: below this many bits a password counts as weak.
/// 40 bits is roughly an 8-character lowercase password (37.6 bits) failing
/// while a 9-character one (42.3 bits) passes on entropy alone.
pub(super) const MIN_ENTROPY_BITS: f64 = 40.0;
pub(super) const MIN_LENGTH: usize = 8;

/// One saved login to audit. `password` borrows the caller's zeroizing
/// buffer; nothing here owns or copies plaintext into the report.
pub(super) struct Entry<'a> {
    pub id: i64,
    pub origin: &'a str,
    pub username: &'a str,
    pub password: &'a str,
}

/// Per-entry result: flags only, never the password itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EntryAudit {
    pub id: i64,
    pub weak: bool,
    /// Number of distinct sites (origins) sharing this password, when it is
    /// reused across at least two different origins; otherwise 0.
    pub reused_count: usize,
}

/// The whole audit result: per-entry flags plus summary counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuditReport {
    pub entries: Vec<EntryAudit>,
    /// Entries flagged weak.
    pub weak_count: usize,
    /// Entries flagged reused.
    pub reused_count: usize,
}

impl AuditReport {
    pub(super) fn flag(&self, id: i64) -> Option<(bool, usize)> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| (entry.weak, entry.reused_count))
    }
}

/// HMAC-SHA256 built by hand over the existing `sha2` crate (RFC 2104).
/// The `hmac` crate is in the lockfile transitively but is not an app
/// dependency, and this task adds none.
pub(super) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key_block = Zeroizing::new([0u8; BLOCK]);
    if key.len() > BLOCK {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    for byte in key_block.iter() {
        inner.update([byte ^ 0x36]);
    }
    inner.update(message);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    for byte in key_block.iter() {
        outer.update([byte ^ 0x5c]);
    }
    outer.update(inner_hash);
    outer.finalize().into()
}

fn pool_size(password: &str) -> f64 {
    // Pool sizes for the classes actually present: lower 26, upper 26,
    // digits 10, ASCII symbols 32, anything else (non-ASCII) 100.
    let (mut lower, mut upper, mut digits, mut symbols, mut other) =
        (false, false, false, false, false);
    for ch in password.chars() {
        match ch {
            'a'..='z' => lower = true,
            'A'..='Z' => upper = true,
            '0'..='9' => digits = true,
            _ if ch.is_ascii() => symbols = true,
            _ => other = true,
        }
    }
    26.0 * f64::from(lower)
        + 26.0 * f64::from(upper)
        + 10.0 * f64::from(digits)
        + 32.0 * f64::from(symbols)
        + 100.0 * f64::from(other)
}

pub(super) fn estimated_entropy_bits(password: &str) -> f64 {
    let pool = pool_size(password);
    if pool <= 1.0 {
        return 0.0;
    }
    password.chars().count() as f64 * pool.log2()
}

/// Any run of 4+ characters stepping by exactly +1 or -1 (code points).
fn has_sequence_run(password: &str) -> bool {
    let chars: Vec<char> = password.chars().collect();
    if chars.len() < 4 {
        return false;
    }
    let mut run = 1i32;
    let mut direction = 0i32;
    for pair in chars.windows(2) {
        let step = pair[1] as i32 - pair[0] as i32;
        if step == direction && (step == 1 || step == -1) {
            run += 1;
            if run >= 4 {
                return true;
            }
        } else if step == 1 || step == -1 {
            direction = step;
            run = 2;
        } else {
            direction = 0;
            run = 1;
        }
    }
    false
}

fn host_labels(origin: &str) -> Vec<String> {
    let authority = origin
        .split("://")
        .nth(1)
        .unwrap_or(origin)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .split(':')
        .next()
        .unwrap_or("")
        .trim_matches(['[', ']']);
    host.split('.')
        .filter(|label| !label.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Whether `password` is weak for this login (see module docs for the rules).
pub(super) fn is_weak(password: &str, username: &str, origin: &str) -> bool {
    let length = password.chars().count();
    if length < MIN_LENGTH {
        return true;
    }
    if COMMON_PASSWORDS
        .binary_search(&password.to_ascii_lowercase().as_str())
        .is_ok()
    {
        return true;
    }
    if password
        .chars()
        .all(|ch| ch == password.chars().next().unwrap())
    {
        return true;
    }
    if has_sequence_run(password) {
        return true;
    }
    if estimated_entropy_bits(password) < MIN_ENTROPY_BITS {
        return true;
    }
    if !username.is_empty() && password.eq_ignore_ascii_case(username) {
        return true;
    }
    let lowered = password.to_ascii_lowercase();
    if host_labels(origin).iter().any(|label| label == &lowered) {
        return true;
    }
    // The full host and its registrable tail ("example.com" for
    // mail.example.com) are just as guessable as a single label.
    let labels = host_labels(origin);
    if (0..labels.len()).any(|start| labels[start..].join(".") == lowered) {
        return true;
    }
    false
}

/// Audit with an explicit HMAC key (tests); production uses [`run_audit`].
pub(super) fn run_audit_with_key(entries: &[Entry<'_>], key: &[u8]) -> AuditReport {
    // Group by HMAC tag only: the map key is the tag, never the password.
    let mut tag_origins: HashMap<[u8; 32], HashSet<&str>> = HashMap::new();
    let mut tag_of: Vec<[u8; 32]> = Vec::with_capacity(entries.len());
    for entry in entries {
        let tag = hmac_sha256(key, entry.password.as_bytes());
        tag_origins.entry(tag).or_default().insert(entry.origin);
        tag_of.push(tag);
    }
    let mut report = AuditReport {
        entries: Vec::with_capacity(entries.len()),
        weak_count: 0,
        reused_count: 0,
    };
    for (entry, tag) in entries.iter().zip(tag_of) {
        let sites = tag_origins.get(&tag).map_or(0, HashSet::len);
        let reused_count = if sites >= 2 { sites } else { 0 };
        let weak = is_weak(entry.password, entry.username, entry.origin);
        report.weak_count += usize::from(weak);
        report.reused_count += usize::from(reused_count > 0);
        report.entries.push(EntryAudit {
            id: entry.id,
            weak,
            reused_count,
        });
    }
    report
}

/// Audit under a fresh random per-run key from the OS CSPRNG.
pub(super) fn run_audit(entries: &[Entry<'_>]) -> Result<AuditReport, String> {
    let mut key = Zeroizing::new([0u8; 32]);
    getrandom::fill(key.as_mut_slice())
        .map_err(|error| format!("The system random generator failed: {error}"))?;
    Ok(run_audit_with_key(entries, key.as_ref()))
}

/// About 200 common passwords and keyboard patterns, sorted for binary
/// search, all lowercase. Matching is case-insensitive.
pub(super) const COMMON_PASSWORDS: &[&str] = &[
    "!@#$%^&*",
    "000000",
    "00000000",
    "000111",
    "012345",
    "0123456789",
    "100200",
    "102030",
    "111111",
    "1111111",
    "11111111",
    "112233",
    "121212",
    "123000",
    "123321",
    "1234",
    "12345",
    "123456",
    "1234567",
    "12345678",
    "123456789",
    "1234567890",
    "123654",
    "123abc",
    "123qwe",
    "124578",
    "13579",
    "147258",
    "159357",
    "159753",
    "161803",
    "1q2w3e4r",
    "1qaz2wsx",
    "1qazxsw2",
    "254365",
    "258369",
    "271828",
    "314159",
    "321654",
    "4321",
    "456789",
    "654321",
    "741852",
    "7777777",
    "789456",
    "87654321",
    "963852",
    "98765",
    "987654321",
    "999999",
    "a123456",
    "aa123456",
    "abc123",
    "abcd1234",
    "abcdef",
    "abcdefg",
    "admin",
    "admin123",
    "andrew",
    "asdf",
    "asdf123",
    "asdfgh",
    "asdfghjkl",
    "austin",
    "autumn",
    "balloon",
    "banana",
    "baseball",
    "basketball",
    "batman",
    "bingo",
    "buster",
    "charlie",
    "cheese",
    "chicken",
    "chocolate",
    "cisco",
    "computer",
    "cookie",
    "copper",
    "dallas",
    "daniel",
    "default",
    "dennis",
    "diamond",
    "dolphin",
    "dragon",
    "edcrfv",
    "flower",
    "football",
    "football1",
    "freedom",
    "fuckyou",
    "george",
    "god",
    "god123",
    "golden",
    "golfer",
    "guest",
    "guitar",
    "harley",
    "hello",
    "hello123",
    "hockey",
    "hockey1",
    "hunter",
    "hunter2",
    "iloveyou",
    "internet",
    "ironman",
    "jakarta",
    "jasmine",
    "jessica",
    "jordan",
    "joshua",
    "jumper",
    "killer",
    "knight",
    "letmein",
    "liverpool",
    "login",
    "lonely",
    "love",
    "maggie",
    "magical",
    "master",
    "matrix",
    "maverick",
    "merlin",
    "michael",
    "michelle",
    "monkey",
    "mustang",
    "nicole",
    "ninja",
    "oracle",
    "orange",
    "p@ssw0rd",
    "passw0rd",
    "password",
    "password1",
    "password123",
    "pepper",
    "princess",
    "purple",
    "qaz123",
    "qazwsx",
    "qazwsxedc",
    "qwe123",
    "qweasdzxc",
    "qwerty",
    "qwerty123",
    "qwertyuiop",
    "ranger",
    "root",
    "samsung",
    "scooby",
    "secret",
    "shadow",
    "silver",
    "soccer",
    "soccer1",
    "spring",
    "starwars",
    "summer",
    "sunshine",
    "superman",
    "suzuki",
    "taylor",
    "tennis",
    "test",
    "test123",
    "thomas",
    "thunder",
    "tigger",
    "toor",
    "trustno1",
    "tu123456",
    "united",
    "user",
    "viking",
    "violet",
    "water123",
    "welcome",
    "welcome1",
    "whatever",
    "winter",
    "wizard",
    "yamaha",
    "yellow",
    "zxcv123",
    "zxcvbn",
    "zxcvbnm",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn entry<'a>(id: i64, origin: &'a str, username: &'a str, password: &'a str) -> Entry<'a> {
        Entry {
            id,
            origin,
            username,
            password,
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        // Test case 1: key = 20 bytes of 0x0b, data = "Hi There".
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // Test case 2: key = "Jefe".
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: key longer than the block size is hashed first.
        assert_eq!(
            hex(&hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn common_list_is_about_two_hundred_sorted_entries() {
        assert!(
            (180..=220).contains(&COMMON_PASSWORDS.len()),
            "list has {} entries",
            COMMON_PASSWORDS.len()
        );
        assert!(COMMON_PASSWORDS.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn each_weak_rule_fires_and_a_strong_password_passes() {
        let origin = "https://mail.example.com/login";
        // Too short.
        assert!(is_weak("aB3!x", "someone", origin));
        // Common, case-insensitive.
        assert!(is_weak("Password1", "someone", origin));
        assert!(is_weak("QWERTYUIOP", "someone", origin));
        // All one repeated character.
        assert!(is_weak("aaaaaaaa", "someone", origin));
        assert!(is_weak("99999999", "someone", origin));
        // Ascending / descending runs.
        assert!(is_weak("abcdefgh", "someone", origin));
        assert!(is_weak("ZYXW9876", "someone", origin));
        assert!(is_weak("k9!abcdZq2", "someone", origin));
        // Low estimated entropy: 8 lowercase only = 37.6 bits.
        assert!(is_weak("bqzxfvkm", "someone", origin));
        // Equal to the username (case-insensitive).
        assert!(is_weak("Marigold42", "marigold42", origin));
        // Equal to the site's host label, and to the full host.
        assert!(
            is_weak("example9", "someone", origin) == false,
            "label with a digit is not equal"
        );
        assert!(is_weak("ExampleX", "someone", "https://examplex.test"));
        assert!(is_weak("example.com", "someone", origin));
        // Strong: long, mixed classes, no runs, not common.
        assert!(!is_weak("Tr7$kQ9meZ2w!", "someone", origin));
        assert!(!is_weak("correct-horse-battery", "someone", origin));
    }

    #[test]
    fn entropy_estimate_matches_the_documented_threshold() {
        // 8 lowercase: 8 * log2(26) ~= 37.6 < 40.
        assert!(estimated_entropy_bits("bqzxfvkm") < MIN_ENTROPY_BITS);
        // 9 lowercase: ~= 42.3 > 40.
        assert!(estimated_entropy_bits("bqzxfvkmr") >= MIN_ENTROPY_BITS);
        // Mixed classes raise the pool fast.
        assert!(estimated_entropy_bits("bQz9x!km") >= MIN_ENTROPY_BITS);
    }

    #[test]
    fn reuse_groups_across_origins_but_not_within_one() {
        let entries = [
            entry(1, "https://a.test", "u1", "Shared!Pass9"),
            entry(2, "https://b.test", "u2", "Shared!Pass9"),
            entry(3, "https://a.test", "u3", "Shared!Pass9"),
            entry(4, "https://a.test", "u4", "OnlyOnOneSite9!"),
            entry(5, "https://a.test", "u5", "OnlyOnOneSite9!"),
            entry(6, "https://c.test", "u6", "Unique!Pass42x"),
        ];
        let report = run_audit_with_key(&entries, &[7u8; 32]);
        let by_id: HashMap<i64, &EntryAudit> = report.entries.iter().map(|e| (e.id, e)).collect();
        assert_eq!(by_id[&1].reused_count, 2, "two distinct origins");
        assert_eq!(by_id[&2].reused_count, 2);
        assert_eq!(by_id[&3].reused_count, 2);
        assert_eq!(
            by_id[&4].reused_count, 0,
            "same origin only is not cross-site reuse"
        );
        assert_eq!(by_id[&5].reused_count, 0);
        assert_eq!(by_id[&6].reused_count, 0);
        assert_eq!(report.reused_count, 3);
        // A different key still groups the same way (tags differ, groups do not).
        let other = run_audit_with_key(&entries, &[9u8; 32]);
        assert_eq!(other.entries, report.entries.clone());
    }

    #[test]
    fn the_report_holds_no_plaintext() {
        let entries = [
            entry(1, "https://a.test", "u1", "Shared!Pass9"),
            entry(2, "https://b.test", "u2", "Shared!Pass9"),
        ];
        let report = run_audit_with_key(&entries, &[7u8; 32]);
        let rendered = format!("{report:?}");
        assert!(!rendered.contains("Shared!Pass9"), "{rendered}");
        assert!(report.flag(1).is_some());
        assert_eq!(report.flag(99), None);
    }

    #[test]
    fn run_audit_with_random_key_groups_the_same_way() {
        let entries = [
            entry(1, "https://a.test", "u1", "Shared!Pass9"),
            entry(2, "https://b.test", "u2", "Shared!Pass9"),
        ];
        let report = run_audit(&entries).unwrap();
        assert_eq!(report.reused_count, 2);
        assert_eq!(report.entries[0].reused_count, 2);
    }
}

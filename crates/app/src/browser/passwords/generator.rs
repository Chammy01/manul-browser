//! Password generator (C3): pure except for the injected byte source.
//!
//! Each character is picked by rejection sampling (no modulo bias), the
//! result is shuffled with an unbiased Fisher-Yates, and at least one
//! character from every selected class is guaranteed. The production byte
//! source is the OS CSPRNG via `getrandom`; tests feed edge bytes through a
//! fake source. Generated passwords are returned in a `Zeroizing` buffer and
//! are never logged.

use manul_engine::SignupConstraints;
use serde_json::Value;
use zeroize::Zeroizing;

pub(super) const MIN_LENGTH: usize = 8;
pub(super) const MAX_LENGTH: usize = 64;
pub(super) const DEFAULT_LENGTH: usize = 20;

const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const UPPER: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &[u8] = b"0123456789";
const SYMBOLS: &[u8] = b"!@#$%^&*()-_=+[]{}<>?/";
/// Characters easily confused while reading or typing: 0 O 1 l I.
const AMBIGUOUS: &[u8] = b"0O1lI";

/// One byte at a time from a randomness source, so tests can script edges.
pub(super) trait ByteSource {
    fn next_byte(&mut self) -> Result<u8, String>;
}

/// Production source: the OS CSPRNG.
pub(super) struct OsByteSource;

impl ByteSource for OsByteSource {
    fn next_byte(&mut self) -> Result<u8, String> {
        let mut byte = [0u8; 1];
        getrandom::fill(&mut byte)
            .map_err(|error| format!("The system random generator failed: {error}"))?;
        Ok(byte[0])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GeneratorOptions {
    pub length: usize,
    pub lower: bool,
    pub upper: bool,
    pub digits: bool,
    pub symbols: bool,
    pub avoid_ambiguous: bool,
}

impl Default for GeneratorOptions {
    fn default() -> Self {
        Self {
            length: DEFAULT_LENGTH,
            lower: true,
            upper: true,
            digits: true,
            symbols: true,
            avoid_ambiguous: false,
        }
    }
}

impl GeneratorOptions {
    pub(super) fn validate(&self) -> Result<(), String> {
        if !(MIN_LENGTH..=MAX_LENGTH).contains(&self.length) {
            return Err(format!(
                "Choose a length between {MIN_LENGTH} and {MAX_LENGTH} characters."
            ));
        }
        let classes = self.class_sets();
        if classes.is_empty() {
            return Err("Choose at least one character type.".into());
        }
        if self.length < classes.len() {
            return Err("The length is too short for the character types chosen.".into());
        }
        Ok(())
    }

    /// Signup-only validation: the site may demand a length below
    /// [`MIN_LENGTH`] (down to 1). The normal UI generator still enforces
    /// 8..=64 via [`Self::validate`]; this path is reached only through
    /// [`options_for_constraints`] / [`generate_for_signup`].
    pub(super) fn validate_for_signup(&self) -> Result<(), String> {
        if !(1..=MAX_LENGTH).contains(&self.length) {
            return Err("The site's password length is not supported.".into());
        }
        if self.class_sets().is_empty() {
            return Err("Choose at least one character type.".into());
        }
        Ok(())
    }

    /// Pool for the gap fill: the union of the selected classes, minus any
    /// ambiguous characters when asked to avoid them.
    fn class_sets(&self) -> Vec<Vec<u8>> {
        let mut sets = Vec::new();
        let mut add = |pool: &[u8]| {
            let filtered: Vec<u8> = pool
                .iter()
                .copied()
                .filter(|byte| !self.avoid_ambiguous || !AMBIGUOUS.contains(byte))
                .collect();
            if !filtered.is_empty() {
                sets.push(filtered);
            }
        };
        if self.lower {
            add(LOWER);
        }
        if self.upper {
            add(UPPER);
        }
        if self.digits {
            add(DIGITS);
        }
        if self.symbols {
            add(SYMBOLS);
        }
        sets
    }

    /// Parse the `passwords.generate` payload. Missing fields take defaults;
    /// wrong types and out-of-range lengths are rejected, never clamped.
    pub(super) fn from_json(payload: &Value) -> Result<Self, String> {
        let mut options = Self::default();
        if let Some(length) = payload.get("length") {
            options.length = length
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or("Choose a length between 8 and 64 characters.")?;
        }
        let flag = |name: &str, slot: &mut bool| -> Result<(), String> {
            if let Some(value) = payload.get(name) {
                *slot = value
                    .as_bool()
                    .ok_or_else(|| "Invalid generator options.".to_string())?;
            }
            Ok(())
        };
        flag("lower", &mut options.lower)?;
        flag("upper", &mut options.upper)?;
        flag("digits", &mut options.digits)?;
        flag("symbols", &mut options.symbols)?;
        flag("avoidAmbiguous", &mut options.avoid_ambiguous)?;
        options.validate()?;
        Ok(options)
    }
}

/// Length for a signup suggestion: the default clamped into the site's
/// [min, max] window, itself clamped to 1..=64. A contradictory window
/// (min > max) ignores the minimum: the maximum is the hard cap a field
/// would enforce, so exceeding it is worse than falling short of a
/// possibly-wrong minimum.
fn signup_length(constraints: &SignupConstraints) -> usize {
    let capped = |value: Option<u32>| {
        value.map(|value| {
            usize::try_from(value)
                .unwrap_or(usize::MAX)
                .clamp(1, MAX_LENGTH)
        })
    };
    let max_length = capped(constraints.max_length);
    let min_length = capped(constraints.min_length);
    let min_length = match (min_length, max_length) {
        (Some(min), Some(max)) if min > max => None,
        (min, _) => min,
    };
    let mut length = DEFAULT_LENGTH;
    if let Some(min) = min_length {
        length = length.max(min);
    }
    if let Some(max) = max_length {
        length = length.min(max);
    }
    length.clamp(1, MAX_LENGTH)
}

/// Generator options for a site's signup constraints (all character classes).
pub(super) fn options_for_constraints(constraints: &SignupConstraints) -> GeneratorOptions {
    GeneratorOptions {
        length: signup_length(constraints),
        ..GeneratorOptions::default()
    }
}

/// Retry variant after a site rejects the first suggestion: letters and
/// digits only (no symbols), with the same length rules.
pub(super) fn alphanumeric_options_for_constraints(
    constraints: &SignupConstraints,
) -> GeneratorOptions {
    GeneratorOptions {
        length: signup_length(constraints),
        symbols: false,
        ..GeneratorOptions::default()
    }
}

fn unbiased_index<R: ByteSource>(source: &mut R, bound: usize) -> Result<usize, String> {
    if bound == 0 {
        return Err("The generator has no characters to choose from.".into());
    }
    // Largest multiple of `bound` that fits in a byte: bytes at or above this
    // limit are rejected, so `byte % bound` is exactly uniform.
    let limit = 256 - (256 % bound);
    loop {
        let byte = source.next_byte()?;
        if (usize::from(byte)) < limit {
            return Ok(usize::from(byte) % bound);
        }
    }
}

fn pick<R: ByteSource>(source: &mut R, pool: &[u8]) -> Result<u8, String> {
    Ok(pool[unbiased_index(source, pool.len())?])
}

/// Generate a password with an injected byte source (tests feed edge bytes).
pub(super) fn generate_with<R: ByteSource>(
    options: &GeneratorOptions,
    source: &mut R,
) -> Result<Zeroizing<String>, String> {
    generate_inner(options, source, false)
}

/// Signup variant: allows lengths below [`MIN_LENGTH`] demanded by a site.
/// When the length cannot hold one character per class, the guaranteed
/// characters are skipped and every character comes from the allowed pool.
pub(super) fn generate_for_signup_with<R: ByteSource>(
    options: &GeneratorOptions,
    source: &mut R,
) -> Result<Zeroizing<String>, String> {
    generate_inner(options, source, true)
}

fn generate_inner<R: ByteSource>(
    options: &GeneratorOptions,
    source: &mut R,
    for_signup: bool,
) -> Result<Zeroizing<String>, String> {
    if for_signup {
        options.validate_for_signup()?;
    } else {
        options.validate()?;
    }
    let classes = options.class_sets();
    let pool: Vec<u8> = classes.iter().flatten().copied().collect();

    let mut password: Vec<u8> = Vec::with_capacity(options.length);
    // One guaranteed character from each selected class, when the length
    // allows it (always true on the normal path, which validates that).
    if !for_signup || options.length >= classes.len() {
        for class in &classes {
            password.push(pick(source, class)?);
        }
    }
    while password.len() < options.length {
        password.push(pick(source, &pool)?);
    }
    // Unbiased Fisher-Yates shuffle so the guaranteed characters are not
    // stuck at predictable positions.
    for i in (1..password.len()).rev() {
        let j = unbiased_index(source, i + 1)?;
        password.swap(i, j);
    }
    // Every pool byte is ASCII, so this cannot fail in practice.
    let text = String::from_utf8(password).map_err(|_| "The generator produced invalid text.")?;
    Ok(Zeroizing::new(text))
}

/// Generate with the OS CSPRNG.
pub(super) fn generate(options: &GeneratorOptions) -> Result<Zeroizing<String>, String> {
    generate_with(options, &mut OsByteSource)
}

/// Generate a signup password with the OS CSPRNG (see
/// [`generate_for_signup_with`] for the length/class rules).
pub(super) fn generate_for_signup(options: &GeneratorOptions) -> Result<Zeroizing<String>, String> {
    generate_for_signup_with(options, &mut OsByteSource)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct Fake(VecDeque<u8>);
    impl Fake {
        fn new(bytes: &[u8]) -> Self {
            Self(bytes.iter().copied().collect())
        }
        fn remaining(&self) -> usize {
            self.0.len()
        }
    }
    impl ByteSource for Fake {
        fn next_byte(&mut self) -> Result<u8, String> {
            self.0
                .pop_front()
                .ok_or_else(|| "fake source exhausted".into())
        }
    }

    fn only(flags: (bool, bool, bool, bool)) -> GeneratorOptions {
        GeneratorOptions {
            length: 12,
            lower: flags.0,
            upper: flags.1,
            digits: flags.2,
            symbols: flags.3,
            avoid_ambiguous: false,
        }
    }

    #[test]
    fn generated_passwords_have_the_requested_length_and_classes() {
        for flags in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
            (true, true, true, true),
            (true, false, true, false),
        ] {
            let options = only(flags);
            for _ in 0..20 {
                let password = generate(&options).unwrap();
                assert_eq!(password.chars().count(), 12);
                let (has_lower, has_upper, has_digit, has_symbol) = (
                    password.bytes().any(|b| b.is_ascii_lowercase()),
                    password.bytes().any(|b| b.is_ascii_uppercase()),
                    password.bytes().any(|b| b.is_ascii_digit()),
                    password.bytes().any(|b| b.is_ascii_punctuation()),
                );
                assert_eq!(
                    (flags.0, flags.1, flags.2, flags.3),
                    (has_lower, has_upper, has_digit, has_symbol)
                );
            }
        }
        let default = generate(&GeneratorOptions::default()).unwrap();
        assert_eq!(default.chars().count(), DEFAULT_LENGTH);
    }

    #[test]
    fn only_allowed_characters_appear_and_ambiguous_ones_can_be_avoided() {
        let mut options = GeneratorOptions {
            length: 64,
            ..Default::default()
        };
        options.avoid_ambiguous = true;
        for _ in 0..20 {
            let password = generate(&options).unwrap();
            assert!(
                !password.bytes().any(|b| AMBIGUOUS.contains(&b)),
                "{}",
                &*password
            );
            for byte in password.bytes() {
                assert!(
                    LOWER.contains(&byte)
                        || UPPER.contains(&byte)
                        || DIGITS.contains(&byte)
                        || SYMBOLS.contains(&byte),
                    "unexpected byte {byte}"
                );
            }
        }
        // Without the option, only the pool characters appear either.
        let password = generate(&GeneratorOptions::default()).unwrap();
        assert!(password.bytes().all(|b| b.is_ascii_graphic()));
    }

    #[test]
    fn rejection_sampling_skips_bytes_at_or_above_the_limit() {
        // Digits only: pool size 10, limit = 256 - 6 = 250. Bytes 250 and 255
        // must be rejected, not taken modulo 10.
        let options = GeneratorOptions {
            length: 8,
            lower: false,
            upper: false,
            digits: true,
            symbols: false,
            avoid_ambiguous: false,
        };
        // 1 guaranteed + 7 fill picks (with two rejected bytes first), then
        // 7 shuffle picks. All-zero shuffle bytes swap each i with index 0.
        let mut bytes = vec![250u8, 255, 3 /* guaranteed '3' */];
        bytes.extend([4u8; 7]); // fill from pool: '4'
        bytes.extend([0u8; 7]); // shuffle
        let mut fake = Fake::new(&bytes);
        let password = generate_with(&options, &mut fake).unwrap();
        assert_eq!(&*password, "44444443");
        assert_eq!(fake.remaining(), 0);
    }

    #[test]
    fn shuffle_uses_fisher_yates_with_the_scripted_bytes() {
        // Lower only, pool 26, limit = 256 - 22 = 234.
        let options = GeneratorOptions {
            length: 8,
            lower: true,
            upper: false,
            digits: false,
            symbols: false,
            avoid_ambiguous: false,
        };
        // Picks a..h (bytes 0..8), then shuffle indices: for i=7..=1 use
        // bytes that map to j = i (self-swap) except the last byte maps to 0.
        let mut bytes: Vec<u8> = (0u8..8).collect();
        bytes.extend([7, 6, 5, 4, 3, 2, 0]);
        let mut fake = Fake::new(&bytes);
        let password = generate_with(&options, &mut fake).unwrap();
        // i=7:j=7%8=7, i=6:6%7=6, i=5:5%6=5, i=4:4%5=4, i=3:3%4=3, i=2:2%3=2 values
        // wait bytes are consumed as j picks directly: j values are 7,6,5,4,3,2,0.
        assert_eq!(&*password, "bacdefgh");
    }

    #[test]
    fn bad_options_are_rejected() {
        let no_class = only((false, false, false, false));
        assert!(no_class.validate().is_err());
        for length in [0usize, 7, 65, 1000] {
            let options = GeneratorOptions {
                length,
                ..Default::default()
            };
            assert!(options.validate().is_err(), "length {length}");
            assert!(generate(&options).is_err(), "length {length}");
        }
        for length in [MIN_LENGTH, MAX_LENGTH] {
            let options = GeneratorOptions {
                length,
                ..Default::default()
            };
            options.validate().unwrap();
        }
    }

    #[test]
    fn json_parsing_defaults_and_rejects_bad_values() {
        let options = GeneratorOptions::from_json(&serde_json::json!({})).unwrap();
        assert_eq!(options, GeneratorOptions::default());

        let options = GeneratorOptions::from_json(&serde_json::json!({
            "length": 32, "lower": true, "upper": false, "digits": true, "symbols": false, "avoidAmbiguous": true
        }))
        .unwrap();
        assert_eq!(options.length, 32);
        assert!(!options.upper && !options.symbols && options.avoid_ambiguous);

        for bad in [
            serde_json::json!({ "length": 7 }),
            serde_json::json!({ "length": 65 }),
            serde_json::json!({ "length": "20" }),
            serde_json::json!({ "length": 20.5 }),
            serde_json::json!({ "lower": "yes" }),
            serde_json::json!({ "lower": false, "upper": false, "digits": false, "symbols": false }),
        ] {
            assert!(GeneratorOptions::from_json(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_exhausted_source_is_an_error_not_a_bias() {
        let mut fake = Fake::new(&[1, 2, 3]);
        assert!(generate_with(&GeneratorOptions::default(), &mut fake).is_err());
    }

    fn constraints(min_length: Option<u32>, max_length: Option<u32>) -> SignupConstraints {
        SignupConstraints {
            fields: 1,
            min_length,
            max_length,
        }
    }

    #[test]
    fn signup_options_clamp_default_length_into_site_window() {
        // Default 20 with no window.
        assert_eq!(options_for_constraints(&constraints(None, None)).length, 20);
        // Min above the default raises it.
        assert_eq!(
            options_for_constraints(&constraints(Some(30), None)).length,
            30
        );
        // Max below the default lowers it.
        assert_eq!(
            options_for_constraints(&constraints(None, Some(12))).length,
            12
        );
        // Max below the normal minimum is used exactly.
        assert_eq!(
            options_for_constraints(&constraints(None, Some(5))).length,
            5
        );
        assert_eq!(
            options_for_constraints(&constraints(None, Some(1))).length,
            1
        );
        // Max above 64 clamps the cap to 64 (default still 20).
        assert_eq!(
            options_for_constraints(&constraints(None, Some(200))).length,
            20
        );
        // Min above 64 clamps to 64.
        assert_eq!(
            options_for_constraints(&constraints(Some(100), None)).length,
            64
        );
        assert_eq!(
            options_for_constraints(&constraints(Some(100), Some(200))).length,
            64
        );
        // Min == max pins the length, including above 64.
        assert_eq!(
            options_for_constraints(&constraints(Some(16), Some(16))).length,
            16
        );
        assert_eq!(
            options_for_constraints(&constraints(Some(100), Some(100))).length,
            64
        );
        // Min inside the window leaves the default alone.
        assert_eq!(
            options_for_constraints(&constraints(Some(8), Some(32))).length,
            20
        );
        // Defensive: min > max ignores the minimum, max wins.
        assert_eq!(
            options_for_constraints(&constraints(Some(30), Some(10))).length,
            10
        );
        // Defensive: a zero maximum still yields a usable length.
        assert_eq!(
            options_for_constraints(&constraints(None, Some(0))).length,
            1
        );
    }

    #[test]
    fn signup_retry_variant_uses_no_symbols_but_same_length() {
        let retry = alphanumeric_options_for_constraints(&constraints(Some(30), Some(12)));
        assert_eq!(retry.length, 12);
        assert!(retry.lower && retry.upper && retry.digits);
        assert!(!retry.symbols);
        for _ in 0..20 {
            let password = generate_for_signup(&retry).unwrap();
            assert_eq!(password.chars().count(), 12);
            assert!(password.bytes().all(|b| b.is_ascii_alphanumeric()));
        }
    }

    #[test]
    fn signup_generation_below_minimum_and_class_count() {
        // Length 5 with all four classes: one per class plus one fill.
        let options = options_for_constraints(&constraints(None, Some(5)));
        assert!(options.validate().is_err(), "normal path stays 8..=64");
        assert!(options.validate_for_signup().is_ok());
        let password = generate_for_signup(&options).unwrap();
        assert_eq!(password.chars().count(), 5);
        assert!(password.bytes().any(|b| b.is_ascii_lowercase()));
        assert!(password.bytes().any(|b| b.is_ascii_uppercase()));
        assert!(password.bytes().any(|b| b.is_ascii_digit()));
        assert!(password.bytes().any(|b| b.is_ascii_punctuation()));

        // Length 2 cannot hold one per class: filled from the pool instead
        // of erroring, and the normal path still rejects it.
        let short = options_for_constraints(&constraints(None, Some(2)));
        assert!(generate(&short).is_err());
        let password = generate_for_signup(&short).unwrap();
        assert_eq!(password.chars().count(), 2);

        // Length 1 likewise.
        let tiny = options_for_constraints(&constraints(None, Some(1)));
        assert_eq!(generate_for_signup(&tiny).unwrap().chars().count(), 1);
    }
}

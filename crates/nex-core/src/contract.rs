//! One test suite for every analyzer. Call [`check`] from a test of each new analyzer;
//! it panics with the broken rule.

use crate::analysis::{line_count, validate, Analysis, SourceAnalyzer, Unit, MAX_DETAIL};
use crate::fingerprint::of_bytes;

/// Stands for a password in [`Samples::broken`].
pub const SECRET: &str = "nex_contract_secret";

pub struct Samples<'a> {
    /// Valid text without parameters that yields a reference, a fragment or a finding.
    /// Three empty lines in front of it must not change its meaning.
    pub valid: &'a str,
    /// Text that the analyzer cannot fully understand, with [`SECRET`] inside a literal.
    pub broken: &'a str,
}

pub fn check(analyzer: &dyn SourceAnalyzer, samples: &Samples) {
    let language = analyzer.language();
    assert!(!language.is_empty(), "the language needs a name");
    let extensions = analyzer.extensions();
    assert!(!extensions.is_empty(), "{language}: no file types");
    for extension in extensions {
        let valid = extension.len() > 1
            && extension.starts_with('.')
            && *extension == extension.to_lowercase();
        assert!(valid, "{language}: {extension:?} is not a file type");
    }
    if let Some(rules) = analyzer.database() {
        assert!(!rules.kind().is_empty(), "{language}: unnamed database");
        assert!(!rules.default_schema().is_empty());
        for name in ["Orders", "ORDERS", "orders", "Örder", "a.b]"] {
            let once = rules.normalize(name);
            assert_eq!(rules.normalize(&once), once, "normalize must be stable");
        }
    }

    let run = |texts: &[&str]| -> Vec<Analysis> {
        let units: Vec<_> = texts.iter().enumerate().map(unit).collect();
        let results = analyzer
            .analyze(&units)
            .unwrap_or_else(|e| panic!("{language}: a unit made the analyzer fail: {e}"));
        validate(analyzer, &units, &results).unwrap_or_else(|e| panic!("{e}"));
        results
    };
    assert!(run(&[]).is_empty());
    assert!(is_silent(&run(&[""])[0]), "{language}: found in empty text");

    // A broken unit is reported and does not disturb its neighbours.
    let valid = samples.valid;
    let results = run(&[valid, samples.broken, valid]);
    assert!(!is_silent(&results[0]), "{language}: nothing found");
    assert!(
        !results[1].findings.is_empty(),
        "{language}: broken text was accepted silently"
    );
    assert_eq!(results[0], results[2], "{language}: units are not isolated");
    assert_eq!(run(&[valid])[0], results[0], "{language}: not repeatable");

    // Details are stored and printed, so they must not quote the text or grow with it.
    assert!(samples.broken.contains(SECRET), "{language}: no secret");
    let long = samples.broken.replace(SECRET, &SECRET.repeat(1000));
    for finding in run(&[samples.broken, &long])
        .iter()
        .flat_map(|r| &r.findings)
    {
        let detail = &finding.detail;
        assert!(!detail.contains(SECRET), "{language}: quotes the text");
        assert!(detail.chars().count() <= MAX_DETAIL, "{language}: too long");
    }

    // Line numbers follow the source text whatever its line endings are.
    let lf = valid.replace("\r\n", "\n");
    let original = &run(&[&lf])[0];
    let crlf = &run(&[&lf.replace('\n', "\r\n")])[0];
    let lower = &run(&[&format!("\n\n\n{lf}")])[0];
    let expected = lines(original);
    assert_eq!(lines(crlf), expected);
    let moved: Vec<_> = expected.iter().map(|line| line + 3).collect();
    assert_eq!(lines(lower), moved);

    // Neither line ends nor empty lines are a change of the code.
    for same in [crlf, lower] {
        assert_eq!(hashes(same), hashes(original), "{language}: not a change");
    }
    let empty = &run(&[""])[0].surroundings;
    assert!(
        empty.as_ref().is_none_or(|hash| *hash == of_bytes(b"")),
        "{language}: an empty text has something outside of its definitions"
    );
}

fn unit((index, text): (usize, &&str)) -> Unit {
    Unit {
        file: format!("sample/{index}"),
        text: (*text).to_owned(),
        ..Unit::default()
    }
}

fn is_silent(result: &Analysis) -> bool {
    result.references.is_empty() && result.findings.is_empty() && result.fragments.is_empty()
}

fn hashes(result: &Analysis) -> Vec<&Option<String>> {
    let definitions = result.definitions.iter().map(|d| &d.content);
    definitions.chain([&result.surroundings]).collect()
}

fn lines(result: &Analysis) -> Vec<u32> {
    let definitions = result.definitions.iter().map(|d| d.line);
    let references = result.references.iter().map(|r| r.line);
    let findings = result.findings.iter().map(|f| f.line);
    let fragments = result.fragments.iter().flat_map(|f| {
        assert_eq!(f.lines.len(), line_count(&f.text) as usize);
        f.lines.iter().copied()
    });
    definitions
        .chain(references)
        .chain(findings)
        .chain(fragments)
        .collect()
}

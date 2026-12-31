use super::go_regex_class_table::{CLASS_CASES, SAMPLES};
use crate::compile_regexp_anchored;
use esm_util::regexutil::syntax::UNICODE_CLASSES;

/// Code points added by Unicode 17, which the tables of the `regex` crate (Unicode 16) lack.
/// Only the classes of the new scripts, which are translated into explicit ranges, know them.
const UNICODE_17: [&str; 5] = ["\u{10940}", "\u{16ea0}", "\u{16ebb}", "\u{11db0}", "\u{1e6c0}"];
const UNICODE_17_SCRIPTS: [&str; 4] = ["beria", "sidetic", "tai_yo", "tolong"];

#[test]
fn every_unicode_class_compiles() {
    for &(name, _) in UNICODE_CLASSES {
        for pattern in [format!(r"\p{{{name}}}"), format!(r"(?i)[^\P{{{name}}}]")] {
            if let Err(err) = compile_regexp_anchored(&pattern) {
                panic!("cannot compile {pattern}: {err}");
            }
        }
    }
}

#[test]
fn unicode_classes_match_go() {
    let mut failures = Vec::new();
    for &(pattern, want) in CLASS_CASES {
        let lower = pattern.to_ascii_lowercase();
        let new_script = UNICODE_17_SCRIPTS.iter().any(|name| lower.contains(name));
        let got = compile_regexp_anchored(pattern).ok().map(|re| {
            let matched = |(i, s): (usize, &&str)| match want {
                // Take Go's answer for the code points `regex` doesn't know.
                Some(want) if !new_script && UNICODE_17.contains(s) => char::from(want.as_bytes()[i]),
                _ if re.is_match(s) => '1',
                _ => '0',
            };
            SAMPLES.iter().enumerate().map(matched).collect::<String>()
        });
        if got.as_deref() != want {
            failures.push(format!("{pattern}: got {got:?}; want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

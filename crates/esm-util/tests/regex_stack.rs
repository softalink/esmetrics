//! Regexps must not overflow the stack of the thread which serves a request. An overflow aborts the
//! whole process, so these tests have their own binary.
use esm_util::regexutil::{PromRegex, Regex, compile, get_or_values_prom_regex, get_or_values_regex};

/// Half of the stack of the threads serving HTTP connections, since their other frames need space too.
/// The frames are bigger without optimizations.
const STACK_SIZE: usize = if cfg!(debug_assertions) { 2 << 20 } else { 1 << 20 };

fn on_connection_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(STACK_SIZE).spawn(f).unwrap().join().unwrap();
}

/// Runs everything label filters and relabeling do with `expr`. Returns the error of `PromRegex`, if any.
fn build(expr: &str) -> Result<PromRegex, String> {
    get_or_values_prom_regex(expr);
    get_or_values_regex(expr);
    let _ = compile(&format!("^({expr})$"));
    let _ = Regex::new(expr);
    PromRegex::new(expr).map_err(|err| format!("{err:#}"))
}

/// Go accepts these too.
#[test]
fn long_concatenations_match() {
    on_connection_stack(|| {
        for (element, count) in
            [("(a)", 50_000), ("[a-z]", 50_000), ("(a|b)", 50_000), ("(a|)", 20_000), ("(?i:a)", 20_000)]
        {
            let re = build(&element.repeat(count)).unwrap();
            assert!(re.match_string("a".repeat(count)), "{element} x {count}");
            assert!(!re.match_string("a".repeat(count + 1)), "{element} x {count}");
        }
    });
}

/// `ab|aab|aaab|...` becomes `a(?:b|a(?:b|a(?:b|...)))`.
fn nested_prefixes(count: usize) -> String {
    (1..=count).map(|n| "a".repeat(n) + "b").collect::<Vec<_>>().join("|")
}

/// The errors are the same as in Go.
#[test]
fn deep_common_prefixes_are_rejected() {
    on_connection_stack(|| {
        assert!(build(&nested_prefixes(300)).unwrap().match_string("aaab"));
        for count in [1500, 3000] {
            let err = build(&nested_prefixes(count)).err().unwrap();
            assert!(err.contains("expression nests too deeply"), "{count}: {}", &err[..100]);
        }
    });
}

/// The deepest trees which the parser accepts. The simplification makes some of them even deeper.
#[test]
fn deep_groups_are_built_or_rejected() {
    on_connection_stack(|| {
        for depth in [300, 900, 990] {
            for leaf in ["a", "a{0,1000}", "(?:a{0,30}b){0,30}", "(?:a|b)c"] {
                // Go accepts the first two at every depth, and the others at 300 only.
                for (i, (open, close)) in
                    [("(", ")"), ("(?:x", "y)"), ("(?:x|", "y)*"), ("(?:", "z)?")].into_iter().enumerate()
                {
                    let result = build(&(open.repeat(depth) + leaf + &close.repeat(depth)));
                    let is_accepted_by_go = i < 2 || depth == 300;
                    assert_eq!(result.is_ok(), is_accepted_by_go, "{depth} x {open}{leaf}{close}");
                }
            }
        }
    });
}

//! The Go tests, which aren't plain tables.
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::lexer::{Lexer, is_eof};
use crate::regexp_cache::{RegexpCache, RegexpCacheValue};

#[test]
fn lexer_next_prev() {
    let mut lex = Lexer::new("foo bar baz");
    assert_eq!(lex.token, "");
    let next = |lex: &mut Lexer, want: &str| {
        lex.next().expect("unexpected error");
        assert_eq!(lex.token, want);
    };
    let prev = |lex: &mut Lexer, want: &str| {
        lex.prev();
        assert_eq!(lex.token, want);
    };
    next(&mut lex, "foo");

    // Rewind before the first item.
    prev(&mut lex, "");
    next(&mut lex, "foo");
    next(&mut lex, "bar");

    // Rewind to the first item.
    prev(&mut lex, "foo");
    next(&mut lex, "bar");
    next(&mut lex, "baz");

    // Go beyond the token stream.
    next(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
    prev(&mut lex, "baz");

    // Go multiple times lex.next() beyond token stream.
    next(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
    next(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
    prev(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
}

fn run_regexp_cache(rc: &RegexpCache) -> Result<(), String> {
    for i in 0..10000 {
        let key = format!("foo|regexp-{i}");
        match rc.get(&key) {
            Some(rcv) => {
                let re = rcv.r.as_ref().map_err(|err| format!("unexpected error for key {key:?}: {err}"))?;
                if re.as_str() != key {
                    return Err(format!("unexpected regexp obtained for key {key:?}: {:?}", re.as_str()));
                }
            }
            None => rc.put(&key, Arc::new(RegexpCacheValue::compile(&key))),
        }
    }
    Ok(())
}

#[test]
fn regexp_cache_concurrent() {
    const THREADS: usize = 5;
    let max_chars = 1000;
    let rc = Arc::new(RegexpCache::new(max_chars));
    let (tx, rx) = mpsc::channel();
    for _ in 0..THREADS {
        let (rc, tx) = (Arc::clone(&rc), tx.clone());
        std::thread::spawn(move || tx.send(run_regexp_cache(&rc)));
    }
    // Go allows 5s; unoptimized regexp compilation on a loaded machine gets more here.
    let deadline = Instant::now() + Duration::from_secs(60);
    for _ in 0..THREADS {
        let result = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("timeout");
        result.expect("unexpected error");
    }
    let max_chars = max_chars + max_chars / 10;
    let chars = rc.chars_current();
    assert!(chars <= max_chars, "too many chars in the regexpCache; got {chars}; expected no more than {max_chars}");
}

use super::*;

const BLOCKS: [&str; 5] = ["[", "█", "█", "▒", "]"];

fn shared(template: Template, total: i64, current: i64) -> Shared {
    Shared {
        template,
        ends_with_newline: true,
        current: AtomicI64::new(current),
        total,
        is_bytes: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        state: Mutex::default(),
    }
}

#[test]
fn draws_bars() {
    let f = |current, total, finished, width| elements::bar(current, total, finished, width, BLOCKS);
    assert_eq!(f(0, 10, false, 12), "[▒▒▒▒▒▒▒▒▒▒]");
    assert_eq!(f(1, 100, false, 12), "[█▒▒▒▒▒▒▒▒▒]");
    assert_eq!(f(5, 10, false, 12), "[█████▒▒▒▒▒]");
    assert_eq!(f(20, 10, true, 12), "[██████████]");
    assert_eq!(f(5, 0, false, 5), "[▒▒▒]");
    assert_eq!((f(1, 2, false, 1), f(1, 2, false, 2)), ("[".to_owned(), "[]".to_owned()));
    let default = |current, finished| elements::bar(current, 4, finished, 6, ["[", "-", ">", "_", "]"]);
    assert_eq!(
        (default(2, false), default(4, false), default(4, true)),
        ("[->__]".into(), "[--->]".into(), "[----]".into())
    );
}

#[test]
fn renders_templates() {
    let bar = shared(Template::Titled("Processing blocks".to_owned()), 4, 1);
    assert_eq!(bar.render(60), format!("Processing blocks: 1 / 4 [{}{}] 25.00%\n", "█".repeat(7), "▒".repeat(19)));
    assert_eq!(bar.render(30), "Processing blocks: 1 / 4  25.0");

    let bar = shared(Template::SingleProcess, 3, 5 << 20);
    bar.is_bytes.store(true, Ordering::Relaxed);
    assert_eq!(bar.render(100), "Total: 5.00 MiB / 3 B ↖ Speed: ? p/s \n");
    assert_eq!(bar.render(100), "Total: 5.00 MiB / 3 B ↗ Speed: ? p/s \n");

    let bar = shared(Template::Worker(2), 0, 0);
    let arrows: Vec<String> = (0..9).map(|_| bar.render(100)).collect();
    assert_eq!(arrows[0], "VM worker 2:← ? p/s\n");
    assert_eq!((&arrows[7], &arrows[8]), (&"VM worker 2:↙ ? p/s\n".to_owned(), &arrows[0]));

    let bar = shared(Template::Default, 2, 1);
    assert_eq!(
        bar.render(30),
        "1 / 2 [->__] 50.00% ? p/s\n".replace("[->__]", &format!("[{}>{}]", "-".repeat(4), "_".repeat(4)))
    );
}

#[test]
fn ignores_escape_sequences() {
    let s = "\x1b[34mabc:\x1b[0m █\n";
    assert_eq!(cell_count(s), 6);
    assert_eq!(without_escapes(s), "abc: █\n");
    assert_eq!(strip_string(s, 2), "\x1b[34mab\x1b[0m");
    assert_eq!(cell_count("\x1b[m\x1b["), 3);
}

#[test]
fn formats_sizes() {
    let f = |n| elements::format_number(n, true);
    assert_eq!((f(1023), f(1024), f(1 << 41)), ("1023 B".into(), "1.00 KiB".into(), "2.00 TiB".into()));
    assert_eq!(elements::percent(1, 0), "?%");
}

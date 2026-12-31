use super::*;

/// Metric family name, type, unit, help, (account id, project id).
type TestRow = (&'static str, u32, &'static str, &'static str, Tenant);

fn new_rows(rows: &[TestRow]) -> Vec<Row> {
    rows.iter()
        .map(|&(name, metric_type, unit, help, (account_id, project_id))| Row {
            metric_family_name: name.into(),
            help: help.into(),
            unit: unit.into(),
            account_id,
            project_id,
            metric_type,
        })
        .collect()
}

/// Returns `expected` rows in the order for equal write times.
fn sorted(expected: &[TestRow]) -> Vec<Row> {
    let mut rows = new_rows(expected);
    rows.sort_by(|a, b| {
        let key = |row: &Row| (row.account_id, row.project_id);
        (&a.metric_family_name, key(a)).cmp(&(&b.metric_family_name, key(b)))
    });
    rows
}

fn to_rows(rows: Vec<Arc<Row>>) -> Vec<Row> {
    rows.iter().map(|row| (**row).clone()).collect()
}

/// Waits for the beginning of the next second, since the order of rows depends on their write time in seconds.
fn wait_for_next_second() {
    let now = esm_runtime::clock::now_nanos() % 1_000_000_000;
    std::thread::sleep(Duration::from_nanos(1_000_000_000 - now as u64));
}

#[test]
fn storage_write() {
    let s = Storage::new(4096);
    wait_for_next_second();
    let f = |to_ingest: &[TestRow], expected: &[TestRow]| {
        s.add(&new_rows(to_ingest));
        assert_eq!(to_rows(s.get(0, b"")), sorted(expected));
    };
    f(
        &[("metric1", 1, "seconds", "help1", (1, 1)), ("metric2", 2, "bytes", "help2", (1, 1))],
        &[("metric1", 1, "seconds", "help1", (1, 1)), ("metric2", 2, "bytes", "help2", (1, 1))],
    );
    // update Help
    f(
        &[("metric1", 1, "seconds", "UseLessHelp2", (1, 1))],
        &[("metric1", 1, "seconds", "UseLessHelp2", (1, 1)), ("metric2", 2, "bytes", "help2", (1, 1))],
    );
    // update Unit and Type
    f(
        &[("metric2", 5, "meters", "help2", (1, 1))],
        &[("metric1", 1, "seconds", "UseLessHelp2", (1, 1)), ("metric2", 5, "meters", "help2", (1, 1))],
    );
    // add the same metric name to other tenants
    f(
        &[("metric2", 5, "meters", "help2", (15, 0)), ("metric1", 1, "seconds", "UseLessHelp2", (0, 0))],
        &[
            ("metric1", 1, "seconds", "UseLessHelp2", (1, 1)),
            ("metric1", 1, "seconds", "UseLessHelp2", (0, 0)),
            ("metric2", 5, "meters", "help2", (1, 1)),
            ("metric2", 5, "meters", "help2", (15, 0)),
        ],
    );
    // merge rows
    f(
        &[
            ("metric5", 1, "", "UseLessHelp2", (1, 1)),
            ("metric5", 1, "seconds", "", (1, 1)),
            ("metric6", 1, "seconds", "", (1, 1)),
            ("metric6", 1, "", "UseLessHelp2", (1, 1)),
        ],
        &[
            ("metric1", 1, "seconds", "UseLessHelp2", (1, 1)),
            ("metric1", 1, "seconds", "UseLessHelp2", (0, 0)),
            ("metric2", 5, "meters", "help2", (1, 1)),
            ("metric2", 5, "meters", "help2", (15, 0)),
            ("metric5", 1, "seconds", "UseLessHelp2", (1, 1)),
            ("metric6", 1, "seconds", "UseLessHelp2", (1, 1)),
        ],
    );
    s.must_close();
}

#[test]
fn storage_read() {
    let s = Storage::new(4096);
    let f = |got: Vec<Arc<Row>>, expected: &[TestRow]| assert_eq!(to_rows(got), sorted(expected));
    wait_for_next_second();
    // Add test data
    s.add(&new_rows(&[
        ("metric1", 1, "seconds1", "uselesshelp1", (0, 0)),
        ("metric1", 1, "seconds1", "uselesshelp1", (1, 1)),
        ("metric2", 2, "seconds2", "uselesshelp2", (1, 1)),
        ("metric2", 2, "seconds2", "uselesshelp2", (3, 15)),
        ("metric3", 1, "unknown", "help3", (2, 1)),
    ]));
    f(
        s.get(0, b""),
        &[
            ("metric1", 1, "seconds1", "uselesshelp1", (0, 0)),
            ("metric1", 1, "seconds1", "uselesshelp1", (1, 1)),
            ("metric2", 2, "seconds2", "uselesshelp2", (1, 1)),
            ("metric2", 2, "seconds2", "uselesshelp2", (3, 15)),
            ("metric3", 1, "unknown", "help3", (2, 1)),
        ],
    );
    // with metric name
    f(s.get(0, b"metric3"), &[("metric3", 1, "unknown", "help3", (2, 1))]);
    // with metric name different tenant
    f(
        s.get(0, b"metric1"),
        &[("metric1", 1, "seconds1", "uselesshelp1", (0, 0)), ("metric1", 1, "seconds1", "uselesshelp1", (1, 1))],
    );
    // nonexistent metric name
    f(s.get(0, b"nonexistent"), &[]);
    // with limit
    f(s.get(1, b""), &[("metric1", 1, "seconds1", "uselesshelp1", (0, 0))]);
    // for specific tenant
    f(s.get_for_tenant(2, 1, 0, b""), &[("metric3", 1, "unknown", "help3", (2, 1))]);
    // metric name at tenant
    f(s.get_for_tenant(0, 0, 0, b"metric1"), &[("metric1", 1, "seconds1", "uselesshelp1", (0, 0))]);
    s.must_close();
}

#[test]
fn row_marshal_unmarshal() {
    let rows = new_rows(&[("foo", 3, "seconds", "some help", (1, 2)), ("bar", 0, "", "", (0, 0))]);
    let mut data = Vec::new();
    rows.iter().for_each(|row| row.marshal_to(&mut data).unwrap());
    let mut got = Vec::new();
    let mut src = &data[..];
    unmarshal_rows(&mut got, &mut src, 10).unwrap();
    assert!(src.is_empty());
    assert_eq!(got, rows);

    got.clear();
    let mut tail = &data[..];
    unmarshal_rows(&mut got, &mut tail, 1).unwrap();
    assert_eq!(got, rows[..1]);
    assert_eq!(Row::unmarshal(tail).unwrap(), (rows[1].clone(), &[][..]));
    for n in 0..tail.len() {
        assert!(Row::unmarshal(&tail[..n]).is_err());
    }
    let big = Row { help: vec![b'x'; 65536], ..Row::default() };
    assert_eq!(big.marshal_to(&mut data).unwrap_err().to_string(), "cannot marshal Help");
}

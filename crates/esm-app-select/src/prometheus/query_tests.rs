use super::*;

const NAN: f64 = f64::NAN;

type Points<'a> = (&'a [i64], &'a [f64]);

fn timeseries(tss: &[Points]) -> Vec<Timeseries> {
    let to_timeseries = |&(timestamps, values): &Points| Timeseries {
        values: values.to_vec(),
        timestamps: timestamps.into(),
        ..Timeseries::default()
    };
    tss.iter().map(to_timeseries).collect()
}

/// NaNs are equal here.
fn assert_equal(got: &[Timeseries], expected: &[Points]) {
    let points = |tss: &[Timeseries]| -> Vec<_> {
        tss.iter()
            .map(|ts| (ts.timestamps.to_vec(), ts.values.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>()))
            .collect()
    };
    assert_eq!(points(got), points(&timeseries(expected)));
}

#[test]
fn remove_empty_values_and_timeseries() {
    let f = |tss: &[Points], expected: &[Points]| {
        let mut tss = timeseries(tss);
        super::remove_empty_values_and_timeseries(&mut tss);
        assert_equal(&tss, expected);
    };
    f(&[], &[]);
    f(
        &[
            (&[100, 200, 300], &[1.0, 2.0, 3.0]),
            (&[100, 200, 300, 400], &[NAN, NAN, 3.0, NAN]),
            (&[1, 2], &[NAN, NAN]),
            (&[], &[]),
        ],
        &[(&[100, 200, 300], &[1.0, 2.0, 3.0]), (&[300], &[3.0])],
    );
}

#[test]
fn adjust_last_points() {
    let f = |tss: &[Points], start: i64, end: i64, expected: &[Points]| {
        let mut tss = timeseries(tss);
        super::adjust_last_points(&mut tss, start, end);
        assert_equal(&tss, expected);
    };
    f(&[], 300, 500, &[]);
    f(
        &[
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, 4.0, NAN]),
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, NAN, NAN]),
        ],
        400,
        500,
        &[
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, 4.0, 4.0]),
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, NAN, NAN]),
        ],
    );
    f(
        &[
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, NAN, NAN]),
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, NAN, NAN, NAN]),
        ],
        300,
        500,
        &[
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, 3.0, 3.0]),
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, NAN, NAN, NAN]),
        ],
    );
    f(
        &[
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, NAN, NAN, NAN]),
            (&[100, 200, 300, 400, 500], &[1.0, NAN, NAN, NAN, NAN]),
        ],
        500,
        300,
        &[
            (&[100, 200, 300, 400, 500], &[1.0, 2.0, NAN, NAN, NAN]),
            (&[100, 200, 300, 400, 500], &[1.0, NAN, NAN, NAN, NAN]),
        ],
    );
    f(
        &[(&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, 4.0, NAN]), (&[100, 200, 300, 400], &[1.0, 2.0, 3.0, 4.0])],
        400,
        500,
        &[(&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, 4.0, 4.0]), (&[100, 200, 300, 400], &[1.0, 2.0, 3.0, 4.0])],
    );
    f(
        &[(&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, NAN, NAN]), (&[100, 200, 300], &[1.0, 2.0, NAN])],
        300,
        600,
        &[(&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, 3.0, 3.0]), (&[100, 200, 300], &[1.0, 2.0, NAN])],
    );
    // Check for timestamps outside the configured time range.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/625
    f(
        &[(&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, NAN, NAN]), (&[100, 200, 300], &[1.0, 2.0, 45.0])],
        250,
        400,
        &[(&[100, 200, 300, 400, 500], &[1.0, 2.0, 3.0, NAN, NAN]), (&[100, 200, 300], &[1.0, 2.0, 2.0])],
    );
}

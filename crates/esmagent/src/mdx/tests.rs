//! `filter_test.go`
use super::*;

type Row<'a> = &'a [(&'a str, &'a str)];

fn labelss(rows: &[Row<'_>]) -> Vec<Vec<Label<'static>>> {
    rows.iter().map(|row| row.iter().map(|&(name, value)| Label::owned(name, value)).collect()).collect()
}

/// Returns the labels of the series left by `filter`.
fn apply(filter: &Filter, input: &[Row<'_>]) -> Vec<Vec<Label<'static>>> {
    let input = labelss(input);
    let tss: Vec<TimeSeries<'_, '_>> = input.iter().map(|labels| TimeSeries { labels, samples: &[] }).collect();
    let output = filter.filter(&tss);
    let owned = |l: &Label<'_>| Label::owned(&*l.name, &*l.value);
    output.timeseries().iter().map(|ts| ts.labels.iter().map(owned).collect()).collect()
}

#[test]
fn mdx_instance_filter() {
    let f = |input: &[Row<'_>], expected_output: &[Row<'_>]| {
        let filter = Filter::with_label("service=victoriametrics");
        assert_eq!(apply(&filter, input), labelss(expected_output));
        // make sure that result is the same over multiple calls
        assert_eq!(apply(&filter, input), labelss(expected_output));
    };
    // metrics with vm_app_version and different order of labels.
    f(
        &[
            &[("__name__", "vm_app_version"), ("instance", "victoria-metrics1:8428"), ("job", "test")],
            &[("instance", "victoria-metrics2:8428"), ("__name__", "vm_app_version"), ("job", "test")],
            &[("job", "test"), ("instance", "victoria-metrics3:8428"), ("__name__", "vm_app_version")],
        ],
        &[
            &[
                ("__name__", "vm_app_version"),
                ("instance", "victoria-metrics1:8428"),
                ("job", "test"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("instance", "victoria-metrics2:8428"),
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("job", "test"),
                ("instance", "victoria-metrics3:8428"),
                ("__name__", "vm_app_version"),
                ("victoriametrics_app", "true"),
            ],
        ],
    );
    // metrics without vm_app_version but with service=victoriametrics that is specified in `-mdx.label`.
    f(
        &[&[
            ("__name__", "vm_slow_queries_total"),
            ("job", "test"),
            ("instance", "victoria-metrics4:8428"),
            ("service", "victoriametrics"),
        ]],
        &[&[
            ("__name__", "vm_slow_queries_total"),
            ("job", "test"),
            ("instance", "victoria-metrics4:8428"),
            ("service", "victoriametrics"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics without vm_app_version but with service=victoriametrics that is specified in `-mdx.label`.
    f(
        &[&[
            ("__name__", "vm_slow_queries_total"),
            ("job", "test"),
            ("instance", "victoria-metrics4:8428"),
            ("service", "victoriametrics"),
        ]],
        &[&[
            ("__name__", "vm_slow_queries_total"),
            ("job", "test"),
            ("instance", "victoria-metrics4:8428"),
            ("service", "victoriametrics"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics with vm_app_version and service=victoriametrics should be preserved.
    f(
        &[&[
            ("instance", "victoria-metrics5:8428"),
            ("job", "test"),
            ("service", "victoriametrics"),
            ("__name__", "vm_app_version"),
        ]],
        &[&[
            ("instance", "victoria-metrics5:8428"),
            ("job", "test"),
            ("service", "victoriametrics"),
            ("__name__", "vm_app_version"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics without vm_app_version and `service=victoriametrics` but with `victoriametrics_app=true`, which should be preserved.
    f(
        &[&[
            ("instance", "victoria-metrics6:8428"),
            ("job", "test"),
            ("__name__", "vm_slow_queries_total"),
            ("victoriametrics_app", "true"),
        ]],
        &[&[
            ("instance", "victoria-metrics6:8428"),
            ("job", "test"),
            ("__name__", "vm_slow_queries_total"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics without vm_app_version and service=victoriametrics and `victoriametrics_app=true`, which should be filtered out.
    f(
        &[
            &[("__name__", "go_gc_duration_seconds"), ("instance", "node-exporter1"), ("job", "test")],
            &[("__name__", "http_request_duration_seconds"), ("instance", "service1"), ("job", "test")],
        ],
        &[],
    );
    // metrics with vm_app_version but job or instance is empty (or missing), they should be dropped.
    f(
        &[
            &[("__name__", "vm_app_version"), ("instance", ""), ("job", "test")],
            &[("__name__", "vm_app_version"), ("job", "test")],
            &[("__name__", "vm_app_version"), ("instance", "vmagent2:8429"), ("job", "")],
            &[("__name__", "vm_app_version"), ("instance", "vmagent2:8429")],
        ],
        &[],
    );
    // metrics without vm_app_version, but the instances were already registered with first timeseries
    f(
        &[
            &[("__name__", "vm_app_version"), ("instance", "victoria-metrics1:8428"), ("job", "test")],
            &[("__name__", "vm_rows_inserted_total"), ("instance", "victoria-metrics1:8428"), ("job", "test")],
            &[
                ("__name__", "vminsert_request_duration_seconds_bucket"),
                ("instance", "victoria-metrics1:8428"),
                ("job", "test"),
            ],
        ],
        &[
            &[
                ("__name__", "vm_app_version"),
                ("instance", "victoria-metrics1:8428"),
                ("job", "test"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("__name__", "vm_rows_inserted_total"),
                ("instance", "victoria-metrics1:8428"),
                ("job", "test"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("__name__", "vminsert_request_duration_seconds_bucket"),
                ("instance", "victoria-metrics1:8428"),
                ("job", "test"),
                ("victoriametrics_app", "true"),
            ],
        ],
    );
    // metrics without vm_app_version, `service=victoriametrics` and `victoriametrics_app=true`, and the instance wasn't already registered in the previous call, so it will be dropped.
    f(
        &[
            &[
                ("__name__", "vminsert_request_duration_seconds_bucket"),
                ("instance", "victoria-metrics7:8428"),
                ("job", "test"),
            ],
            &[("service", "victoriametrics"), ("instance", "victoria-metrics4:8428"), ("job", "test")],
        ],
        &[&[
            ("service", "victoriametrics"),
            ("instance", "victoria-metrics4:8428"),
            ("job", "test"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics with duplicate victoriametrics_app label
    f(
        &[&[
            ("__name__", "vm_app_version"),
            ("job", "test"),
            ("instance", "victoria-metrics4:8428"),
            ("service", "victoriametrics"),
            ("victoriametrics_app", "other_value"),
        ]],
        &[&[
            ("__name__", "vm_app_version"),
            ("job", "test"),
            ("instance", "victoria-metrics4:8428"),
            ("service", "victoriametrics"),
            ("victoriametrics_app", "other_value"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics with duplicate job and instance labels
    // last value wins
    f(
        &[
            &[
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("job", "test2"),
                ("instance", "victoria-metrics4:8428"),
                ("instance", "victoria-metrics5:8428"),
                ("service", "victoriametrics"),
            ],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test2"),
                ("instance", "victoria-metrics5:8428"),
                ("service", "victoriametrics"),
            ],
        ],
        &[
            &[
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("job", "test2"),
                ("instance", "victoria-metrics4:8428"),
                ("instance", "victoria-metrics5:8428"),
                ("service", "victoriametrics"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test2"),
                ("instance", "victoria-metrics5:8428"),
                ("service", "victoriametrics"),
                ("victoriametrics_app", "true"),
            ],
        ],
    );
    // cardinality_estimate metric must be dropped
    f(
        &[
            &[("__name__", "vm_app_version"), ("instance", "vmestimator:8490"), ("job", "vmestimator-test")],
            &[("__name__", "cardinality_estimate"), ("instance", "vmestimator:8490"), ("job", "vmestimator-test")],
            &[("__name__", "cardinality_churn_ratio"), ("instance", "vmestimator:8490"), ("job", "vmestimator-test")],
        ],
        &[&[
            ("__name__", "vm_app_version"),
            ("instance", "vmestimator:8490"),
            ("job", "vmestimator-test"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics from another tenant with the same job and instance must be dropped.
    f(
        &[
            &[
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("instance", "shared:8428"),
                ("vm_account_id", "1042"),
                ("vm_project_id", "0"),
            ],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test"),
                ("instance", "shared:8428"),
                ("vm_account_id", "2077"),
                ("vm_project_id", "0"),
            ],
        ],
        &[&[
            ("__name__", "vm_app_version"),
            ("job", "test"),
            ("instance", "shared:8428"),
            ("vm_account_id", "1042"),
            ("vm_project_id", "0"),
            ("victoriametrics_app", "true"),
        ]],
    );
    // metrics from the same tenant and instance must be preserved.
    f(
        &[
            &[
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("instance", "shared:8428"),
                ("vm_account_id", "1042"),
                ("vm_project_id", "0"),
            ],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test"),
                ("instance", "shared:8428"),
                ("vm_account_id", "1042"),
                ("vm_project_id", "0"),
            ],
        ],
        &[
            &[
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("instance", "shared:8428"),
                ("vm_account_id", "1042"),
                ("vm_project_id", "0"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test"),
                ("instance", "shared:8428"),
                ("vm_account_id", "1042"),
                ("vm_project_id", "0"),
                ("victoriametrics_app", "true"),
            ],
        ],
    );
    // instances with and without tenant labels must remain distinct.
    f(
        &[
            &[("__name__", "vm_app_version"), ("job", "test"), ("instance", "x")],
            &[("__name__", "http_requests_total"), ("job", "test"), ("instance", "x"), ("vm_account_id", "1")],
        ],
        &[&[("__name__", "vm_app_version"), ("job", "test"), ("instance", "x"), ("victoriametrics_app", "true")]],
    );
    // partial tenant labels must remain distinct from absent and full tenant labels.
    f(
        &[
            &[("__name__", "vm_app_version"), ("job", "test"), ("instance", "partial:8428"), ("vm_account_id", "1")],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test"),
                ("instance", "partial:8428"),
                ("vm_account_id", "1"),
            ],
            &[("__name__", "http_requests_total"), ("job", "test"), ("instance", "partial:8428")],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test"),
                ("instance", "partial:8428"),
                ("vm_account_id", "1"),
                ("vm_project_id", "0"),
            ],
        ],
        &[
            &[
                ("__name__", "vm_app_version"),
                ("job", "test"),
                ("instance", "partial:8428"),
                ("vm_account_id", "1"),
                ("victoriametrics_app", "true"),
            ],
            &[
                ("__name__", "http_requests_total"),
                ("job", "test"),
                ("instance", "partial:8428"),
                ("vm_account_id", "1"),
                ("victoriametrics_app", "true"),
            ],
        ],
    );
}

#[test]
fn mdx_instance_filter_concurrent() {
    const CONCURRENCY: usize = 8;
    const ITERATIONS: usize = 200;
    let filter = Filter::with_label("service=victoriametrics");
    std::thread::scope(|s| {
        for worker in 0..CONCURRENCY {
            let filter = &filter;
            s.spawn(move || {
                let instance = format!("vm-{worker}:8428");
                let own: Row<'_> = &[("__name__", "vm_app_version"), ("job", "test"), ("instance", &instance)];
                // shared job:instance
                let shared: Row<'_> = &[("__name__", "vm_app_version"), ("job", "test"), ("instance", "vmagent:8428")];
                let mut expected = labelss(&[own, shared]);
                for labels in &mut expected {
                    labels.push(Label::new(VM_APP_LABEL_NAME, VM_APP_LABEL_VALUE));
                }
                for _ in 0..ITERATIONS {
                    assert_eq!(apply(filter, &[own, shared]), expected);
                }
            });
        }
    });
    // the instances of the threads + 1 shared
    assert_eq!(filter.vm_instances_count(), CONCURRENCY + 1);
}

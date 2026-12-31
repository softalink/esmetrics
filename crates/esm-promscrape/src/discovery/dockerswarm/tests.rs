#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::filter::Filter;

mod api {
    use super::*;

    #[test]
    fn get_filters_query_arg() {
        let f = |filters: Vec<Filter>, want: &str| assert_eq!(super::get_filters_query_arg(&filters), want);
        f(Default::default(), "");
        f(
            vec![
                Filter { name: "name".into(), values: vec!["foo".into(), "bar".into()], ..Default::default() },
                Filter { name: "xxx".into(), values: vec!["aa".into()], ..Default::default() },
            ],
            "%7B%22name%22%3A%5B%22foo%22%2C%22bar%22%5D%2C%22xxx%22%3A%5B%22aa%22%5D%7D",
        );
        f(
            vec![Filter {
                name: "desired-state".into(),
                values: vec!["running".into(), "shutdown".into()],
                ..Default::default()
            }],
            "%7B%22desired-state%22%3A%5B%22running%22%2C%22shutdown%22%5D%7D",
        );
    }
}

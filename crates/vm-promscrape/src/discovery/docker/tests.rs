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
            "%7B%22name%22%3A%7B%22bar%22%3Atrue%2C%22foo%22%3Atrue%7D%2C%22xxx%22%3A%7B%22aa%22%3Atrue%7D%7D",
        );
    }
}

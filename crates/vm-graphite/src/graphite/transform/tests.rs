use crate::graphite::args::graphite_to_golang_regexp_replace as to_golang;
use crate::graphite::names::{
    get_absolute_node_index as node_index, get_path_from_name as path_of, marshal_tags as format_tags,
    unmarshal_tags as parse_tags,
};
use crate::testdata::{rows, str};

#[test]
fn unmarshal_tags() {
    for row in rows("TestUnmarshalTags", "f", 4) {
        let tags = parse_tags(str(&row[0]));
        let got: serde_json::Map<String, serde_json::Value> = tags.into_iter().map(|(k, v)| (k, v.into())).collect();
        assert_eq!(Some(&got), row[1].as_object(), "unmarshal_tags({})", row[0]);
    }
}

#[test]
fn marshal_tags() {
    for row in rows("TestMarshalTags", "f", 5) {
        assert_eq!(format_tags(&parse_tags(str(&row[0]))), str(&row[1]), "marshal_tags({})", row[0]);
    }
}

#[test]
fn get_path_from_name() {
    for row in rows("TestGetPathFromName", "f", 12) {
        assert_eq!(path_of(str(&row[0])), str(&row[1]), "get_path_from_name({})", row[0]);
    }
}

#[test]
fn graphite_to_golang_regexp_replace() {
    for row in rows("TestGraphiteToGolangRegexpReplace", "f", 4) {
        assert_eq!(to_golang(str(&row[0])), str(&row[1]));
    }
}

#[test]
fn get_absolute_node_index() {
    for row in rows("TestGetAbsoluteNodeIndex", "f", 18) {
        let int = |i: usize| row[i].as_i64().expect("integer");
        let got = node_index(int(0), int(1)).map_or(-1, |i| i as i64);
        assert_eq!(got, int(2), "get_absolute_node_index({}, {})", int(0), int(1));
    }
}

#[test]
fn regexp_replacements_expand_like_in_go() {
    let re = metricsql::compile_regexp(r"(?P<first>f)(o+)").unwrap();
    // The expected values are the results of Go's `ReplaceAllString`.
    for (template, want) in [
        ("$1", "f-bar"),
        ("${2}x", "oox-bar"),
        ("$2x", "-bar"),
        ("$first$$", "f$-bar"),
        ("$", "$-bar"),
        ("${1", "${1-bar"),
        ("$-$9", "$--bar"),
    ] {
        assert_eq!(crate::graphite::args::replace_all(&re, "foo-bar", template), want, "{template}");
    }
}

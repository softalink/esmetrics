use super::*;

#[test]
fn is_local_path_inside_dir() {
    let f = |dir: &str, path: &str, expected: bool| {
        let p = Part { path: path.to_owned(), ..Part::default() };
        assert_eq!(p.is_local_path_inside_dir(dir), expected, "{dir:?} {path:?}");
    };
    // normal path inside dir
    f("/data/storage", "parts/segment1/data.bin", true);

    // dir with trailing slash is normalized
    f("/data/storage/", "parts/segment1/data.bin", true);

    // deeply nested path
    f("/data/storage", "a/b/c/d/e/file.dat", true);

    // traversal that stays inside dir
    f("/data/storage", "foo/../bar/file.dat", true);

    // root dir allows any path
    f("/", "any/path/here", true);

    // root dir allows traversal attempts since nothing is outside /
    f("/", "../outside/marker.txt", true);

    // path with leading slash is treated as relative by filepath.Join and stays inside dir
    f("/data/storage", "/outside/marker.txt", true);

    // dir with .. components is normalized; path inside resolved dir
    f("/data/storage/../foo", "parts/file.dat", true);

    // dir with .. components is normalized; traversal outside resolved dir
    f("/data/storage/../foo", "../storage/evil.txt", false);

    // simple traversal
    f("/data/storage", "../outside/marker.txt", false);

    // traversal with trailing slash in dir
    f("/data/storage/", "../outside/marker.txt", false);

    // deep traversal
    f("/data/storage", "a/../../outside/marker.txt", false);

    // sibling directory whose name shares a prefix with dir
    f("/data/storage", "../storagefoo/evil.txt", false);
}

#[test]
fn is_mutable() {
    let f = |part_path: &str, expected: bool| {
        let p = Part { path: part_path.to_owned(), ..Part::default() };
        assert_eq!(p.is_mutable(), expected, "{part_path:?}");
    };
    f("parts.json", true);
    f("data/small/2024_01/parts.json", true);
    f("indexdb/1838A2E6BE5C4E9F/parts.json", true);
    f("appliedRetention.txt", true);
    f("data/appliedRetention.txt", true);

    f("data/small/2024_01/18C736C75B72F86E/metadata.json", false);
    f("data/small/2024_01/18C736C75B72F86E/values.bin", false);
    f("data/small/2024_01/oldparts.json", false);
    f("data/small/2024_01/parts.json/foo", false);
    f("", false);
}

#[test]
fn parts_difference_md5() {
    let f = |path: &str, md5_a: &str, md5_b: &str, expect_different: bool| {
        let part = |md5: &str| Part {
            path: path.to_owned(),
            size: 10,
            actual_size: 10,
            md5: md5.as_bytes().to_vec(),
            ..Part::default()
        };
        let d = parts_difference(&[part(md5_a)], &[part(md5_b)]);
        assert_eq!(!d.is_empty(), expect_different, "{path:?} with md5 {md5_a:?} and {md5_b:?}; got {} parts", d.len());
    };
    // mutable files are compared by md5
    f("data/small/2024_01/parts.json", "aa", "aa", false);
    f("data/small/2024_01/parts.json", "aa", "bb", true);

    // mutable files without md5 are always copied
    f("data/small/2024_01/parts.json", "aa", "", true);
    f("data/small/2024_01/parts.json", "", "", true);

    // immutable parts ignore md5, which listings set whenever the storage provides it
    f("data/small/2024_01/18C736C75B72F86E/values.bin", "aa", "", false);
}

#[test]
fn parse_from_remote_path() {
    let p = Part { path: "a/b.bin".into(), file_size: 0x1F, offset: 2, size: 3, ..Part::default() };
    assert_eq!(p.remote_path("dir//"), "dir/a/b.bin/000000000000001F_0000000000000002_0000000000000003");
    let parse = |s: &str| Part::parse_from_remote_path(s);
    let name = p.remote_name();
    assert_eq!(parse(&format!("a/b.bin/{name}")), Some(p.clone()));
    assert_eq!(parse(&format!("//a/b.bin\\{name}")), Some(p));
    assert_eq!(parse(&format!("///{name}")).unwrap().path, "");
    for bad in
        [&name, &format!("/{name}"), &format!("a/{name}_0"), &format!("a/{}", name.to_lowercase()), "", "a/b_c_d"]
    {
        assert_eq!(parse(bad), None, "{bad:?}");
    }
}

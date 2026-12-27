//! The removed flags belong to the whole process, so this has its own binary.
use vm_runtime::{flag, flagutil};

flag!(USED: bool, "test.used", false, "a flag of the program");
flag!(UNUSED: i64, "test.unused", 42, "a flag of linked code which the program never runs");

#[test]
fn removed_flags_keep_their_defaults() {
    assert!(flagutil::all_flags().contains_key("test.unused"));

    flagutil::remove_flags(&["test.unused"]);

    let flags = flagutil::all_flags();
    assert!(flags.contains_key("test.used"));
    assert!(!flags.contains_key("test.unused"));
    assert!(!*USED.get());
    assert_eq!(*UNUSED.get(), 42);
}

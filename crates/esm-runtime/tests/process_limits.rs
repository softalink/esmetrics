//! The limits of the process. This test changes them, so it has its own binary.
#![cfg(unix)]
use esm_runtime::procutil;

fn set_soft_limit(resource: libc::__rlimit_resource_t, value: u64) {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a valid out pointer.
    assert_eq!(unsafe { libc::getrlimit(resource, &mut limit) }, 0);
    limit.rlim_cur = value;
    // SAFETY: `limit` is a valid limit.
    assert_eq!(unsafe { libc::setrlimit(resource, &limit) }, 0);
}

#[test]
fn limits_of_the_process_are_respected() {
    let unlimited = procutil::threads_limit();
    // The host has limits of its own, e.g. `pid_max`.
    assert!(unlimited > 7 && unlimited < usize::MAX, "{unlimited}");
    // No thread can be started from now on, unless the user is root.
    set_soft_limit(libc::RLIMIT_NPROC, 7);
    assert_eq!(procutil::threads_limit(), 7);
    set_soft_limit(libc::RLIMIT_NOFILE, 77);
    assert_eq!(procutil::open_files_limit(), 77);
}

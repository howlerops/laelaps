//! `take_sandbox_env` removes the sandbox's sign-in details from the process environment, so no
//! child (a harness, git, a tool) inherits the machine credential. Its own test binary with one
//! test: it changes the process environment, which nothing else may read at the same time.

use runner::host::{HUB_URL_ENV, MACHINE_CREDENTIAL_ENV, MACHINE_ID_ENV, take_sandbox_env};

#[test]
fn the_variables_leave_the_environment_whether_or_not_all_were_there() {
    // SAFETY: the only test in this binary; nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var(HUB_URL_ENV, "http://hub.internal");
        std::env::set_var(MACHINE_ID_ENV, "mch_1");
        std::env::set_var(MACHINE_CREDENTIAL_ENV, "smm_secret");
    }
    let login = unsafe { take_sandbox_env() }.unwrap();
    assert_eq!(login.credential, "smm_secret");
    for name in [HUB_URL_ENV, MACHINE_ID_ENV, MACHINE_CREDENTIAL_ENV] {
        assert!(std::env::var_os(name).is_none(), "{name} is still set");
    }
    let child = std::process::Command::new("env").output().unwrap();
    let env = String::from_utf8_lossy(&child.stdout);
    assert!(!env.contains("smm_secret"));

    unsafe { std::env::set_var(MACHINE_CREDENTIAL_ENV, "smm_secret") };
    assert!(unsafe { take_sandbox_env() }.is_err());
    assert!(std::env::var_os(MACHINE_CREDENTIAL_ENV).is_none());
}

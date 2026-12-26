//! Issue #9051: gwt starts the shipped gwtd for the whole terminal and asks it.

use gwt::{
    project_lanes::{ProjectSight, Sight},
    terminal_gwtd::Client,
};

#[tokio::test]
async fn gwt_starts_the_terminal_gwtd_and_reads_the_usage_from_it() {
    let home = gwt_core::test_support::socket_tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let program = std::path::PathBuf::from(env!("CARGO_BIN_EXE_gwtd"));
    let mut client = Client::new(program);
    let first = client.usage(false, Vec::new()).await.unwrap();
    assert!(!first.providers.is_empty());
    client.usage(true, Vec::new()).await.unwrap();
}

#[tokio::test]
async fn the_shipped_gwtd_reads_each_project_in_a_lane() {
    let home = gwt_core::test_support::socket_tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let mut client = Client::new(env!("CARGO_BIN_EXE_gwtd").into());
    let roots = ["one", "two"].map(|name| home.path().join(name));
    let unread = |project_root| ProjectSight {
        project_root,
        sight: Sight::Read {
            enabled: false,
            waiting: Vec::new(),
        },
    };
    assert_eq!(
        client.projects(roots.to_vec()).await.unwrap(),
        roots.map(unread)
    );
}

//! Issue #9051: gwt starts the shipped gwtd for the whole terminal and asks it.

use gwt::terminal_gwtd::Client;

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

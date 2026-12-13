//! Integration coverage for runtime configuration validation.

#[cfg(all(feature = "keenetic", feature = "transmission"))]
use std::path::PathBuf;
use std::process::Command;

#[cfg(all(feature = "keenetic", feature = "transmission"))]
fn packaged_config() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packaging/keenetic/config.yaml")
}

#[cfg(all(feature = "keenetic", feature = "transmission"))]
#[test]
fn checks_packaged_configuration_without_network_access() {
    let output = Command::new(env!("CARGO_BIN_EXE_routerbot"))
        .arg("--check-config")
        .arg("--config")
        .arg(packaged_config())
        .env("ROUTERBOT_TELEGRAM_TOKEN", "test-token")
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Configuration is valid"));
}

#[cfg(all(feature = "keenetic", feature = "transmission"))]
#[test]
fn reads_configuration_path_from_environment() {
    let output = Command::new(env!("CARGO_BIN_EXE_routerbot"))
        .arg("--check-config")
        .env("ROUTERBOT_CONFIG", packaged_config())
        .env("ROUTERBOT_TELEGRAM_TOKEN", "test-token")
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn check_yaml(text: &str) -> std::process::Output {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), text).unwrap();
    Command::new(env!("CARGO_BIN_EXE_routerbot"))
        .args(["--check-config", "--config"])
        .arg(file.path())
        .env("ROUTERBOT_TELEGRAM_TOKEN", "fixture")
        .output()
        .unwrap()
}

#[test]
fn workload_selection_is_explicit_and_offline() {
    let base = "bot: {kind: telegram, mode: long_polling, token_env: ROUTERBOT_TELEGRAM_TOKEN}
adapters:
  cluster: {kind: kubernetes, authentication: in_cluster}
capabilities: {workload: cluster}";
    for auth in ["in_cluster", "kubeconfig, kubeconfig_path: /nonexistent/config"] {
        let result = check_yaml(&base.replace("in_cluster", auth));
        assert_eq!(
            result.status.success(),
            cfg!(feature = "kubernetes"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        if !cfg!(feature = "kubernetes") {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("requires the kubernetes feature")
            );
        }
    }
    for auth in [
        "kubeconfig",
        "kubeconfig, kubeconfig_path: relative",
        "in_cluster, kubeconfig_path: /other",
    ] {
        assert!(!check_yaml(&base.replace("in_cluster", auth)).status.success());
    }
}

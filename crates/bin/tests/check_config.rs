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

#[test]
fn dlna_workload_requires_valid_target_and_compiled_feature() {
    let config="bot: {kind: telegram, mode: long_polling, token_env: ROUTERBOT_TELEGRAM_TOKEN}
adapters:
  cluster: {kind: kubernetes, authentication: in_cluster}
  media: {kind: dlna.kubernetes, kubernetes_adapter: cluster, namespace: example, workload_kind: Deployment, workload_name: indexer}
capabilities: {media_index: media}";
    for kind in ["Deployment", "StatefulSet"] {
        let output = check_yaml(&config.replace("Deployment", kind));
        assert_eq!(
            output.status.success(),
            cfg!(feature = "dlna-k8s"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if !cfg!(feature = "dlna-k8s") {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("requires the dlna-k8s feature")
            );
        }
    }
    for (from, to) in [
        ("adapter: cluster", "adapter: media"),
        ("adapter: cluster", "adapter: missing"),
        ("Deployment", "Pod"),
        ("indexer", "../other"),
        ("namespace: example", "namespace: '*'"),
    ] {
        assert!(!check_yaml(&config.replace(from, to)).status.success());
    }
}

#[test]
fn native_dlna_does_not_require_device_access() {
    let base = "bot: {kind: telegram, mode: long_polling, token_env: ROUTERBOT_TELEGRAM_TOKEN}
adapters:
  library: {kind: keenetic.dlna}
capabilities: {media_index: library}";
    assert_eq!(check_yaml(base).status.success(), cfg!(feature = "dlna-keenetic"));
    assert!(
        !check_yaml(&base.replace("keenetic.dlna", "keenetic.dlna, ndmc_path: relative"))
            .status
            .success()
    );
    let with_device = base
        .replace("  library:", "  router: {kind: keenetic.local}\n  library:")
        .replace("media_index: library", "media_index: library, device: router");
    assert_eq!(
        check_yaml(&with_device).status.success(),
        cfg!(all(feature = "dlna-keenetic", feature = "keenetic"))
    );
}

#[cfg(all(feature = "keenetic", feature = "transmission"))]
#[test]
fn validates_telegram_bindings_without_requiring_a_live_interface() {
    let yaml = std::fs::read_to_string(packaged_config())
        .unwrap()
        .replace("# bind_address:", "bind_address:")
        .replace("# bind_interface:", "bind_interface:");
    assert!(check_yaml(&yaml).status.success());
    assert!(!check_yaml(&yaml.replace("192.0.2.10", "bad-address")).status.success());
}

#[test]
fn group_permissions_are_explicit_and_unambiguous() {
    let check = |groups: &str| {
        let yaml = format!(
            "bot: {{kind: telegram, mode: long_polling, token_env: ROUTERBOT_TELEGRAM_TOKEN}}\nauth:\n  groups: [{groups}]\nadapters: {{}}\ncapabilities: {{}}"
        );
        check_yaml(&yaml).status.success()
    };
    assert!(check("{chat_id: -10, all_members: true}, {chat_id: -20, allow_users: [7]}"));
    for invalid in [
        "{chat_id: -10}",
        "{chat_id: 10, all_members: true}",
        "{chat_id: -10, allow_users: [0]}",
        "{chat_id: -10, allow_users: [7, 7]}",
        "{chat_id: -10, all_members: true, allow_users: [7]}",
        "{chat_id: -10, all_members: true}, {chat_id: -10, allow_users: [7]}",
    ] {
        assert!(!check(invalid), "{invalid}");
    }
}

//! Exercise the real logger in an isolated child process.
use std::process::Command;

fn check(target: &str, level: &str, socket: &std::path::Path) -> std::process::Output {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "bot: {kind: telegram, token_env: BOT_TOKEN, mode: long_polling}\nauth: {allow_users: [123456789]}\n").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_routerbot"));
    command
        .args(["--check-config", "--config"])
        .arg(file.path())
        .env("ROUTERBOT_LOG_TARGET", target)
        .env("RUST_LOG", level)
        .env("BOT_TOKEN", "private-fixture");
    command.env("ROUTERBOT_SYSLOG_SOCKET", socket).output().unwrap()
}

fn assert_summary(message: &str) {
    assert!(message.contains("ViewStatus"), "{message}");
    assert!(!message.contains("private-fixture"));
    assert!(!message.contains("123456789"));
}

#[test]
fn malformed_yaml_does_not_echo_inline_values() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "bot: private-fixture\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_routerbot"))
        .args(["--check-config", "--config"])
        .arg(file.path())
        .env("ROUTERBOT_LOG_TARGET", "stderr")
        .output()
        .unwrap();
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success());
    assert!(message.contains("invalid configuration YAML"));
    assert!(!message.contains("private-fixture"));
}

#[test]
fn filters_startup_details_and_rejects_unknown_targets() {
    let path = std::path::Path::new("unused");
    let output = check("stderr", "trace", path);
    assert!(output.status.success());
    assert_summary(&String::from_utf8(output.stderr).unwrap());
    assert!(check("stderr", "warn", path).stderr.is_empty());
    assert!(!check("unknown", "info", path).status.success());
}

#[cfg(unix)]
#[test]
fn syslog_sends_one_datagram_and_falls_back_when_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let fallback = check("syslog", "info", &path);
    assert_summary(&String::from_utf8(fallback.stderr).unwrap());
    let listener = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let output = check("syslog", "info", &path);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let mut buffer = [0; 1024];
    let len = listener.recv(&mut buffer).unwrap();
    let message = std::str::from_utf8(&buffer[..len]).unwrap();
    assert!(message.starts_with("<30>routerbot["));
    assert_summary(message);
}

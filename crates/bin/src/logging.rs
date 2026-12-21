//! Emit only application diagnostics. Dependency logs can contain raw API traffic.
use std::io::Write;

use anyhow::{Result, bail};
use log::Record;

pub(super) fn init() -> Result<()> {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    let destination = std::env::var("ROUTERBOT_LOG_TARGET").unwrap_or_else(|_| "stderr".into());
    match destination.as_str() {
        "stderr" => {}
        #[cfg(unix)]
        "syslog" => {
            let path =
                std::env::var_os("ROUTERBOT_SYSLOG_SOCKET").unwrap_or_else(|| "/dev/log".into());
            let socket = std::os::unix::net::UnixDatagram::unbound()?;
            socket.set_nonblocking(true)?;
            builder.format(move |buf, record| {
                if trusted(record) {
                    let severity = match record.level() {
                        log::Level::Error => 3,
                        log::Level::Warn => 4,
                        log::Level::Info => 6,
                        log::Level::Debug | log::Level::Trace => 7,
                    };
                    // LOG_DAEMON (facility 3). Re-resolve the socket after daemon restarts.
                    let message = format!(
                        "<{}>routerbot[{}]: {} {}",
                        24 + severity,
                        std::process::id(),
                        record.level(),
                        record.args()
                    );
                    if socket.send_to(message.as_bytes(), &path).is_err() {
                        writeln!(buf, "syslog unavailable: {message}")?;
                    }
                }
                Ok(())
            });
            builder.init();
            return Ok(());
        }
        _ => bail!("unsupported ROUTERBOT_LOG_TARGET (use stderr or, on Unix, syslog)"),
    }
    builder
        .format(|buf, record| {
            if trusted(record) {
                writeln!(
                    buf,
                    "[{} {} {}] {}",
                    buf.timestamp(),
                    record.level(),
                    record.target(),
                    record.args()
                )?;
            }
            Ok(())
        })
        .init();
    Ok(())
}

fn trusted(record: &Record<'_>) -> bool {
    matches!(
        record.module_path().unwrap_or_default().split("::").next(),
        Some("routerbot" | "routerbot_chat_telegram" | "routerbot_adapter_transmission")
    )
}

# Keenetic and Entware

The supported Keenetic target is little-endian MIPS32r2 with the Entware
`mipsel-3.4_kn` package architecture. Routerbot is cross-compiled as a static
`mipsel-unknown-linux-musl` executable, so it does not depend on the router's glibc
2.27 runtime. Telegram and Transmission HTTPS use vendored OpenSSL because Rustls'
default cryptography provider does not support MIPS.

## Build

Install Docker and Cross 0.2.5 on the build host. The MIPS target requires
building the Rust standard library from source. Only the cross-build uses
a pinned nightly toolchain:

```bash
rustup toolchain install nightly-2026-12-01 --profile minimal --component rust-src
cargo install cross --version 0.2.5 --locked
./scripts/cross-build-keenetic.sh
```

The script builds the default Keenetic runtime, verifies that the ELF is static
little-endian MIPS and that the dependency graph does not contain `ring`, then writes
`dist/routerbot_<version>_mipsel-3.4_kn.ipk`.

## CI artifacts

Open the **ci** workflow for a pull request or main commit and download
**routerbot-keenetic-mipsel** from its artifacts. Extract the archive to obtain
the Entware package. The job checks the static MIPS executable and runs
`--version` under emulation. It also checks the Entware tar archive layout
and compares the packaged binary with the tested executable. Router permissions and native
DLNA behavior still require testing on physical hardware.

## Install

Use 0.4.1 or later. The 0.4.0 IPK used an incompatible archive format and
Entware reports it as malformed. Check that `/opt/bin/opkg print-architecture`
includes `mipsel-3.4_kn`. Download into a fresh directory on the router.
Installation does not start the service.

```sh
release=https://github.com/vladson/routerbot/releases/download/v0.4.1
wget "$release/routerbot_0.4.1_mipsel-3.4_kn.ipk" &&
wget "$release/SHA256SUMS" &&
sha256sum -c SHA256SUMS &&
/opt/bin/opkg install ./routerbot_0.4.1_mipsel-3.4_kn.ipk
```

After a successful first install, create the environment file. On upgrades
keep your existing file.

```sh
cp /opt/etc/routerbot/routerbot.env.example /opt/etc/routerbot/routerbot.env
chmod 600 /opt/etc/routerbot/routerbot.env
```

Edit `routerbot.env` with the Telegram token. Edit `config.yaml` with at least one
allowed private chat or user identifier; an empty allow-list intentionally rejects
every caller. Add both Transmission credential variables only when its RPC endpoint
requires HTTP authentication.

The init script loads `routerbot.env` automatically. For a manual check, load
it in a subshell so the exported credentials expire when the check finishes.
Keep the `export` prefixes from the example. Start the service only if validation
succeeds.

```sh
(
    . /opt/etc/routerbot/routerbot.env &&
    /opt/bin/routerbot --check-config --config /opt/etc/routerbot/config.yaml
) &&
/opt/etc/init.d/S99routerbot start &&
/opt/etc/init.d/S99routerbot check
```

The init script uses Entware `rc.func` and supports `start`, `stop`, `restart`,
`check`, and `kill`. It runs as root because `/bin/ndmc` device operations may require
router privileges. The package marks `config.yaml` as a conffile, so `opkg` preserves
local edits during upgrades. The secret environment file is created by the operator
and is never owned or overwritten by the package.

## Optional Telegram VPN binding

Use the Linux tunnel name and its local IP from `ip addr`. The Keenetic
connection label can differ from the Linux name. Check the source rule and
the default route in the table it selects. These example values are synthetic.

```sh
ip addr
ip rule show
ip route show table all
ip route get 203.0.113.20 from 192.0.2.10
```

For the last command, substitute a current IPv4 address of `api.telegram.org`
and the local tunnel address. Look for the tunnel device in the result.
Add either or both fields to the existing `bot` mapping in
`/opt/etc/routerbot/config.yaml`. Omit the prefix length.

```yaml
bot:
  kind: telegram
  token_env: ROUTERBOT_TELEGRAM_TOKEN
  mode: long_polling
  bind_address: 192.0.2.10
  bind_interface: wg0
```

- `bind_address` chooses the source IP. An IPv4 address selects IPv4 for
  Telegram hostname connections. An address alone can still use the WAN
  if a source routing rule disappears while the address remains assigned.
- `bind_interface` pins sockets to the named interface on Linux and macOS.
  Use both settings to constrain egress even if the routing table changes.
  Linux may require privileges to bind the device. Missing devices or
  addresses can cause connection failures at startup or during polling.
  Routerbot never retries with the bindings removed.

The shared Telegram client handles polling, replies, callbacks and file
downloads. System DNS, Transmission and local router commands keep their
existing configuration. No firewall rules or routing tables are modified.

Validate as above, then run `/opt/etc/init.d/S99routerbot restart`.
`--check-config` checks syntax offline. To verify actual routing, use
`tcpdump -ni wg0 'tcp port 443'` if available and compare with a capture on
the WAN device filtered to the same Telegram IPs. Send `/status`, open
`/downloads` and tap a button. Confirm that Telegram connections use the
tunnel and that uptime and local downloads still work.

During a controlled outage with independent router access, disconnect the
tunnel and confirm that Telegram requests stop without direct WAN connections.
Reconnect, recheck the address and repeat the tests. Update the binding if
the address changed and restart the service if necessary. To restore default
routing, remove both fields and restart.

## Device Commands

`/status` invokes `/bin/ndmc -c "show system"` and reports the numeric router uptime.
`/reboot` invokes `/bin/ndmc -c "system reboot"` only after the existing Telegram
confirmation flow succeeds. Commands are passed directly to `ndmc`; no shell or
chat-provided command text is executed.

The router clock and CA bundle must be valid for Telegram HTTPS. The package depends
on Entware `ca-bundle` and defaults `SSL_CERT_FILE` to
`/opt/etc/ssl/certs/ca-certificates.crt`; override it in `routerbot.env` if the local
bundle uses another path.

## Troubleshooting

To send logs to the local syslog daemon, set `export ROUTERBOT_LOG_TARGET='syslog'`
in `routerbot.env` and restart the service. Check the socket with `ls -l /dev/log`.
If your daemon uses another socket, set `ROUTERBOT_SYSLOG_SOCKET`. Look for
`routerbot` in the daemon's output, for example `logread | grep routerbot`
where available. See [logging settings](configuration.md#logging).

For temporary foreground diagnostics, stop the service first to avoid competing
pollers. Send a private `/status`, then press Ctrl+C and restart the service.

```sh
/opt/etc/init.d/S99routerbot stop
(
    . /opt/etc/routerbot/routerbot.env || exit 1
    export SSL_CERT_FILE="${SSL_CERT_FILE:-/opt/etc/ssl/certs/ca-certificates.crt}"
    export ROUTERBOT_LOG_TARGET=stderr RUST_LOG=info,routerbot_chat_telegram=debug
    /opt/bin/routerbot --config /opt/etc/routerbot/config.yaml
)
/opt/etc/init.d/S99routerbot start
```

Check `ndmc` independently with:

```sh
/bin/ndmc -c 'show system'
```

Uninstalling Routerbot removes package-owned files. Back up `config.yaml` and remove
`routerbot.env` manually if its secrets are no longer needed.

## Native DLNA refresh

The OPKG build includes `dlna-keenetic`. Enable the built-in Keenetic media
server first. Merge the following adapter and binding into your private config:

```yaml
adapters:
  library:
    kind: keenetic.dlna
    ndmc_path: /bin/ndmc
capabilities:
  media_index: library
```

The path defaults to `/bin/ndmc`. This binding does not grant reboot access.
After confirmation, `/rescan` invokes only `ndmc -c "dlna rescan"`. The
[CLI reference, section 3.20.7](https://docs.help.keenetic.com/cli/4.0/en/cli_manual_kn-1011.pdf#page=116)
distinguishes this request from a full database rebuild. The bot never requests
a full rebuild. A successful command does not establish that indexing finished.
Verify new media in a DLNA client on the target firmware.

For custom builds, select `dlna-keenetic` for media indexing and `keenetic`
for uptime and reboot. Use `--no-default-features` to omit device control.
In Rust, the `AdapterConfig::KeeneticDlna` variant now includes `ndmc_path`.
Existing YAML without the path remains valid.

### Opt-in firmware validation

Run this check on a test router with a disposable media library. Record the
router model and firmware version privately. The fixture tests verify command
arguments, exit status and known error markers. They cannot verify firmware
behavior.

1. Confirm an existing item is visible. Add a supported test file and verify
   it is still absent from the DLNA client before requesting a scan.
2. Send `/rescan` and confirm once. Check the router logs for a scan request
   and verify the existing item remains available while the new file appears.
   If automatic scanning intervenes or the logs do not identify the scan mode,
   record the incremental behavior as unverified.
3. On the test router, compare a known rejected request with a successful one.
   Under the service account, inspect the exit code and both output streams for
   `/bin/ndmc -c "dlna rescan"`. A nonzero exit or an `error[` marker in either
   stream must produce a failure. Redact any device details before sharing.
4. Treat a successful exit as command-level evidence only. Record any firmware
   that silently rejects requests and add a sanitized regression fixture before
   claiming support for it.

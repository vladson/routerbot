# Configuration

Routerbot configuration describes adapter instances and capability bindings.

Secrets must be read from environment variables or protected files. Sensitive values
must not be logged or rendered in debug output.

The current configuration boundary validates the top-level deployment shape:

- `bot.kind` must be `telegram`.
- `bot.mode` must be `long_polling`.
- `bot.token_env` must name an environment variable and must not contain a token value.
- `auth.allow_chats` contains signed Telegram chat identifiers and
  `auth.allow_users` contains unsigned Telegram user identifiers. A caller is
  allowed when either identifier matches; negative user identifiers are invalid.
- `adapters` contains typed, named adapter instances. The Keenetic runtime supports
  `transmission.rpc` and `keenetic.local`. The latter accepts an absolute `ndmc_path`
  and defaults to `/bin/ndmc`.
- `capabilities.downloads` must reference a `transmission.rpc` adapter.
- `capabilities.device` must reference a `keenetic.local` adapter.
- `capabilities.media_index` must reference a `keenetic.dlna` adapter.
- Environment-variable references are validated at parse time and resolved separately
  at runtime. Resolved values use redacted debug output.

The Keenetic example connects to Transmission over its local RPC endpoint and binds
device control to the router-local Keenetic CLI. Adapter implementations determine
the exact runtime operations; configuration never accepts arbitrary chat-provided
commands.

## Transmission

Select the protocol on each `transmission.rpc` adapter.

- Omit `protocol` or use `protocol: legacy` for Transmission 3.00 (RPC 16) on Keenetic.
- Use `protocol: json_rpc` for Transmission 4.1 (JSON-RPC 2.0, tested with 4.1.4).

Routerbot uses the selected protocol for every request. Both clients support magnet
and torrent URL additions, listing, stopping and removing downloads by stable hash.
Removal preserves local data unless the caller requests deletion and confirms it.
Both clients send HTTP Basic credentials in a sensitive header.

Example configuration files live under `examples/`.

The executable accepts `--config PATH`; otherwise it reads `ROUTERBOT_CONFIG` and
then falls back to `/opt/etc/routerbot/config.yaml`. Use `--check-config` to load the
file, resolve referenced secrets, and construct enabled adapters without contacting
Telegram. Transmission `username_env` and `password_env` must either both be set or
both be omitted.

## Run locally against k3s

Copy `examples/config.k3s.yaml` to a private path outside the repository. Set
`auth.allow_users` to a list containing your numeric Telegram user ID. The example
denies everyone until an allowlist is populated. Allowed users can modify downloads.

In one terminal, keep a loopback port forward open for the Transmission pod.
Replace the namespace and pod placeholders with the values for your cluster.

```sh
kubectl -n <namespace> port-forward pod/<pod> 19091:9091
```

In another terminal, load `ROUTERBOT_TELEGRAM_TOKEN`, `TRANSMISSION_USERNAME`
and `TRANSMISSION_PASSWORD` into the environment from a protected source.
Set `ROUTERBOT_CONFIG` to the private copy's path. The optional live test lists
downloads and prints only the count. The last command starts Telegram polling.

```sh
cargo run --bin routerbot -- --check-config
TRANSMISSION_ENDPOINT=http://127.0.0.1:19091/transmission/rpc \
  cargo test -p routerbot-adapter-transmission --test live -- --ignored --nocapture
cargo run --bin routerbot
```

Send `/downloads` in a private chat with the bot to verify the full path.

## Telegram Commands

The Telegram adapter supports:

```text
/start
/help
/status
/downloads
/add <magnet-or-http(s)-url>
/stop [download-id]
/remove <download-id> [--delete-data]
/rescan
/reboot
```

`/reboot` and `/remove <download-id> --delete-data` require confirmation through
inline buttons. `/downloads` shows five items per page and counts across the full list.
**Active** includes downloading and seeding even at zero speed. **Completed**
shows finished, non-seeding items. **All** also includes queued, paused, stopped
and failed downloads. Use **Prev**, **Next** or **Refresh** to update the same
message. Names that look identical after whitespace cleanup or truncation have a short
hash suffix for identification.

Use `/stop` to list active downloads. Only the requester can use the picker.
Tap **Stop 1** to immediately stop the first displayed torrent without deleting
its data. The bot checks that the selected hash is still downloading or seeding.
If it has disappeared or become inactive, run `/stop` again for a fresh list.

For direct `/stop <download-id>` and `/remove` commands, use the full hash from
Transmission or the `/add` response. Short suffixes are display-only.
Torrent file uploads are not yet supported.

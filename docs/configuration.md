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
  allowed in private chat when either identifier matches.
- `auth.groups` grants access to individual groups independently of private chats.
  See [Telegram groups](#telegram-groups) for migration and setup.
- `adapters` contains typed, named adapter instances. The Keenetic runtime supports
  `transmission.rpc` and `keenetic.local`. The latter accepts an absolute `ndmc_path`
  and defaults to `/bin/ndmc`.
- `capabilities.downloads` must reference a `transmission.rpc` adapter.
- `capabilities.device` must reference a `keenetic.local` adapter.
- `capabilities.media_index` accepts `keenetic.dlna` or `dlna.kubernetes`. Enable one target per bot.
  The corresponding adapter must be compiled into the binary or startup fails.
  See [Kubernetes media refresh](kubernetes.md#dlna-media-refresh).
- Environment-variable references are validated at parse time and resolved separately
  at runtime. Resolved values use redacted debug output.

The Keenetic example connects to Transmission over its local RPC endpoint and binds
device control to the router-local Keenetic CLI. Adapter implementations determine
the exact runtime operations; configuration never accepts arbitrary chat-provided
commands.

## Logging

Routerbot reads logging settings from the process environment at startup.

| Variable | Default | Use |
| --- | --- | --- |
| `RUST_LOG` | `info` | Use `warn` for quieter operation or `info,routerbot_chat_telegram=debug` for update and access decisions. |
| `ROUTERBOT_LOG_TARGET` | `stderr` | Use `syslog` on Unix for a local datagram socket. |
| `ROUTERBOT_SYSLOG_SOCKET` | `/dev/log` | Set the local socket path for syslog. Failed sends fall back to stderr. |

Startup reports the version, enabled permissions, whether socket bindings
are set and the number of configured groups. A polling start message means
an attempt has begun. Send `/status` privately at debug level to confirm receipt.
Polling failures distinguish network errors, token rejection, rate limiting
and competing pollers. Diagnostics omit message text, account IDs, credentials
and raw backend responses. Dependency logs are suppressed even at trace level.
CLI output and startup errors can still appear in the terminal.

## Transmission

Select the protocol on each `transmission.rpc` adapter.

- Omit `protocol` or use `protocol: legacy` for Transmission 3.00 (RPC 16) on Keenetic.
- Use `protocol: json_rpc` for Transmission 4.1 (JSON-RPC 2.0, tested with 4.1.4).

Routerbot uses the selected protocol for every request. Both clients accept
magnet links, torrent URLs and uploaded torrent metadata. They list, stop and
remove downloads by stable hash. Telegram asks for confirmation before removal.
Both clients send HTTP Basic credentials in a sensitive header.

Example configuration files live under `examples/`.

The executable accepts `--config PATH`; otherwise it reads `ROUTERBOT_CONFIG` and
then falls back to `/opt/etc/routerbot/config.yaml`. Use `--check-config` to load the
file, resolve referenced secrets, and construct enabled adapters without contacting
Telegram. Transmission `username_env` and `password_env` must either both be set or
both be omitted.

For HTTP 401, check both credential references and the account password.
For 403, check account permissions and RPC access rules. For 404, verify the
RPC path. A normal HTTP 409 session challenge is handled automatically.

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

## Telegram groups

**Migration** — Existing private permissions stay unchanged. Group IDs in
`auth.allow_chats` and users in the top-level `auth.allow_users` no longer
authorize group actions. Add an explicit entry under `auth.groups` for each
trusted group or supergroup. Use the discussion group ID for a linked channel.

1. In [BotFather](https://t.me/BotFather), select the bot with `/setjoingroups`
   and enable group joining. Use `/setprivacy` and verify **Enable** is selected.
   Add the bot as an ordinary member with permission to send messages. If you
   changed privacy mode, remove and re-add the bot. Telegram administrators
   receive all messages even with [privacy mode](https://core.telegram.org/bots/features#privacy-mode)
   enabled. Routerbot ignores group actions when its startup bot profile reports
   disabled privacy mode.
2. To identify the group, stop the existing poller temporarily. Send
   `/help@ExampleBot` using the actual bot username from each account you want
   to identify. On a trusted workstation with the token already in the
   environment, run the following once. It prints only the negative group ID
   and positive sender ID for matching commands. Keep these values private.

   ```sh
   python3 - <<'PY'
   import json, os, urllib.request
   base = "https://api.telegram.org/bot" + os.environ["ROUTERBOT_TELEGRAM_TOKEN"]
   with urllib.request.urlopen(base + "/getUpdates", timeout=15) as response:
       for update in json.load(response)["result"]:
           msg = update.get("message", {})
           chat = msg.get("chat", {})
           if (chat.get("type") in ("group", "supergroup")
                   and msg.get("text", "").startswith("/help@")
                   and "sender_chat" not in msg and "from" in msg):
               print(chat["id"], msg["from"]["id"])
   PY
   ```

3. Merge the relevant entry into the existing `auth` section. Replace these
   synthetic IDs. Each group must use exactly one access mode.

   ```yaml
   auth:
     groups:
       - chat_id: -1000000000001
         all_members: true
       - chat_id: -1000000000002
         allow_users: [101, 102]
   ```

   Both modes grant **every enabled command**, including stop, removal, rescan
   and reboot. In all-member mode Routerbot checks current membership on every
   command and button tap. If Telegram cannot verify membership, access is
   denied. Telegram [only guarantees this lookup for administrators](https://core.telegram.org/bots/api#getchatmember).
   If it fails for an ordinary bot, use explicit IDs. These grants are checked
   by sender ID without a membership lookup. Remove them when access should end.
4. Check the configuration with `routerbot --check-config --config PATH` and
   restart the poller. Send `/help@ExampleBot` from an authorized account and
   check that the reply lists addressed commands. Test a second member in
   all-member mode. With an explicit list, an unlisted sender should receive
   no reply. Bare `/help` and commands for other bots should also be ignored.

Use `/downloads@ExampleBot` to browse and `/add@ExampleBot <magnet-or-url>`
to add a download. Unsolicited documents, standalone magnets, ordinary replies,
anonymous administrators and channel posts are ignored. Only the requester can
confirm their action. **All group members can see commands and replies.**

## Telegram menu

**Private chat.** Tap **Start**. To reopen the controls, tap Telegram’s
**Menu** and select **Open Routerbot** (`/start`). At startup Routerbot adds
this shortcut to the private command list if missing. It keeps existing
private shortcuts or copies the current default list if no private list
exists. Later changes to the default list will not update that copy.
Language-specific or chat-specific menus may take precedence. If registration
fails or the list is full, `/start` still works.

**Group.** After [configuring access](#telegram-groups), send
`/start@ExampleBot` once with your bot’s username. Have someone with pin
permission pin the **Open Routerbot** reply. The bot needs no pin privileges.
Each tap creates a separate menu in the same group. Only the requester can
operate it, but everyone can read the replies. Use the original launcher
in each group. Forwarded controls are rejected.

Wait for the button to appear before pinning. Routerbot attaches it after
Telegram assigns the message ID. The launcher stays valid across restarts
even if Telegram omits the original keyboard. After rotating the bot token,
or when replacing an unsigned launcher from a preview build, send
`/start@ExampleBot` again and pin the new reply. If the button fails to
appear, repeat that setup step.

The menu shows only permitted actions. A caller with download access can
return to the menu even when the Help command is disabled.

- **Downloads** opens the existing browser. Select a download to stop or
  remove it. **‹ Menu** returns to the main controls.
- **Status** shows the current report. **Help** lists available commands.
- **Add** shows input instructions. In a group, tap **Copy add command**,
  paste the command, add a space and your link, then send it.
- **Rescan media** and **Reboot device** open confirmation prompts when
  those capabilities are available.

## Telegram Commands

`/start` opens the menu and `/help` lists permitted commands without contacting
the configured adapters. `/status` shows device uptime when
supported. Callers with download listing access also see counts by state and
free space for downloads.
A failed read marks that part of the report unavailable. The report excludes
torrent names, identifiers and backend error details.

The Telegram adapter supports:

```text
/start
/help
/status
/downloads
/add <magnet-or-http(s)-url>
/stop [download-id]
/remove [download-id] [--keep-data | --delete-data]
/rescan
/reboot
```

### Download storage

Tap **Status** or send `/status` to see the space available to Transmission.
Both legacy RPC on Keenetic and JSON-RPC on Kubernetes use the existing
Transmission connection. No storage mount, path setting or Kubernetes API
permission is needed by Routerbot.

```text
💾 Download storage
5.0 GiB free of 50.0 GiB
█████████░ 90.0% used
⚠️ Low disk space
```

**Download storage** covers the default download directory. **Incomplete
downloads** appears when Transmission stages unfinished files in a different
directory. The directories may share a filesystem, so do not add their figures.
Individual torrents may use other destinations. The numbers reflect the
filesystem as seen by Transmission and can differ from a PVC's requested size.

The percentage and bar show the share of capacity unavailable for new data,
including reserved space. At 10% free or less the report includes a warning.
Without a valid total, the bot shows free space alone and warns only at zero.
These warnings appear on request. They do not pause downloads or send alerts.

Routerbot makes one session query followed by one or two parallel space
queries, with a two-second timeout per stage. A failed reading shows as
unavailable while other results remain visible. Directory paths and backend
diagnostics stay out of chat. Backends without storage support omit this section.

### Add a torrent

In a private chat, send a `.torrent` document of up to 4 MiB or paste a BitTorrent magnet link as
a standalone message. Both start an add request immediately. You can still use
`/add` with a magnet or HTTP(S) URL. Ordinary text and standalone HTTP links
are ignored. Routerbot reads documents into memory and sends their metadata
directly to Transmission. It never opens a path supplied in a filename.

### Browse and stop downloads

`/downloads` shows five items per page and counts across the full list.
**Active** includes downloading and seeding even at zero speed. **Completed**
shows finished, non-seeding items from largest to smallest across all pages.
Items with unknown sizes appear last. **All** also includes queued, paused, stopped
and failed downloads. Use **Prev**, **Next** or **Refresh** to update the same
message. Names that look identical after whitespace cleanup or truncation have a short
hash suffix for identification.

The list and detail card show the selected files' expected size at completion.
If that figure is unavailable, Routerbot uses the total torrent size. The
amount of disk space recovered by deleting files can differ.

Tap a number to see the latest state and full hash for that torrent. **Stop**
immediately stops a downloading or seeding torrent. **Remove…** opens the
confirmation below for any state. Only permitted actions appear, and only the
person who opened the details can use those buttons. **Back to downloads**
returns to the same filter and page, or the last available page if the list shrank.

You can also use `/stop` to list active downloads. Only the requester can use the picker.
Tap **Stop 1** to immediately stop the first displayed torrent without deleting
its data. The bot checks that the selected hash is still downloading or seeding.
If it has disappeared or become inactive, run `/stop` again for a fresh list.

For direct `/stop <download-id>` and `/remove` commands, use the full hash from
Transmission or the `/add` response. Short suffixes are display-only.

### Remove downloads

**Changed default:** `/remove` now proposes deleting the downloaded files.
Use `/remove` to browse all downloads, including completed ones, or supply the
full hash. Verify the name and hash before choosing an action.

- **Delete torrent and files** permanently deletes the local data.
- **Remove torrent only · Keep files** removes the torrent from Transmission and leaves the files on disk.
- **Cancel** leaves both untouched.

Use `/remove --keep-data` or `/remove <download-id> --keep-data` to hide the
deletion option entirely. The previous `--delete-data` flag remains accepted.
Removal requires list and remove permissions. Only the requester can confirm.
The prompt expires after two minutes. `/reboot` also requires confirmation.

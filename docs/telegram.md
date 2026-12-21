# Telegram rollout for Routerbot 0.4.2

Routerbot polls Telegram from your own host. Choose one installation per bot
token. The bot needs outbound HTTPS and no inbound listener.

## Before startup

1. For a new bot, use `/newbot` in [BotFather](https://t.me/BotFather).
   Record the username and store the token in the installation's secret store.
   For an upgrade, keep the existing token, previous package or Helm revision,
   and a private backup of the current configuration.
2. Add your numeric user ID to `auth.allow_users` for private access. **Group
   access has changed.** Move trusted groups to [auth.groups](configuration.md#telegram-groups)
   before upgrading. Keep privacy mode enabled. Choosing all members permits
   every member to use every enabled group command, including reboot if enabled.
3. Check that the token has no webhook. Stop any previous poller before
   starting the replacement. Use a separate bot token for staging.

## Install one target

- **Keenetic** — Download the MIPS little-endian Entware package from the
  [release](https://github.com/vladson/routerbot/releases/tag/v0.4.2).
  Follow the [installation steps](keenetic.md#install). On upgrade, preserve
  the existing environment file and skip copying the example. For optional
  [VPN binding](keenetic.md#optional-telegram-vpn-binding), check the source
  address and device with `ip addr` and `ip rule show` before starting.
- **Kubernetes** — [Prepare the Secrets](kubernetes.md#prepare-configuration)
  and [install chart 0.4.2](kubernetes.md#install-and-verify). Check any
  image tag or digest override so it selects the intended release.

## Check access and recovery

Tap **Start** in private chat, then **Status**. With download access,
check **Downloads** and compare the reported free space with Transmission.
For each configured group, send `/start@ExampleBot` using the real username,
then pin the **Open Routerbot** reply. Check that an allowed member can open
Status and that a second member cannot operate the first member's controls.
Group replies are visible to everyone in the chat.

If checks fail, stop the replacement before restoring the previous poller.
On Keenetic restore the saved package and matching configuration. On Kubernetes
follow the [rollback instructions](kubernetes.md#upgrade-and-rollback).
Repeat the private and group checks after recovery.

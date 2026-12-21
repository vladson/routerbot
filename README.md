# 🤖 Routerbot

[![CI](https://github.com/vladson/routerbot/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/vladson/routerbot/actions/workflows/ci.yml)
[![Distribution](https://github.com/vladson/routerbot/actions/workflows/distribution.yml/badge.svg?branch=main)](https://github.com/vladson/routerbot/actions/workflows/distribution.yml)
[![Rust 2024](https://img.shields.io/badge/Rust-2024-292929?logo=rust)](Cargo.toml)
[![Telegram](https://img.shields.io/badge/Telegram-Setup-167DB1?logo=telegram&logoColor=white)](docs/telegram.md)

Routerbot lets you manage Transmission downloads and refresh a DLNA library
from Telegram. Run it on a Linux host, in Kubernetes, or on a Keenetic router
with Entware. It uses long polling, so it needs outbound access to Telegram
and no public webhook or inbound port.

## 🎛️ What you can do

| In Telegram | What happens |
| --- | --- |
| **Start** or `/start` | Open the [button menu](docs/configuration.md#telegram-menu). In groups, pin the reply to `/start@ExampleBot` using your bot’s username. |
| `/help` | See the commands enabled for you on this installation. |
| **Status** or `/status` | Check [download storage](docs/configuration.md#download-storage), download counts and, on a configured Keenetic router, uptime. |
| `/downloads` | Open **Completed** to see the largest finished downloads first. Tap a number to check size and details, stop an active torrent or choose **Remove**. |
| Send a magnet link or a `.torrent` file up to 4 MiB | Add it to Transmission immediately. Use `/add` for a magnet or HTTP(S) URL. |
| `/stop` | Pick an active download to stop without deleting files. |
| `/remove` | Choose a download and confirm whether to delete or keep its files. |
| `/rescan` | Confirm a media server restart on Kubernetes or a native DLNA rescan on Keenetic. |
| `/reboot` | Confirm a router reboot when local Keenetic device control is enabled. |

**Removal defaults to offering file deletion.** Choose **Keep files** at
confirmation or use `/remove --keep-data` to hide the deletion option.
See the [command guide](docs/configuration.md#telegram-commands) for direct
commands, filtering and confirmation behavior.

## 📦 Choose an installation

| Platform | Start here | Media refresh |
| --- | --- | --- |
| Kubernetes or k3s, Linux amd64 and arm64 | [Helm installation](docs/kubernetes.md) | Restart one configured Deployment or StatefulSet that scans on startup. Playback may be interrupted. |
| Keenetic with Entware, MIPS little-endian | [OPKG installation and CI artifact](docs/keenetic.md) | Ask the built-in DLNA service to rescan using `ndmc`. |
| Linux host | [Configuration guide](docs/configuration.md) and [minimal example](examples/config.linux.yaml) | Select the adapter features you need when building. |

Follow the [Telegram rollout guide](docs/telegram.md) for a new bot or an upgrade. Create a bot with [BotFather](https://t.me/BotFather),
protect its token, and add your numeric Telegram user ID to `auth.allow_users`.
Empty allowlists deny everyone. To share the bot, configure
[Telegram group access](docs/configuration.md#telegram-groups) separately.
Each trusted group can grant all enabled commands to every member or to selected
users. Run only one poller per token.
See [security considerations](docs/security.md).

## ☸️ Kubernetes quick start

The [chart](deploy/helm/routerbot) starts one non-root pod. By default it
mounts no Kubernetes API credentials and grants no workload permissions.

1. Choose an existing namespace and verify your kubectl context. Set
   `NAMESPACE` and `VALUES` to the namespace and the path to a private values
   file outside this checkout.
2. [Prepare the Secrets and configuration](docs/kubernetes.md#prepare-configuration).
   The chart defaults to the `token` key in the `routerbot-token` Secret.
   To add Transmission, adapt the [example values](examples/helm-values.yaml)
   with a pod-reachable RPC endpoint, the correct protocol and Secret references.
   Keep credentials out of Git and Helm values.
3. Optionally configure [DLNA refresh](docs/kubernetes.md#dlna-media-refresh).
   Managed access grants `get` and `patch` on a single named workload in the
   release namespace. The [DLNA example](examples/helm-dlna.yaml) uses placeholder names.
4. Stop the previous poller before installing the versioned chart.

```sh
kubectl config current-context
helm upgrade --install routerbot oci://ghcr.io/vladson/charts/routerbot \
  --namespace "$NAMESPACE" --values "$VALUES" \
  --version 0.4.2 --atomic --wait --timeout 5m
kubectl -n "$NAMESPACE" rollout status deployment/routerbot
```

**Verify the installation.** Send `/help` and `/status` from an allowed account,
then `/downloads` if Transmission is configured. These checks leave downloads
and workloads unchanged. Startup validation alone does not verify network access.
Avoid using `/rescan` as a health check because confirming it restarts the media server.

To pin a particular image manifest, set `image.digest` in your private values.
A digest takes precedence over `image.tag`. Update the digest on each upgrade.

See [versioned OCI installation](docs/kubernetes.md#install-and-verify) and
[upgrade and rollback](docs/kubernetes.md#upgrade-and-rollback).

## 🛠️ Build and test

Cargo features select which adapters ship. Configuration binds those adapters
to capabilities. A binding to an adapter missing from the binary fails startup.
The default build includes Telegram, Transmission and Keenetic device control.
The two DLNA features are independent.

For a minimal Linux build, copy the [Linux example](examples/config.linux.yaml)
to a private location, configure the allowlist and set `ROUTERBOT_TELEGRAM_TOKEN`
in the process environment. Set `CONFIG_FILE` to the private file path.

```sh
cargo build --locked --release -p routerbot --no-default-features \
  --features telegram,transmission
./target/release/routerbot --config "$CONFIG_FILE" --check-config
./target/release/routerbot --config "$CONFIG_FILE"
```

The minimal example enables help and status. Add the
[Transmission binding](docs/configuration.md#transmission) for downloads.
Add `dlna-k8s` for Kubernetes workload access or `dlna-keenetic` for native
media refresh. The `keenetic` feature controls local uptime and reboot support.

Run the workspace checks from the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --all --all-features
```

Read the [architecture](docs/architecture.md), [glossary](GLOSSARY.md) and
[development guide](docs/development.md) before contributing. Repository
documentation, code and review text are written in English.

## ⚖️ License

MIT OR Apache-2.0.

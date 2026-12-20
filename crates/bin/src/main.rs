//! Routerbot binary entry point.

mod logging;

use std::{ffi::OsString, path::PathBuf};

use anyhow::{Context, Result, bail};
use routerbot_app::CapabilityRegistry;
#[cfg(feature = "telegram")]
use routerbot_app::{AuthzService, CommandService};
use routerbot_config::{AdapterConfig, RouterbotConfig};
use routerbot_core::Permission;

const DEFAULT_CONFIG_PATH: &str = "/opt/etc/routerbot/config.yaml";

#[tokio::main]
async fn main() -> Result<()> {
    logging::init()?;
    let arguments = Arguments::parse(std::env::args_os().skip(1))?;
    if arguments.help {
        println!("{}", Arguments::usage());
        return Ok(());
    }
    if arguments.version {
        println!("routerbot {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let config_path = arguments.config_path();
    let config = RouterbotConfig::from_path(&config_path)
        .map_err(|error| match error {
            // YAML parser errors can quote entire lines, including accidental inline secrets.
            routerbot_config::ConfigError::Parse(source) => source.location().map_or_else(
                || anyhow::anyhow!("invalid configuration YAML"),
                |at| {
                    anyhow::anyhow!(
                        "invalid configuration YAML at line {}, column {}",
                        at.line(),
                        at.column()
                    )
                },
            ),
            other => anyhow::Error::new(other),
        })
        .with_context(|| format!("failed to load {}", config_path.display()))?;
    let secrets = config.resolve_secrets().context("failed to resolve configured secrets")?;
    let (registry, permissions) = build_registry(&config, &secrets)?;

    log::info!(
        "Routerbot {} configured, permissions={permissions:?}, Telegram address bound={}, interface bound={}, private access configured={}, groups={}",
        env!("CARGO_PKG_VERSION"),
        config.bot().bind_address().is_some(),
        config.bot().bind_interface().is_some(),
        !config.auth().allow_users().is_empty() || !config.auth().allow_chats().is_empty(),
        config.auth().groups().len()
    );
    if arguments.check_config {
        println!("Configuration is valid: {}", config_path.display());
        return Ok(());
    }

    run_telegram(config, secrets, registry, permissions).await
}

#[cfg_attr(not(all(feature = "transmission", feature = "keenetic")), allow(unused_variables))]
fn build_registry(
    config: &RouterbotConfig,
    secrets: &routerbot_config::ResolvedSecrets,
) -> Result<(CapabilityRegistry, Vec<Permission>)> {
    #[allow(unused_mut)]
    let mut registry = CapabilityRegistry::new();
    #[allow(unused_mut)]
    let mut permissions = vec![Permission::ViewHelp, Permission::ViewStatus];

    if let Some(name) = config.capabilities().downloads() {
        let adapter =
            config.adapters().get(name).context("validated download adapter is missing")?;
        let AdapterConfig::TransmissionRpc { endpoint, protocol, .. } = adapter else {
            bail!("download capability {name} is not a Transmission RPC adapter");
        };
        #[cfg(feature = "transmission")]
        {
            use routerbot_adapter_transmission::{
                JsonRpcAdapter, TransmissionCredentials, TransmissionRpcAdapter,
            };
            use routerbot_config::TransmissionProtocol;

            let credentials = secrets.transmission(name).and_then(|values| {
                values.username().zip(values.password()).map(|(username, password)| {
                    TransmissionCredentials::new(username.expose(), password.expose())
                })
            });
            let context = || format!("failed to construct Transmission adapter {name}");
            registry = match protocol {
                TransmissionProtocol::Legacy => registry.with_downloads(
                    TransmissionRpcAdapter::new(endpoint, credentials).with_context(context)?,
                ),
                TransmissionProtocol::JsonRpc => registry.with_downloads(
                    JsonRpcAdapter::new(endpoint, credentials).with_context(context)?,
                ),
            };
            permissions.extend([
                Permission::ListDownloads,
                Permission::AddTorrent,
                Permission::StopDownload,
                Permission::RemoveDownload,
            ]);
        }
        #[cfg(not(feature = "transmission"))]
        bail!("download capability {name} requires the transmission feature");
    }

    if let Some(name) = config.capabilities().device() {
        let adapter = config.adapters().get(name).context("validated device adapter is missing")?;
        let AdapterConfig::KeeneticLocal { ndmc_path } = adapter else {
            bail!("device capability {name} is not a local Keenetic adapter");
        };
        #[cfg(feature = "keenetic")]
        {
            registry = registry
                .with_device(routerbot_adapter_keenetic::KeeneticLocalAdapter::new(ndmc_path));
            permissions.push(Permission::RebootDevice);
        }
        #[cfg(not(feature = "keenetic"))]
        bail!("device capability {name} requires the keenetic feature");
    }

    if let Some(name) = config.capabilities().media_index() {
        registry = bind_media(config, name, &registry)?;
        permissions.push(Permission::RescanMedia);
    }
    if let Some(name) = config.capabilities().workload() {
        #[cfg(feature = "kubernetes")]
        {
            registry = registry.with_workload(cluster(config, name)?);
        }
        #[cfg(not(feature = "kubernetes"))]
        bail!("workload adapter {name} requires the kubernetes feature");
    }

    Ok((registry, permissions))
}

#[cfg_attr(not(any(feature = "dlna-k8s", feature = "dlna-keenetic")), allow(unused_variables))]
fn bind_media(
    config: &RouterbotConfig,
    name: &str,
    registry: &CapabilityRegistry,
) -> Result<CapabilityRegistry> {
    match config.adapters().get(name) {
        #[cfg(feature = "dlna-k8s")]
        Some(AdapterConfig::KubernetesDlna {
            kubernetes_adapter,
            namespace,
            workload_kind,
            workload_name,
        }) => {
            use routerbot_config::RolloutKind;
            use routerbot_core::{WorkloadKind, WorkloadTarget};
            let kind = match workload_kind {
                RolloutKind::Deployment => WorkloadKind::Deployment,
                RolloutKind::StatefulSet => WorkloadKind::StatefulSet,
            };
            let target = WorkloadTarget::new(kind, Some(namespace.clone()), workload_name)?;
            let adapter = routerbot_adapter_dlna_k8s::RolloutIndex::new(
                cluster(config, kubernetes_adapter)?,
                target,
            );
            Ok(registry.clone().with_media_index(adapter))
        }
        #[cfg(not(feature = "dlna-k8s"))]
        Some(AdapterConfig::KubernetesDlna { .. }) => {
            bail!("media index {name} requires the dlna-k8s feature")
        }
        #[cfg(feature = "dlna-keenetic")]
        Some(AdapterConfig::KeeneticDlna { ndmc_path }) => Ok(registry
            .clone()
            .with_media_index(routerbot_adapter_keenetic::KeeneticLocalAdapter::new(ndmc_path))),
        #[cfg(not(feature = "dlna-keenetic"))]
        Some(AdapterConfig::KeeneticDlna { .. }) => {
            bail!("media index {name} requires the dlna-keenetic feature")
        }
        _ => bail!("invalid media index adapter {name}"),
    }
}

#[cfg(feature = "kubernetes")]
fn cluster(
    config: &RouterbotConfig,
    name: &str,
) -> Result<routerbot_adapter_kubernetes::KubernetesAdapter> {
    use routerbot_adapter_kubernetes::{Credentials, KubernetesAdapter};
    use routerbot_config::KubernetesAuth;
    let credentials = match config.adapters().get(name) {
        Some(AdapterConfig::Kubernetes { authentication: KubernetesAuth::InCluster, .. }) => {
            Credentials::InCluster
        }
        Some(AdapterConfig::Kubernetes {
            authentication: KubernetesAuth::Kubeconfig,
            kubeconfig_path: Some(path),
        }) => Credentials::Kubeconfig(path.clone()),
        _ => bail!("invalid Kubernetes adapter {name}"),
    };
    Ok(KubernetesAdapter::new(credentials))
}

#[cfg(feature = "telegram")]
async fn run_telegram(
    config: RouterbotConfig,
    secrets: routerbot_config::ResolvedSecrets,
    registry: CapabilityRegistry,
    permissions: Vec<Permission>,
) -> Result<()> {
    use routerbot_chat_telegram::{TelegramAccessPolicy, TelegramAdapter};

    let mut access_policy = TelegramAccessPolicy::new(
        config.auth().allow_chats().iter().copied(),
        config.auth().allow_users().iter().copied(),
    );
    for group in config.auth().groups() {
        if group.all_members {
            access_policy.allow_all_members(group.chat_id);
        } else {
            access_policy.allow_group_users(group.chat_id, group.allow_users.iter().copied());
        }
    }
    let service = CommandService::new(registry, AuthzService::allow_permissions(permissions));
    TelegramAdapter::with_binding(
        secrets.bot_token().expose(),
        service,
        access_policy,
        config.bot().bind_address(),
        config.bot().bind_interface(),
    )
    .map_err(anyhow::Error::from_boxed)
    .context("failed to configure Telegram HTTP client")?
    .try_run_long_polling()
    .await
    .map_err(anyhow::Error::msg)?;
    Ok(())
}

#[cfg(not(feature = "telegram"))]
async fn run_telegram(
    _config: RouterbotConfig,
    _secrets: routerbot_config::ResolvedSecrets,
    _registry: CapabilityRegistry,
    _permissions: Vec<Permission>,
) -> Result<()> {
    bail!("the configured Telegram runtime requires the telegram feature")
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Arguments {
    config: Option<PathBuf>,
    check_config: bool,
    help: bool,
    version: bool,
}

impl Arguments {
    fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut parsed = Self::default();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            match argument.to_str() {
                Some("--config") => {
                    let path = arguments.next().context("--config requires a path")?;
                    parsed.config = Some(PathBuf::from(path));
                }
                Some("--check-config") => parsed.check_config = true,
                Some("--help" | "-h") => parsed.help = true,
                Some("--version" | "-V") => parsed.version = true,
                Some(value) => bail!("unknown argument: {value}"),
                None => bail!("arguments must be valid Unicode, except for config paths"),
            }
        }
        Ok(parsed)
    }

    fn config_path(&self) -> PathBuf {
        self.config.clone().unwrap_or_else(|| {
            std::env::var_os("ROUTERBOT_CONFIG")
                .map_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH), PathBuf::from)
        })
    }

    const fn usage() -> &'static str {
        "Usage: routerbot [--config PATH] [--check-config] [--help] [--version]"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_runtime_arguments() {
        let arguments = Arguments::parse([
            OsString::from("--config"),
            OsString::from("routerbot.yaml"),
            OsString::from("--check-config"),
        ])
        .unwrap();
        assert_eq!(arguments.config, Some(PathBuf::from("routerbot.yaml")));
        assert!(arguments.check_config);
    }

    #[test]
    fn rejects_unknown_argument() {
        assert!(Arguments::parse([OsString::from("--unknown")]).is_err());
    }
}

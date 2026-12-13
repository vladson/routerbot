//! Namespaced Kubernetes workload control. No discovery or pod access is required.
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use kube::{
    Api, Client, Config,
    api::{ApiResource, DynamicObject, GroupVersionKind, Patch, PatchParams},
    config::{KubeConfigOptions, Kubeconfig},
};
use routerbot_app::{AppError, BoxFuture, WorkloadControl};
use routerbot_core::{WorkloadKind, WorkloadStatus, WorkloadTarget};
use serde_json::{Value, json};
use tokio::{sync::OnceCell, time::timeout};

const TIMEOUT: Duration = Duration::from_secs(15);

/// The only credential source the client may use.
pub enum Credentials {
    /// Projected pod service account.
    InCluster,
    /// Explicit operator-provided file, using its current context.
    Kubeconfig(PathBuf),
}

/// Lazily initializes the client so configuration checks remain offline.
pub struct KubernetesAdapter {
    credentials: Credentials,
    client: OnceCell<Client>,
}

fn rejected(reason: &'static str) -> AppError {
    AppError::WorkloadRejected { reason }
}

fn api_error(error: &kube::Error) -> AppError {
    let code = if let kube::Error::Api(status) = error { status.code } else { 0 };
    rejected(match code {
        401 | 403 => "Kubernetes denied access. Check the workload permissions.",
        404 => "Workload not found. Check the configured target.",
        409 => "Workload changed. Check its rollout before retrying.",
        _ => "Kubernetes request failed. Check the workload before retrying.",
    })
}

impl KubernetesAdapter {
    /// Constructs an adapter without reading credentials or contacting a cluster.
    #[must_use]
    pub const fn new(credentials: Credentials) -> Self {
        Self { credentials, client: OnceCell::const_new() }
    }

    async fn connect(&self) -> Result<Client, AppError> {
        let invalid = |_| rejected("Check the configured Kubernetes credentials.");
        let config = match &self.credentials {
            Credentials::InCluster => Config::incluster().map_err(invalid)?,
            Credentials::Kubeconfig(path) => {
                let file = Kubeconfig::read_from(path)
                    .map_err(|_| rejected("Check the kubeconfig file."))?;
                Config::from_custom_kubeconfig(file, &KubeConfigOptions::default())
                    .await
                    .map_err(|_| rejected("Check the kubeconfig context."))?
            }
        };
        Client::try_from(config).map_err(|_| rejected("Check Kubernetes client configuration."))
    }

    async fn read(
        &self,
        target: &WorkloadTarget,
    ) -> Result<(Api<DynamicObject>, DynamicObject), AppError> {
        let client = self.client.get_or_try_init(|| self.connect()).await?;
        let kind = match target.kind() {
            WorkloadKind::Deployment => "Deployment",
            WorkloadKind::StatefulSet => "StatefulSet",
        };
        let resource = ApiResource::from_gvk(&GroupVersionKind::gvk("apps", "v1", kind));
        let namespace = target.namespace().unwrap_or_else(|| client.default_namespace());
        let api = Api::namespaced_with(client.clone(), namespace, &resource);
        let object = api.get(target.name()).await.map_err(|e| api_error(&e))?;
        Ok((api, object))
    }

    async fn restart(&self, target: &WorkloadTarget) -> Result<(), AppError> {
        let (api, object) = self.read(target).await?;
        if let Some(reason) = blocked(target.kind(), &object) {
            return Err(rejected(reason));
        }
        let version = object
            .metadata
            .resource_version
            .ok_or_else(|| rejected("Missing workload version."))?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| rejected("Invalid system clock."))?
            .as_nanos()
            .to_string();
        // Matching resourceVersion prevents another update between GET and PATCH.
        let patch = json!({
            "metadata": {"resourceVersion": version},
            "spec": {"template": {"metadata": {"annotations": {"routerbot.dev/restarted-at": timestamp}}}}
        });
        api.patch(target.name(), &PatchParams::default(), &Patch::Merge(patch))
            .await
            .map_err(|e| api_error(&e))?;
        Ok(())
    }
}

fn count(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn blocked(kind: WorkloadKind, object: &DynamicObject) -> Option<&'static str> {
    let spec = &object.data["spec"];
    let status = &object.data["status"];
    let desired = count(&spec["replicas"]).unwrap_or_default();
    if desired == 0 {
        return Some("Workload has no desired replicas.");
    }
    if spec["paused"] == true {
        return Some("Deployment is paused.");
    }
    if kind == WorkloadKind::StatefulSet {
        let strategy = &spec["updateStrategy"];
        if strategy["type"] == "OnDelete"
            || count(&strategy["rollingUpdate"]["partition"]).is_some_and(|n| n > 0)
        {
            return Some("StatefulSet does not allow a complete automatic rollout.");
        }
    }
    let observed = status["observedGeneration"].as_i64();
    if object.metadata.deletion_timestamp.is_some()
        || observed.is_none()
        || observed != object.metadata.generation
        || ["replicas", "readyReplicas", "updatedReplicas", "availableReplicas"]
            .iter()
            .any(|key| count(&status[key]) != Some(desired))
        || (kind == WorkloadKind::StatefulSet
            && status["currentRevision"] != status["updateRevision"])
    {
        return Some("Workload is updating or unavailable. Try again when ready.");
    }
    None
}

impl WorkloadControl for KubernetesAdapter {
    fn restart_workload(&self, target: WorkloadTarget) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            timeout(TIMEOUT, self.restart(&target)).await.map_err(|_| {
                rejected("Restart request timed out. Check the workload before retrying.")
            })?
        })
    }

    fn workload_status(
        &self,
        target: WorkloadTarget,
    ) -> BoxFuture<'_, Result<WorkloadStatus, AppError>> {
        Box::pin(async move {
            let (_, object) = timeout(TIMEOUT, self.read(&target))
                .await
                .map_err(|_| rejected("Workload status timed out."))??;
            let desired_replicas = count(&object.data["spec"]["replicas"]);
            let ready_replicas = count(&object.data["status"]["readyReplicas"]);
            let available_replicas = count(&object.data["status"]["availableReplicas"]);
            // Serving capacity is independent of the controller's update strategy.
            let available = object.metadata.deletion_timestamp.is_none()
                && desired_replicas.is_some_and(|desired| {
                    desired > 0
                        && ready_replicas.is_some_and(|n| n >= desired)
                        && available_replicas.is_some_and(|n| n >= desired)
                });
            let message = blocked(target.kind(), &object).map(str::to_owned);
            Ok(WorkloadStatus { target, desired_replicas, ready_replicas, available, message })
        })
    }
}

#[cfg(test)]
mod tests;

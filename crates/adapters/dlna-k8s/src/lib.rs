//! Trigger a startup scan by restarting one configured media server.
use routerbot_adapter_kubernetes::KubernetesAdapter;
use routerbot_app::{AppError, BoxFuture, MediaIndexControl, WorkloadControl};
use routerbot_core::{MediaRescanResult, WorkloadTarget};

/// A media server configured to scan its library when a pod starts.
pub struct RolloutIndex {
    cluster: KubernetesAdapter,
    target: WorkloadTarget,
}

impl RolloutIndex {
    /// Binds an operator-selected workload. Callers cannot override the target.
    #[must_use]
    pub const fn new(cluster: KubernetesAdapter, target: WorkloadTarget) -> Self {
        Self { cluster, target }
    }
}

impl MediaIndexControl for RolloutIndex {
    fn restarts_server(&self) -> bool {
        true
    }

    fn rescan(&self) -> BoxFuture<'_, Result<MediaRescanResult, AppError>> {
        Box::pin(async move {
            self.cluster.restart_workload(self.target.clone()).await?;
            Ok(MediaRescanResult::triggered("Kubernetes accepted the media server restart."))
        })
    }
}

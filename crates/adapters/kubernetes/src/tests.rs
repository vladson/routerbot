use super::*;
use http::{Request, Response};
use http_body_util::BodyExt;
use kube::client::Body;
use std::convert::Infallible;

fn healthy() -> Value {
    json!({
        "metadata":{"generation":3,"resourceVersion":"123"},
        "spec":{"replicas":1},
        "status":{"observedGeneration":3,"replicas":1,"readyReplicas":1,"updatedReplicas":1,"availableReplicas":1,"currentRevision":"a","updateRevision":"a"}
    })
}

#[test]
fn blocks_ineffective_and_in_progress_rollouts() {
    for (path, value) in [
        ("/spec/replicas", json!(0)),
        ("/status/observedGeneration", json!(2)),
        ("/status/readyReplicas", json!(0)),
        ("/status/updateRevision", json!("new")),
    ] {
        let mut obj = healthy();
        *obj.pointer_mut(path).unwrap() = value;
        assert!(
            blocked(WorkloadKind::StatefulSet, &serde_json::from_value(obj).unwrap()).is_some()
        );
    }
    for strategy in [json!({"type":"OnDelete"}), json!({"rollingUpdate":{"partition":1}})] {
        let mut obj = healthy();
        obj["spec"]["updateStrategy"] = strategy;
        assert!(
            blocked(WorkloadKind::StatefulSet, &serde_json::from_value(obj).unwrap()).is_some()
        );
    }
    let mut obj = healthy();
    obj["spec"]["paused"] = json!(true);
    assert!(blocked(WorkloadKind::Deployment, &serde_json::from_value(obj).unwrap()).is_some());
}

fn mock(plural: &'static str, code: u16, fixture: Value) -> KubernetesAdapter {
    let svc = tower::service_fn(move |req: Request<Body>| {
        let mut data = fixture.clone();
        async move {
            assert_eq!(
                req.uri().path(),
                format!("/apis/apps/v1/namespaces/example/{plural}/indexer")
            );
            let mut response = Response::builder();

            if req.method() == "PATCH" {
                assert_eq!(req.headers()["content-type"], "application/merge-patch+json");
                let bytes = req.into_body().collect().await.unwrap().to_bytes();
                let patch: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(patch["metadata"]["resourceVersion"], "123");
                assert!(
                patch["spec"]["template"]["metadata"]["annotations"]["routerbot.dev/restarted-at"]
                    .is_string()
            );
                if code != 200 {
                    response = response.status(code);
                    data = json!({"kind":"Status","apiVersion":"v1","status":"Failure","message":"backend details","code":code});
                }
            } else {
                assert_eq!(req.method(), "GET");
            }
            Ok::<_, Infallible>(response.body(Body::from(data.to_string().into_bytes())).unwrap())
        }
    });
    let adapter = KubernetesAdapter::new(Credentials::InCluster);
    assert!(adapter.client.set(Client::new(svc, "other")).is_ok());
    adapter
}

#[tokio::test]
async fn scopes_reads_and_versioned_patches_to_both_workload_kinds() {
    for (kind, plural) in
        [(WorkloadKind::Deployment, "deployments"), (WorkloadKind::StatefulSet, "statefulsets")]
    {
        let target = WorkloadTarget::new(kind, Some("example".into()), "indexer").unwrap();
        let adapter = mock(plural, 200, healthy());
        assert!(adapter.workload_status(target.clone()).await.unwrap().available);
        adapter.restart_workload(target.clone()).await.unwrap();
        for (code, expected) in [(403, "denied"), (409, "changed")] {
            let error = mock(plural, code, healthy())
                .restart_workload(target.clone())
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("backend details"));
        }
    }
}

#[tokio::test]
async fn serving_capacity_is_independent_of_restart_eligibility() {
    for (kind, plural) in
        [(WorkloadKind::Deployment, "deployments"), (WorkloadKind::StatefulSet, "statefulsets")]
    {
        let mut data = healthy();
        match kind {
            WorkloadKind::Deployment => data["spec"]["paused"] = json!(true),
            WorkloadKind::StatefulSet => {
                data["spec"]["updateStrategy"] = json!({"type":"OnDelete"});
            }
        }
        let target = WorkloadTarget::new(kind, Some("example".into()), "indexer").unwrap();
        let adapter = mock(plural, 200, data.clone());
        let status = adapter.workload_status(target.clone()).await.unwrap();
        assert!(status.available);
        assert!(status.message.is_some());
        assert!(adapter.restart_workload(target.clone()).await.is_err());

        data["status"]["availableReplicas"] = json!(0);
        assert!(!mock(plural, 200, data).workload_status(target).await.unwrap().available);
    }
}

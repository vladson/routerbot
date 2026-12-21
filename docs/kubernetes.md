# Running Routerbot on Kubernetes

The chart runs one long-polling Telegram bot per release. It needs outbound
access to Telegram, DNS and any configured Transmission endpoint. It creates
no Service, Ingress or persistent storage. API access is off by default. The
image includes Telegram and Transmission. Router-local commands are unavailable.

## Diagnostics

The container writes to stderr. Read the log with
`kubectl -n "$NAMESPACE" logs deployment/routerbot --tail=100`.
To diagnose access decisions, set `logFilter: "info,routerbot_chat_telegram=debug"`
in your values and upgrade the release. Clear it to restore the info default.
See [logging settings](configuration.md#logging).

## Prepare configuration

Use Helm 3 and an existing namespace. Store private files outside the checkout.
The following examples use the current kubectl context. Verify it before making
changes. Set `NAMESPACE` to your chosen namespace and `TOKEN_FILE` to a protected
file containing just the bot token, without a trailing newline.

```sh
kubectl config current-context
kubectl -n "$NAMESPACE" create secret generic routerbot-token \
  --from-file=token="$TOKEN_FILE"
```

Skip creation if an existing Secret already holds the token. Set
`secretEnv.ROUTERBOT_TELEGRAM_TOKEN.name` and `.key` to reference it.
Never pass raw credentials through Helm. Release values and rendered manifests
are stored in the cluster.

Choose one configuration source in a private values file. Set `VALUES` to its path.

* **Generated ConfigMap** — supply non-sensitive settings under `config`.
  Defaults deny all callers. [Example values](../examples/helm-values.yaml)
  include an intentionally invalid host. Replace it with the Transmission RPC
  URL reachable from a pod. Select `legacy` or `json_rpc` as described in
  [configuration](configuration.md). Set `config.auth.allow_users` to numeric
  Telegram user IDs. Configure [group access](configuration.md#telegram-groups)
  separately under `config.auth.groups`.
* **Existing ConfigMap** — set `existingConfigMap` to its name.
* **Existing Secret** — set `existingSecret` to its name. Prefer this when
  identifiers and endpoints must stay out of Helm release values.

Existing sources must contain the complete [application configuration](configuration.md)
under `config.yaml`. They replace the generated file. All referenced objects must
exist in the release namespace. Map each environment variable used by the file
to a Secret key. For example, a private values file can contain just these references:

```yaml
existingSecret: bot-settings
secretEnv:
  ROUTERBOT_TELEGRAM_TOKEN: {name: routerbot-token, key: token}
  RPC_USERNAME: {name: rpc-credentials, key: username}
  RPC_PASSWORD: {name: rpc-credentials, key: password}
```

The file inside `bot-settings` must use the matching `token_env`, `username_env`
and `password_env` names. Omit RPC references for unauthenticated endpoints.
To create the settings Secret from a complete file, use
`kubectl -n "$NAMESPACE" create secret generic bot-settings --from-file=config.yaml="$CONFIG_FILE"`.

### Use a custom token variable

Helm merges `secretEnv` with the chart defaults. If you change `bot.token_env`
to `BOT_TOKEN`, set the default entry to `null` so Kubernetes won't also require
the unused `routerbot-token` Secret.

```yaml
config:
  bot:
    token_env: BOT_TOKEN
secretEnv:
  ROUTERBOT_TELEGRAM_TOKEN: null
  BOT_TOKEN: {name: custom-token, key: token}
```

For an existing ConfigMap or Secret, set `bot.token_env` in its `config.yaml`
and apply only the `secretEnv` changes to your Helm values.

## Install and verify

Stop any local instance using this token before starting the release. Ensure
there is no webhook or other release using the same token. Recreate upgrades
stop the old pod first, so expect a short interruption. Pending confirmations
are process-local and expire on restart.

For a published version, install the matching chart and image together:

```sh
helm upgrade --install routerbot oci://ghcr.io/vladson/charts/routerbot \
  --version 0.4.2 -n "$NAMESPACE" -f "$VALUES" --atomic --wait --timeout 5m
kubectl -n "$NAMESPACE" rollout status deployment/routerbot
```

Before a tagged release, use the chart from the checkout and a published main
commit. Set `COMMIT` to its full Git SHA.

```sh
helm upgrade --install routerbot ./deploy/helm/routerbot \
  --set-string image.tag="sha-$COMMIT" -n "$NAMESPACE" -f "$VALUES" \
  --atomic --wait --timeout 5m
```

Override `image.repository` for a mirror. Set `image.digest` to pin an exact
manifest digest. It takes precedence over the tag. For private registries,
set `imagePullSecrets` to a list of objects with a `name` field.

The init container runs `--check-config` offline. Kubernetes restarts a failed
process. A running pod alone does not establish connectivity. From an authorized
private chat, send `/help` to verify polling, then `/downloads` to verify the RPC
connection if configured. Neither command modifies downloads. For startup errors,
inspect `kubectl -n "$NAMESPACE" logs deployment/routerbot -c check-config` privately.

## Upgrade and rollback

Repeat the install command with the new version. Changes to generated configuration
trigger a rollout. After rotating a referenced Secret or ConfigMap, restart with
`kubectl -n "$NAMESPACE" rollout restart deployment/routerbot` and repeat verification.
Keep the previous external configuration available. Helm cannot restore it.

```sh
helm history routerbot -n "$NAMESPACE"
helm rollback routerbot "$REVISION" -n "$NAMESPACE" --wait
```

If the first installation fails after startup, uninstall the release with
`helm uninstall routerbot -n "$NAMESPACE" --wait` and verify the pod has stopped
before restarting the previous poller.

## Build and publish

```sh
docker build -t routerbot:smoke .
ruby scripts/check-distribution.rb routerbot:smoke
```

Pull requests build and test native amd64 and arm64 images without publishing.
A push to main publishes the validated images to GHCR under `sha-<commit>`.
After both CI and distribution succeed on main, tag the same commit (for example, `v0.4.2`).
Keep the workspace version, chart version and appVersion aligned. The tag workflow
promotes the published image to `0.4.2` and pushes the matching chart to the
`charts` repository. For forks, update the default image repository before publishing.

Check visibility for **both** packages after their first push. Set visibility to
public in GitHub Packages and verify anonymous image and chart pulls before
announcing a release. Publishing uses the workflow token only. Cluster access
stays with the operator.

## Controlling other workloads

The `kubernetes` Cargo feature enables the workload adapter. Bind
`capabilities.workload` to an adapter of kind `kubernetes`. Choose
`authentication: in_cluster` for projected credentials or `authentication: kubeconfig`
with an absolute `kubeconfig_path` to use the current context of a trusted file.
Only use operator-controlled files because kubeconfig can specify credential
helpers. Configuration checking validates the binding offline. The first request
loads the selected credentials without falling back to the workstation context.

Grant only `get` and `patch` on the named apps/v1 workload in its namespace.
Kubernetes RBAC cannot limit patch access to one annotation. Treat access to
this workload as privileged. The client checks readiness and rollout strategy
then uses the observed resource version to reject concurrent changes.

## DLNA media refresh

The published image includes the `dlna-k8s` feature. Enable it by binding
`capabilities.media_index` to a `dlna.kubernetes` adapter as shown in
[the synthetic example](../examples/helm-dlna.yaml). Combine that file with your
private values, replacing the namespace, name and kind. Both `Deployment` and
`StatefulSet` are supported. No separate workload binding is required.

- `workloadAccess.mode: disabled` is the default. No Kubernetes credentials are mounted.
- `managed` creates a dedicated ServiceAccount, Role and RoleBinding in the
  release namespace. With generated config the target comes from the media
  binding. With an existing config object set `workloadAccess.workloadKind`
  and `workloadAccess.workloadName` to the same target as in the private file.
- `external` uses `workloadAccess.serviceAccountName` in the release namespace.
  For cross-namespace access the operator creates the Role and RoleBinding
  in the target namespace and binds that ServiceAccount.

Both enabled modes mount projected credentials only in the main container.
Check that the media server actually scans at startup. After requester confirmation,
`/rescan` changes the `routerbot.dev/restarted-at` pod template annotation.
This can interrupt playback. A successful reply means the API accepted the
restart. It does not verify indexing. Paused, unavailable, updating, scaled-down,
partitioned and OnDelete targets are skipped. No pods are deleted directly.

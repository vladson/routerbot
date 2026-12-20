{{- define "routerbot.labels" -}}
app.kubernetes.io/name: routerbot
app.kubernetes.io/instance: {{ .Release.Name | quote }}
{{- end }}

{{- define "routerbot.container" -}}
{{- $image := .Values.image -}}
{{- if $image.digest }}
image: {{ printf "%s@%s" $image.repository $image.digest | quote }}
{{- else }}
image: {{ printf "%s:%s" $image.repository ($image.tag | default .Chart.AppVersion) | quote }}
{{- end }}
imagePullPolicy: {{ $image.pullPolicy }}
securityContext:
  allowPrivilegeEscalation: false
  readOnlyRootFilesystem: true
  capabilities:
    drop: ["ALL"]
resources:
  {{- toYaml .Values.resources | nindent 2 }}
volumeMounts:
  {{- if and (not .init) (ne .Values.workloadAccess.mode "disabled") }}
  - name: api-credentials
    mountPath: /var/run/secrets/kubernetes.io/serviceaccount
    readOnly: true
  {{- end }}
  - name: config
    mountPath: /etc/routerbot
    readOnly: true
env:
  {{- with .Values.logFilter }}
  {{- if hasKey $.Values.secretEnv "RUST_LOG" }}
  {{- fail "configure only one of logFilter and secretEnv.RUST_LOG" }}
  {{- end }}
  - name: RUST_LOG
    value: {{ . | quote }}
  {{- end }}
  {{- range $name, $source := .Values.secretEnv }}
  - name: {{ $name | quote }}
    valueFrom:
      secretKeyRef:
        name: {{ required "secretEnv entries require a Secret name" $source.name | quote }}
        key: {{ required "secretEnv entries require a key" $source.key | quote }}
  {{- end }}
{{- end }}

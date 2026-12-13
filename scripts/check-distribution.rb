#!/usr/bin/env ruby
# Exercise all chart configuration sources with synthetic inputs only.
require "open3"
require "tempfile"
require "yaml"

chart = "deploy/helm/routerbot"
def run(*args)
  output, status = Open3.capture2(*args)
  abort "Failed: #{args.join(' ')}" unless status.success?
  output
end

def render(chart, *options)
  YAML.load_stream(run("helm", "template", "smoke", chart, *options))
end

def validate_config(text)
  Tempfile.create(["routerbot", ".yaml"]) do |file|
    file.write(text)
    file.flush
    file.chmod(0644)
    env = %w[ROUTERBOT_TELEGRAM_TOKEN RPC_USERNAME RPC_PASSWORD].to_h { |key| [key, "fixture"] }
    if ARGV.empty?
      run(env, "target/debug/routerbot", "--config", file.path, "--check-config")
    else
      run("docker", "run", "--rm", "--network=none", "--read-only", "--cap-drop=ALL",
          "--security-opt=no-new-privileges", "-v", "#{file.path}:/config.yaml:ro",
          *env.flat_map { |k,v| ["-e", "#{k}=#{v}"] }, ARGV.first,
          "--config", "/config.yaml", "--check-config")
    end
  end
end

puts run("helm", "lint", "--strict", chart)
config, deployment = render(chart)
validate_config(config.fetch("data").fetch("config.yaml"))
spec = deployment.fetch("spec")
raise unless spec["replicas"] == 1 && spec.dig("strategy", "type") == "Recreate"
pod = spec.fetch("template").fetch("spec")
raise unless pod["automountServiceAccountToken"] == false
raise unless pod.dig("securityContext", "runAsNonRoot")
raise unless pod.fetch("initContainers").first.fetch("args").include?("--check-config")
(pod.fetch("initContainers") + pod.fetch("containers")).each do |container|
  security = container.fetch("securityContext")
  raise unless security["readOnlyRootFilesystem"] && security["allowPrivilegeEscalation"] == false
  raise unless security.dig("capabilities", "drop") == ["ALL"]
  raise unless container.fetch("volumeMounts").first["readOnly"]
end

custom_config, custom_deployment = render(chart, "--set", "config.bot.token_env=BOT_TOKEN",
  "--set", "secretEnv.ROUTERBOT_TELEGRAM_TOKEN=null",
  "--set", "secretEnv.BOT_TOKEN.name=custom-token,secretEnv.BOT_TOKEN.key=token")
raise unless YAML.safe_load(custom_config["data"]["config.yaml"]).dig("bot", "token_env") == "BOT_TOKEN"
custom_pod = custom_deployment.fetch("spec").fetch("template").fetch("spec")
%w[initContainers containers].each do |group|
  env = custom_pod.fetch(group).first.fetch("env")
  raise unless env.map { |entry| entry["name"] } == ["BOT_TOKEN"]
  raise unless env.first.dig("valueFrom", "secretKeyRef") == {"name" => "custom-token", "key" => "token"}
end

{"existingConfigMap" => ["configMap", "name"], "existingSecret" => ["secret", "secretName"]}.each do |key, path|
  resources = render(chart, "--set", "#{key}=external")
  raise unless resources.size == 1 && resources.first["kind"] == "Deployment"
  raise unless resources.first.dig("spec", "template", "spec", "volumes", 0, *path) == "external"
end
_, error, status = Open3.capture3("helm", "template", "smoke", chart, "--set",
                                 "existingConfigMap=a,existingSecret=b")
raise if status.success? || !error.include?("choose only one")

config, deployment = render(chart, "-f", "examples/helm-values.yaml")
validate_config(config.fetch("data").fetch("config.yaml"))
container = deployment.dig("spec", "template", "spec", "containers", 0)
raise unless container.fetch("env").all? { |e| e.dig("valueFrom", "secretKeyRef", "key") }
raise unless container.fetch("env").size == 3
puts "Chart and configuration checks passed."

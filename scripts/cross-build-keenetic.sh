#!/usr/bin/env bash
set -euo pipefail

readonly target="mipsel-unknown-linux-musl"
readonly package_arch="mipsel-3.4_kn"
readonly project_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly version="$(awk -F '"' '/^version =/ { print $2; exit }' "${project_root}/Cargo.toml")"
readonly binary="${project_root}/target/${target}/release/routerbot"
readonly output_dir="${project_root}/dist"
readonly package="${output_dir}/routerbot_${version}_${package_arch}.ipk"

if ! command -v cross >/dev/null 2>&1; then
    echo "cross 0.2.5 is required; install it with: cargo install cross --version 0.2.5 --locked" >&2
    exit 1
fi

if ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
    echo "Docker must be installed and running." >&2
    exit 1
fi

cd "${project_root}"
readonly features="telegram,transmission,keenetic,dlna-keenetic,json-state"
readonly toolchain="nightly-2026-12-01"
readonly args=(--locked --release --target "${target}" --no-default-features
    --features "${features}" --package routerbot -Zbuild-std=std,panic_abort)

# Check the same target and features as the package, and propagate tree failures.
deps="$(cargo tree --locked --package routerbot --target "${target}" \
    --no-default-features --features "${features}" --edges normal,build --prefix none)"
if grep -Eq '^(ring|kube|kube-client|k8s-openapi|routerbot-adapter-kubernetes|routerbot-adapter-dlna-k8s) ' <<<"${deps}"; then
    echo "The Keenetic build must exclude ring and Kubernetes dependencies." >&2
    exit 1
fi

# Tier 3 musl needs rust-src and the cross image's C startup objects.
export OPENSSL_STATIC=1
# rustc passes -nodefaultlibs. Link GCC's integer helpers after the native
# archives so vendored OpenSSL can resolve __ucmpdi2 on 32-bit MIPS.
export RUSTFLAGS="-C target-feature=+crt-static -C link-self-contained=no -C relocation-model=static -C link-arg=-lgcc"
cross "+${toolchain}" build "${args[@]}"
file "${binary}" | grep -Eq 'ELF 32-bit LSB.*MIPS.*statically linked'
# Cross 0.2.5 consumes --version even after --. Exercise the exact binary
# being packaged with the pinned image's runner, without credentials or network.
image="$(awk -F '"' '/^\[target\./ { selected = ($0 == "[target.mipsel-unknown-linux-musl]") }
    selected && /^image =/ { print $2; exit }' Cross.toml)"
docker run --rm --network none --entrypoint /qemu-runner \
    -v "${binary}:/routerbot:ro" "${image}" mipsel /routerbot --version \
    | grep -Fx "routerbot ${version}"

readonly stage="$(mktemp -d "${TMPDIR:-/tmp}/routerbot-ipk.XXXXXX")"
trap 'rm -rf "${stage}"' EXIT
mkdir -p \
    "${stage}/control" \
    "${stage}/data/opt/bin" \
    "${stage}/data/opt/etc/init.d" \
    "${stage}/data/opt/etc/routerbot" \
    "${output_dir}"

install -m 0755 "${binary}" "${stage}/data/opt/bin/routerbot"
install -m 0755 \
    "${project_root}/packaging/keenetic/S99routerbot" \
    "${stage}/data/opt/etc/init.d/S99routerbot"
install -m 0600 \
    "${project_root}/packaging/keenetic/config.yaml" \
    "${stage}/data/opt/etc/routerbot/config.yaml"
install -m 0600 \
    "${project_root}/packaging/keenetic/routerbot.env.example" \
    "${stage}/data/opt/etc/routerbot/routerbot.env.example"

sed \
    -e "s/@VERSION@/${version}/g" \
    -e "s/@ARCH@/${package_arch}/g" \
    "${project_root}/packaging/keenetic/control" >"${stage}/control/control"
cp "${project_root}/packaging/keenetic/conffiles" "${stage}/control/conffiles"
printf '2.0\n' >"${stage}/debian-binary"

export COPYFILE_DISABLE=1
owner=(--format=ustar --numeric-owner --owner=0 --group=0)
if tar --version | grep -q bsdtar; then
    owner=(--format=ustar --numeric-owner --uid 0 --gid 0)
fi
tar "${owner[@]}" -czf "${stage}/control.tar.gz" -C "${stage}/control" .
tar "${owner[@]}" -czf "${stage}/data.tar.gz" -C "${stage}/data" .
tar "${owner[@]}" -czf "${package}" -C "${stage}" \
    ./debian-binary ./data.tar.gz ./control.tar.gz
bash "${project_root}/scripts/check-keenetic-ipk.sh" "${package}" "${binary}"

echo "Created ${package}"

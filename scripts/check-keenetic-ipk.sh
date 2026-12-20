#!/usr/bin/env bash
set -euo pipefail

package="${1:?expected IPK path}"
binary="${2:?expected original executable}"
# Entware reads a gzip-compressed tar archive with ./ prefixes.
tar -tzf "$package" | diff -u <(printf '%s\n' ./debian-binary ./data.tar.gz ./control.tar.gz) -
tar -xzOf "$package" ./debian-binary | grep -Fx 2.0
tar -xzOf "$package" ./control.tar.gz | tar -xzOf - ./control | grep -Fx 'Package: routerbot'
tar -xzOf "$package" ./data.tar.gz | tar -xzOf - ./opt/bin/routerbot | cmp - "$binary"

# Routerbot vendor note

This directory contains `transmission-rpc` 0.5.0 from crates.io.

Routerbot changes the crate's Reqwest feature wiring. The original Rustls
dependency is now an explicit default feature, and a `native-tls` alternative is
available for targets that `ring` does not support. The shared client also omits authentication, session
IDs and RPC bodies from debug logs to protect private tracker links and uploaded
torrent metadata.

Upstream: <https://github.com/j0rsa/transmission-rpc>
License: MIT

# Publish portable releases and keep deployment with the operator

A public Routerbot build must work across independent installations without access to any operator's infrastructure.
Publish a multi-architecture image and an OCI chart with matching release versions, promoting the image already built on the main branch.
Operators supply configuration, Secrets and rollout timing independently so that publication never starts another poller for a live bot.

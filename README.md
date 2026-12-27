# bloodbox

Self-hosted sandboxes for AI agents, written in [Blood](https://blood-lang.org).

> **Experimental. Not for production.** Nothing works yet: this is the starting point.
> Blood itself is early pre-alpha.

## Plan for v0.1

- Create, list and delete sandboxes on one Linux machine
- Run commands, and read and write files
- One Firecracker VM per sandbox, with network off by default
- HTTP API and a small CLI
- CPU, memory and disk limits, and auto-delete after a timeout

Not planned for v0.1: billing, a dashboard, multiple hosts, snapshots or GPUs.

## License

MIT

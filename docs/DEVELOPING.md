<!-- Classification: PUBLIC -->
# Work on bloodbox

To only use bloodbox, [install a release](../README.md#install) instead.

## Run it from source

You need [rustup](https://rustup.rs), Git and a C compiler. On Ubuntu or Debian,
`sudo apt install build-essential git` installs the last two. This starts the whole server with a fake backend, which
doesn't start VMs and only repeats your commands back, so it needs no KVM:

```sh
git clone https://github.com/kodin00/bloodbox && cd bloodbox/rust
export BLOODBOX_API_KEY="$(openssl rand -hex 32)" && echo "$BLOODBOX_API_KEY"
cargo run -p bloodbox
```

Open <http://127.0.0.1:8080/app> and sign in with the key.

For real microVMs, [build and install it](DEPLOY.md#build-it-yourself). There's also
[a Docker backend](DEPLOY.md#without-kvm).

## The Blood version

bloodbox is also a test of [Blood](https://blood-lang.org), a new programming language. The whole
project exists twice: [`rust/`](../rust) and [`blood/`](../blood) each have a server, website, command line,
agent, and Docker and Firecracker backends. **They're interchangeable.** They use the same API, database and
files, and each one's command line works with the other's server. A paused Firecracker sandbox can even be
resumed by the other version. Only with Docker, the Rust server needs the Rust agent.

CI runs the same checks on both: more than 80 API checks, a comparison of every page of the website, the
same agent tests, and the same tests with real microVMs.

The Blood version also has `bloodbox top`, a terminal dashboard to watch and control all sandboxes. It works with
either server.

<img src="top.png" alt="bloodbox top: server use, a list of sandboxes, and the output of a program" width="640">

**For a real server, use the Rust version.** Blood is still pre-alpha. The Blood version also has a few limits:

- Requests with secrets go through `openssl`, and the command line uses `curl`, because Blood's own TLS isn't
  audited yet. `bloodbox shell` only works over an SSH tunnel.
- The Docker backend needs Docker on Linux itself, not Docker Desktop. Delete Docker sandboxes before you switch
  versions, because each version only finds its own containers.
- It answers up to 240 connections at once, and preview links can use half of them. A sandbox with limited
  internet access can have 32 connections open, and all of them together 180.

To try it, you need curl, Git and Clang 16 or newer: `sudo apt install clang curl git` on Ubuntu 24.04 or Debian 13. If that isn't your default `clang`, set `BLOOD_CC` to its path. The first
line installs [Blood](https://github.com/anomalyco/blood) 0.0.25 in your home folder.

```sh
curl -fsSL https://blood-lang.org/install.sh | sh -s -- --version 0.0.25
export PATH="$HOME/.blood/bin:$PATH"

git clone https://github.com/kodin00/bloodbox && cd bloodbox/blood
export BLOODBOX_API_KEY="$(openssl rand -hex 32)" && echo "$BLOODBOX_API_KEY"
blood pkg fetch
blood run
```

For real microVMs, [the deploy guide](DEPLOY.md#install-the-blood-version) has the steps.

## Test it

| What | Command |
|---|---|
| Rust | `cd rust && cargo test --workspace` |
| Blood | `cd blood && blood pkg fetch && blood test` |
| The SDKs | `cd sdk/python && python3 -m unittest tests.test_unit`, and `cd sdk/typescript && npm ci && npm run test:unit` |
| Lints | `cargo clippy --workspace --all-targets` in `rust`, `blood lint --dead` in `blood`, `npm run lint` in `sdk/typescript`, and `ruff check` and `actionlint` in the top folder |
| Either one, over HTTP | `scripts/contract.sh path/to/bloodbox` |
| Both websites | `scripts/compare-web.sh path/to/rust/bloodbox path/to/blood/bloodbox` |
| Many clients, broken connections and crashes | `scripts/stress.py path/to/bloodbox` |
| Real sandboxes | `scripts/e2e.sh docker` or `scripts/e2e.sh firecracker`, on a running server |
| These guides | `scripts/test-docs.sh rust` or `scripts/test-docs.sh blood`, on a clean Ubuntu machine that you can throw away |
| Changing versions | `scripts/switch.sh path/to/the/other/bloodbox`, on an installed server |

CI runs all of them for every pull request, including real microVMs. [`scripts/bench.py`](../scripts/bench.py) measures the
speed.

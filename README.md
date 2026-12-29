<!-- Classification: PUBLIC -->
<p align="center"><a href="https://bloodbox.vercel.app"><img src="docs/banner.jpg" alt="bloodbox: run code you don't trust on a server you own" width="100%"></a></p>

<p align="center"><b>Fast. Open source. Bring your own compute.</b><br>
Sandboxes for AI agents. Each one is a real Linux microVM on your own server.</p>

<p align="center"><a href="#install">Install</a> · <a href="#your-first-sandbox">First sandbox</a> · <a href="#how-fast-is-it">Numbers</a> · <a href="sdk">Python, TypeScript and MCP</a> · <a href="docs/EXTENDING.md">API</a></p>

> **This is an experiment. Don't use it for anything that matters yet.** No person has done a
> [security review](SECURITY.md) so far.

## Install

On your server, run:

```sh
curl -fsSL https://raw.githubusercontent.com/kodin00/bloodbox/main/install.sh | sudo bash
```

That's all. It downloads the [latest release](https://github.com/kodin00/bloodbox/releases/latest), checks it, installs
what's missing, such as Docker to build images, and starts bloodbox as a service.

**You need** a server with:

- Ubuntu 22.04 or newer, or Debian 12 or newer. The tests run on Ubuntu, with x86_64. There's a download for arm64 too,
  but nobody has tested it on a real server yet.
- KVM, so `ls /dev/kvm` must find it. Dedicated servers usually have it. A cloud VM needs nested virtualization.
- At least 4 CPUs, 8 GB of memory and 30 GB of free disk

**To upgrade**, run the same command again. It keeps your settings and paused sandboxes, but stops the running ones.
[Read this first](docs/DEPLOY.md#look-after-it) if you have paused sandboxes or your own images. The same page shows how
to remove bloodbox.

You can [read the script](install.sh) before you run it, or [do the same steps by hand](docs/DEPLOY.md#install).

## Your first sandbox

On the server:

```sh
export BLOODBOX_API_KEY=$(sudo sed -n 's/^BLOODBOX_API_KEY=//p' /etc/bloodbox/bloodbox.env)
id=$(bloodbox create --name hello)
bloodbox exec "$id" python3 -c 'print(6 * 7)'
bloodbox rm "$id"
```

This prints `42`. Some more things to try, before you delete the sandbox:

| | |
|---|---|
| `bloodbox shell "$id"` | Open a terminal in it |
| `bloodbox cp main.py "$id":/work/main.py` | Copy a file into it |
| `bloodbox pause "$id"` and `bloodbox resume "$id"` | Freeze it with its running programs, and continue later |
| `bloodbox fork "$id"` | Copy it while it runs |
| `bloodbox help` | See everything else |

**To use the control panel in your browser,** connect from your own computer with
`ssh -L 8080:127.0.0.1:8080 your-server`, open <http://127.0.0.1:8080/app>, and sign in with the API key.

bloodbox only listens on the server itself. [Give it a domain](docs/DEPLOY.md#open-it-to-other-machines) to reach it from
other machines, and use it from [Python, TypeScript or an AI agent](sdk).

## What's in the box

| | |
|---|---|
| **Real microVMs** | Every sandbox has its own Linux kernel, with [Firecracker](https://firecracker-microvm.github.io) |
| **Pause and resume** | Freeze a sandbox with its running programs, and continue it later. With `--pause-on-timeout`, that also happens when its time is up, so no work is lost |
| **Copy and save** | Start copies of a running sandbox, or new ones from a snapshot |
| **Live terminal** | In your browser, or with `bloodbox shell` |
| **Background programs** | Start a server, follow its output, and share it with a secret link |
| **A closed network** | Sandboxes reach the internet, but not your server, each other or your private network |
| **Limits and secrets** | Allow only some websites, and let code use an API without seeing its key |
| **Overselling** | Promise more CPU and memory than the server has, with limits that protect it |
| **Your own images** | An image is a Dockerfile |
| **Many ways to use it** | HTTP API, control panel, command line, [Python, TypeScript and MCP](sdk) |

Pausing, copying and the closed network need the Firecracker backend. There's also a Docker backend for machines without
KVM, but only for code you trust.

It doesn't have GPUs, user accounts or several servers.

## How fast is it?

| | Rust version | Blood version |
|---|---|---|
| **Run a command** in a running sandbox | **2 to 3 ms** | **2 ms** |
| **Resume** a paused sandbox, with its memory and programs | **0.08 to 0.18 s** | **0.08 to 0.19 s** |
| Create a sandbox | 1.0 to 1.2 s | 1.0 to 1.2 s |
| Create a sandbox, on XFS | 0.7 to 0.8 s | 0.7 to 0.8 s |
| Run a small Python script | 31 to 41 ms | 32 to 43 ms |
| Write a 1 MB file | 6 to 8 ms | 6 to 8 ms |
| Pause, with 512 MB of memory | 1.4 to 2.8 s | 1.4 to 2.9 s |
| Copy a running sandbox | 4.2 to 6.6 s | 4.2 to 7.6 s |
| **Copy a running sandbox, on XFS** | **1.5 to 2.2 s** | **1.5 to 2.2 s** |
| API requests per second | 2400 to 4100 | 2600 to 4400 |
| **Memory of an idle sandbox** that was promised 512 MB | **61 to 63 MB** | **68 to 69 MB** |
| Memory of the server itself | 15 to 20 MB | 85 to 100 MB |

Each number is the median of 30 rounds with real microVMs, and the range goes from the fastest to the slowest of the
cloud machines, which all had 4 CPUs and 16 GB. The time is what a client on the same server
waits, so add your network. Everything is on ext4, unless it says XFS. [XFS is faster](docs/DEPLOY.md#make-copying-faster)
because it can share the content of disks.

Measure your own server with [`scripts/bench.py`](scripts/bench.py).

## How it works

```
Browser, command line or agent
        | HTTP + API key
+-------v--------------- your server ----------------+
| bloodbox: API, website, limits, clean-up -- SQLite |
|     | starts and stops         | commands, files   |
| Firecracker microVM  ...  microVM                  |
|   `- agent                  `- agent               |
+----------------------------------------------------+
```

The server doesn't run as root. A small script sets up the network once, when the machine boots.

## Two versions

bloodbox is also a test of [Blood](https://blood-lang.org), a new programming language. The whole project exists twice, in
[`rust/`](rust) and [`blood/`](blood), and the two are interchangeable. **The installer uses the Rust version**, which is
the better choice for a real server, because Blood is still pre-alpha.
[More about the Blood version](docs/DEVELOPING.md#the-blood-version).

## Read more

| | |
|---|---|
| [Run it on your own server](docs/DEPLOY.md) | Domains, settings, overselling, and what to do if something goes wrong |
| [SDKs](sdk) | Python, TypeScript and MCP |
| [Extend it](docs/EXTENDING.md) | Your own images, backends and actions, and the full API |
| [Work on it](docs/DEVELOPING.md) | Run it from source, without KVM, and test it |
| [The design](docs/SPEC.md) | How it works, and why |

## License

MIT

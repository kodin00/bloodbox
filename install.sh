#!/usr/bin/env bash
# Downloads the latest release of bloodbox and installs it. Run it again to upgrade.
#
#   curl -fsSL https://raw.githubusercontent.com/kodin00/bloodbox/main/install.sh | sudo bash
#
# Put a setting between `sudo` and `bash` to change something:
#   BLOODBOX_VERSION=v0.1.0           installs this release instead of the latest one
#   BLOODBOX_RELEASE_URL=https://...  downloads from this folder instead of GitHub
#
# This only gets the files. deploy/install.sh, which is part of the download, does the real work.
set -euo pipefail

fail() { echo "install: $*" >&2; exit 1; }

# Everything is in a function that the last line calls, so half a download of this script does nothing.
main() {
  local releases=https://github.com/kodin00/bloodbox/releases
  local arch name url file tool
  local missing=()

  [ "$(uname -s)" = Linux ] || fail "bloodbox needs a Linux server"
  arch=$(uname -m)
  case $arch in
    x86_64 | aarch64) ;;
    *) fail "bloodbox needs an x86_64 or aarch64 machine, not $arch" ;;
  esac
  [ "$(id -u)" = 0 ] || fail "run this with sudo"
  [ -e /dev/kvm ] || fail "/dev/kvm is missing. This machine doesn't support KVM, or it's turned off. See https://github.com/kodin00/bloodbox/blob/main/docs/DEPLOY.md#what-you-need"

  if [ -n "${BLOODBOX_RELEASE_URL:-}" ]; then
    url=${BLOODBOX_RELEASE_URL%/}
  elif [ -n "${BLOODBOX_VERSION:-}" ]; then
    url=$releases/download/$BLOODBOX_VERSION
  else
    url=$releases/latest/download
  fi

  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT

  # The download comes first, so nothing on this machine changes if there's no release for it.
  name=bloodbox-linux-$arch
  echo "Downloading $name from $url"
  for file in "$name.tar.gz" "$name.tar.gz.sha256"; do
    curl -fsSL --retry 3 -o "$work/$file" "$url/$file" || fail "can't download $url/$file"
  done
  (cd "$work" && sha256sum --check --quiet "$name.tar.gz.sha256") || fail "$name.tar.gz has the wrong checksum"
  tar -xzf "$work/$name.tar.gz" -C "$work"

  # Only installs what's missing, because another package of Docker may already be here.
  for tool in docker:docker.io mkfs.ext4:e2fsprogs iptables:iptables nft:nftables openssl:openssl setpriv:util-linux; do
    command -v "${tool%%:*}" >/dev/null || missing+=("${tool#*:}")
  done
  if [ ${#missing[@]} -gt 0 ]; then
    command -v apt-get >/dev/null || fail "install these first: ${missing[*]}"
    echo "Installing ${missing[*]}"
    # apt must not read the rest of this script, which may come from a pipe.
    apt-get update -q </dev/null
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q "${missing[@]}" </dev/null
  fi

  "$work/$name/deploy/install.sh" </dev/null

  cat <<'NEXT'

Try it:

  export BLOODBOX_API_KEY=$(sudo sed -n 's/^BLOODBOX_API_KEY=//p' /etc/bloodbox/bloodbox.env)
  id=$(bloodbox create --name hello)
  bloodbox exec "$id" python3 -c 'print(6 * 7)'
  bloodbox rm "$id"
NEXT
}

main "$@"

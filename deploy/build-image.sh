#!/usr/bin/env bash
# Builds a sandbox image from a folder with a Dockerfile. Needs Docker.
#
#   deploy/build-image.sh NAME FOLDER                 for the Docker backend
#   sudo deploy/build-image.sh NAME FOLDER AGENT OUT  for Firecracker; writes OUT/NAME.ext4
#
# DISK_MB sets the disk size of each Firecracker sandbox (default 4096).
set -euo pipefail

[ $# = 2 ] || [ $# = 4 ] || { echo "usage: build-image.sh NAME FOLDER [AGENT OUT]" >&2; exit 1; }
name=$1
folder=$2
here=$(cd "$(dirname "$0")" && pwd)
. "$here/image-files.sh"
[[ $name =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "NAME must be lowercase letters, digits and hyphens" >&2; exit 1; }

docker build --tag "bloodbox:$name" "$folder"
[ $# -gt 2 ] || exit 0

agent=$3
out=$(realpath -ms "$4") # Without a slash at the end, which would hide a link.
[ ! -L "$out" ] || { echo "$out is a link. Use the folder that it leads to." >&2; exit 1; }
work=$(mktemp -d)
container=
new=
trap '[ -z "$container" ] || docker rm --force "$container" >/dev/null; rm -rf "$work" ${new:+"$new"}' EXIT

mkdir "$work/root"
container=$(docker create "bloodbox:$name")
docker export "$container" | tar -x --numeric-owner -C "$work/root"
docker run --rm --network none --user 0 --entrypoint /bin/sh "bloodbox:$name" -c '
  PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
  for tool in cat hostname install ip ln mkdir mount mountpoint setpriv tini; do
    command -v "$tool" >/dev/null || { echo "the image needs $tool. Start from bloodbox:default to get everything." >&2; exit 1; }
  done'
put "$work/root" /usr/local/bin/bloodbox-agent 755 "$agent"
put "$work/root" /usr/local/sbin/bloodbox-init 755 "$here/bloodbox-init"
# Docker manages these files itself, so an exported image has empty ones.
printf 'nameserver 1.1.1.1\nnameserver 8.8.8.8\n' | put "$work/root" /etc/resolv.conf 644 /dev/stdin
printf '127.0.0.1 localhost sandbox\n' | put "$work/root" /etc/hosts 644 /dev/stdin
echo sandbox | put "$work/root" /etc/hostname 644 /dev/stdin

quote() { # for sh. The dot keeps line breaks at the end, which $() would remove.
  local escaped
  escaped=$(printf '%s.' "$1" | sed "s/'/'\\\\''/g")
  printf "'%s'" "${escaped%.}"
}
# Keep the Dockerfile's ENV and WORKDIR. The init script reads these files.
{
  while IFS= read -r -d '' variable; do
    [[ ${variable%%=*} =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]] || continue
    printf 'export %s=%s\n' "${variable%%=*}" "$(quote "${variable#*=}")"
  done < <(docker image inspect --format '{{range .Config.Env}}{{print . "\x00"}}{{end}}' "bloodbox:$name")
} | put "$work/root" /etc/bloodbox-env 644 /dev/stdin
{
  workdir=$(docker image inspect --format '{{.Config.WorkingDir}}' "bloodbox:$name")
  workdir=$(quote "${workdir:-/}")
  # Folders in /tmp and /run are hidden by the ones the init script mounts.
  printf '[ -d %s ] || install -d -o 1000 -g 1000 %s\ncd %s\n' "$workdir" "$workdir" "$workdir"
} | put "$work/root" /etc/bloodbox-workdir 644 /dev/stdin

truncate -s "${DISK_MB:-4096}M" "$work/disk.ext4"
mkfs.ext4 -q -F -m 0 -d "$work/root" "$work/disk.ext4"
mkdir -p "$out"
# Renaming is atomic, so a sandbox never starts from half an image.
new=$(mktemp "$out/.$name.XXXXXXXXXX")
cp --sparse=always "$work/disk.ext4" "$new"
chmod 644 "$new"
mv -T "$new" "$out/$name.ext4"
echo "built $out/$name.ext4"

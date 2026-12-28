#!/usr/bin/env bash
# Checks that building an image only writes inside the image and the output folder, whatever links the image has.
# Needs mkfs.ext4 and debugfs, but neither root nor Docker: a small stand-in returns the images.
set -euo pipefail

deploy=$(cd "$(dirname "$0")/../deploy" && pwd)
. "$deploy/image-files.sh"
export PATH=$PATH:/usr/sbin:/sbin
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0

check() { # name, wanted, got
  if [ "$2" = "$3" ]; then echo "ok    $1"; else echo "FAIL  $1: wanted '$2', got '$3'"; failed=1; fi
}
start() { # makes a new image, and a folder outside of it with a file that must not change
  rm -rf "$work/image" "$work/outside" "$work/out"
  mkdir -p "$work/image/etc" "$work/image/usr/local/bin" "$work/outside" "$work/out"
  echo untouched >"$work/outside/marker"
}
outside() { (cd "$work/outside" && grep -r . .); }
untouched=./marker:untouched
echo new >"$work/new"
export -f put
write() { # path in the image. A write to a named pipe would wait forever.
  if timeout 5 bash -c 'put "$@"' put "$work/image" "$1" 644 "$work/new" 2>"$work/log"; then echo written; else echo refused; fi
}

for file in /etc/hosts /usr/local/bin/bloodbox-agent; do
  start
  ln -s "$work/outside/marker" "$work/image$file"
  check "a link at $file is replaced" written "$(write "$file")"
  check "and not followed" "$untouched" "$(outside)"
  check "the new file is there" "new regular file" "$(cat "$work/image$file") $(stat -c %F "$work/image$file")"

  start
  ln -s "$work/outside" "$work/image$file"
  check "a link to a folder at $file is replaced" written "$(write "$file")"
  check "and not entered" "$untouched" "$(outside)"

  start
  mkfifo "$work/image$file"
  check "a named pipe at $file is replaced" written "$(write "$file")"
  check "by a normal file" "regular file" "$(stat -c %F "$work/image$file")"

  folder=$(dirname "$file")
  up=$(sed 's|/[^/]*|../|g' <<<"$folder")
  for target in "$work/outside" "${up}outside" "$work/outside/missing"; do
    start
    rmdir "$work/image$folder"
    ln -s "$target" "$work/image$folder"
    check "$folder may not lead to ${target/#$work/}" refused "$(write "$file")"
    check "the reason is given" yes "$(grep -q "the image's $folder leads out of the image" "$work/log" && echo yes)"
    check "nothing is written there" "$untouched" "$(outside)"
  done
done

mkdir "$work/bin"
cat >"$work/bin/docker" <<'DOCKER'
#!/bin/sh
case "$1 $*" in
  create*) echo container ;;
  export*) tar -c -C "$IMAGE" . ;;
  image*Env*) printf 'GREETING=hello\0' ;;
  image*WorkingDir*) echo /work ;;
esac
DOCKER
chmod +x "$work/bin/docker"
echo agent >"$work/agent"
build() { # [end of the output path]; prints whether it worked
  if IMAGE=$work/image DISK_MB=16 PATH=$work/bin:$PATH \
    timeout 20 "$deploy/build-image.sh" test "$work" "$work/agent" "$work/out${1:-}" >"$work/log" 2>&1; then echo built; else echo refused; fi
}
inside() { debugfs -R "cat $1" "$work/out/test.ext4" 2>/dev/null; }

start
# As in images where /etc or /usr/local/bin is somewhere else, or where two folders are one.
rmdir "$work/image/etc" "$work/image/usr/local/bin"
mkdir -p "$work/image/private/etc" "$work/image/opt"
ln -s private/etc "$work/image/etc"
ln -s ../../opt/bin "$work/image/usr/local/bin"
ln -s bin "$work/image/usr/local/sbin"
ln -s "$work/outside/marker" "$work/image/private/etc/hosts"
check "an image with links is built" built "$(build)"
check "files are written where its links lead" '127.0.0.1 localhost sandbox' "$(inside /private/etc/hosts)"
check "so is the image's ENV" "export GREETING='hello'" "$(inside /private/etc/bloodbox-env)"
check "and the agent" agent "$(inside /opt/bin/bloodbox-agent)"
check "also through two links" "$(cat "$deploy/bloodbox-init")" "$(inside /opt/bin/bloodbox-init)"
check "nothing outside has changed" "$untouched" "$(outside)"

start
ln -s "$work/outside/marker" "$work/out/.test.tmp"
ln -s "$work/outside" "$work/out/test.ext4"
check "links in the output folder don't stop a build" built "$(build)"
check "the image replaces one with its name" "regular file" "$(stat -c %F "$work/out/test.ext4")"
check "none of them is followed" "$untouched" "$(outside)"
check "no other file is left there" ".test.tmp test.ext4" "$(find "$work/out" -mindepth 1 -printf '%f\n' | sort | xargs)"

start
rmdir "$work/out"
ln -s "$work/outside" "$work/out"
for end in "" / /.; do
  check "an output folder that is a link is refused ('$end' at the end)" refused "$(build "$end")"
  check "and nothing is written there" "$untouched" "$(outside)"
done

exit "$failed"

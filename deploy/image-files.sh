#!/usr/bin/env bash
# Writes files into the unpacked root of an image. build-image.sh uses this.
#
# The image isn't trusted, and this runs as root outside of it. So its links may lead to other places in the image, but
# never to this machine.

put() { # root, path in the image, mode, file; /dev/stdin writes the input
  local root parent name
  root=$(realpath -e "$1") || return
  # Without any links, and also if parts of it don't exist yet.
  parent=$(realpath -m "$root$(dirname "$2")") || return
  name=$(basename "$2")
  if [[ $parent/ != "$root"/* ]]; then
    echo "the image's $(dirname "$2") leads out of the image. Use a relative link that stays inside." >&2
    return 1
  fi
  # Whatever the image has here, even a link or a named pipe, is replaced and not written to.
  rm -rf "${parent:?}/$name" || return
  install -D -T -m "$3" "$4" "$parent/$name"
}

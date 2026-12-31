#!/bin/sh
# What ai-box can't do without administrator rights: a piece of the disk that is only for AI Box, and
# a limit on memory, processes and processor time for everything it starts. ai-box runs this with sudo.
#
# limits.sh set <image file> <folder> <GB, or 0 to leave it> <user> <group> <slice> <setting>...
# limits.sh remove <image file> <folder> <slice>
set -eu
umask 022

stop() {
  echo "ai-box: $1" >&2
  exit 1
}

# How many GB are left on the disk that a folder is on
free() {
  df -P -B1073741824 "$1" | awk 'END { print $4 }'
}

make_space() {
  new="$1.new"
  trap 'rm -f -- "$new"' EXIT
  rm -f -- "$new"
  : > "$new"
  chmod 600 "$new"
  # On Btrfs, so that the reserved space is really used again and again. Elsewhere it isn't needed.
  chattr +C "$new" 2>/dev/null || true
  # Everything at once, so that nothing else on the server can take it
  fallocate -l "$2G" "$new" || stop "This disk can't reserve space for a file."
  # Without nodiscard, mkfs would give the reserved space back
  mkfs.ext4 -q -F -m 0 -E nodiscard "$new"
  mv -- "$new" "$1"
  trap - EXIT
}

# Moves the end of a file system that is in use
grow_space() {
  fallocate -l "$3G" "$1" || stop "This disk can't reserve space for a file."
  device="$(findmnt -n -o SOURCE --mountpoint "$2")"
  losetup -c "$device"
  resize2fs "$device" >/dev/null 2>&1 || stop "The space couldn't be made larger."
}

# A unit, and not a line in /etc/fstab: fstrim would give the reserved space back for those
mount_space() {
  mkdir -p "$2"
  unit="$(systemd-escape --path --suffix=mount "$2")"
  cat > "/etc/systemd/system/$unit" <<UNIT
[Unit]
Description=The disk space of AI Box

[Mount]
What=$1
Where=$2
Type=ext4
Options=loop,nosuid,nodev

[Install]
WantedBy=multi-user.target
UNIT
  systemctl daemon-reload
  systemctl enable --quiet --now "$unit"
}

case "${1:-}" in
  set)
    file="$2" folder="$3" size="$4" user="$5" group="$6" slice="$7"
    shift 7
    [ -d /run/systemd/system ] || stop "This server doesn't use systemd, which has to set the limits."
    mkdir -p "$(dirname "$file")"
    chmod 700 "$(dirname "$file")"
    have=0
    [ ! -e "$file" ] || have=$(($(stat -c %s "$file") / 1073741824))
    if [ "$size" -gt 0 ] && [ "$size" -lt "$have" ]; then
      stop "The space is $have GB. It can become larger, but not smaller."
    fi
    if [ "$size" -gt "$have" ] && [ "$(free "$(dirname "$file")")" -lt $((size - have + 5)) ]; then
      stop "There is $(free "$(dirname "$file")") GB left on the disk, and 5 GB has to stay free for the server."
    fi
    if [ "$have" -eq 0 ]; then
      [ "$size" -gt 0 ] || stop "There is no space for AI Box yet. Say how many GB."
      make_space "$file" "$size"
    fi
    mount_space "$file" "$folder"
    [ "$have" -eq 0 ] || [ "$size" -le "$have" ] || grow_space "$file" "$folder" "$size"
    for name in projects homes tmp; do
      install -d -m 700 -o "$user" -g "$group" "$folder/$name"
    done
    systemctl set-property "$slice" "$@"
    ;;
  remove)
    file="$2" folder="$3" slice="$4"
    unit="$(systemd-escape --path --suffix=mount "$folder")"
    # When a shell is still in there, the folder goes away as soon as the shell leaves it
    systemctl disable --quiet --now "$unit" 2>/dev/null || true
    ! findmnt --mountpoint "$folder" >/dev/null || umount -l "$folder"
    rm -f -- "/etc/systemd/system/$unit" "$file"
    systemctl daemon-reload
    systemctl revert "$slice" >/dev/null 2>&1 || true
    for empty in "$folder" "$(dirname "$folder")" "$(dirname "$file")"; do
      rmdir -- "$empty" 2>/dev/null || true
    done
    ;;
  *) stop "limits.sh needs set or remove." ;;
esac

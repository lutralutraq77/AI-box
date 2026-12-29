#!/usr/bin/env bash
# First thing that runs inside the box. Checks that the box is really closed, and only then starts Claude.
set -euo pipefail

stop() {
  echo "claude-box: $1" >&2
  echo "claude-box: Claude was not started." >&2
  exit 97
}

# No way out except the guard: no network cards with a route
[ -z "$(awk 'NR > 1' /proc/net/route)" ] || stop "the box has a network connection of its own."
if [ -e /proc/net/ipv6_route ]; then
  [ -z "$(awk '$10 != "lo"' /proc/net/ipv6_route)" ] || stop "the box has a network connection of its own."
fi

[ "$(id -u)" != 0 ] || stop "the box would run as administrator."
grep -q '^CapEff:[[:space:]]*0*$' /proc/self/status || stop "the box has administrator powers."
grep -q '^NoNewPrivs:[[:space:]]*1$' /proc/self/status || stop "programs in the box could gain administrator powers."

# Every secret file must look empty
[ -r /run/claude-box/hidden ] || stop "the list of hidden files is missing."
while IFS= read -r -d '' file; do
  [ -e "$file" ] || stop "a hidden file is not where it should be: $file"
  [ ! -s "$file" ] || stop "a secret file is still readable: $file"
done < /run/claude-box/hidden

# The guard listens on a socket file. Programs expect an address, so pass one on to the other.
[ -S /run/claude-box/net/guard ] || stop "the network guard isn't running."
socat TCP-LISTEN:3128,bind=127.0.0.1,fork,reuseaddr UNIX-CONNECT:/run/claude-box/net/guard 2>/dev/null &
answer=""
for _ in $(seq 50); do
  if exec 3<>/dev/tcp/127.0.0.1/3128; then
    printf 'CONNECT self-test.invalid:443 HTTP/1.1\r\n\r\n' >&3
    IFS= read -r -t 5 answer <&3 || true
    exec 3>&-
    [ -z "$answer" ] || break
  fi 2>/dev/null
  sleep 0.1
done
[[ "$answer" == "HTTP/1.1 403 "* ]] || stop "the network guard doesn't block as it should."

# The sign-in comes from outside, so skip Claude's own first-time questions
[ -e "$HOME/.claude.json" ] || echo '{"hasCompletedOnboarding": true}' > "$HOME/.claude.json"

exec "$@"

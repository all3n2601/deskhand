#!/bin/sh
# Run the model eval (`deskhand eval --llm`, docs/eval.md) through a 9router on this machine instead of api.anthropic.com.
#
#   DESKHAND_9ROUTER_MODEL=<a model id your 9router serves> scripts/eval-9router.sh [deskhand eval options]
#
# The key is read from a file only you can read (default ~/.config/deskhand/9router.key, mode 0600, one line), never from an
# argument, and goes to the eval through ANTHROPIC_API_KEY for that one process. It is not written anywhere else.
#   DESKHAND_9ROUTER_URL        base URL (default http://localhost:20128; the eval accepts https://, or http:// to this machine)
#   DESKHAND_9ROUTER_KEY_FILE   where the key is (default ~/.config/deskhand/9router.key)
#   DESKHAND_BIN                the deskhand binary (default: deskhand on PATH)
# GitHub-hosted runners cannot reach a router on your machine: the eval.yml workflow keeps using the ANTHROPIC_API_KEY secret.
set -eu

key_file="${DESKHAND_9ROUTER_KEY_FILE:-$HOME/.config/deskhand/9router.key}"
base="${DESKHAND_9ROUTER_URL:-http://localhost:20128}"
bin="${DESKHAND_BIN:-deskhand}"
model="${DESKHAND_9ROUTER_MODEL:-}"

if [ -z "$model" ]; then
  echo "set DESKHAND_9ROUTER_MODEL to a model id your 9router serves (its dashboard, or GET $base/v1/models)" >&2
  exit 2
fi
if [ ! -f "$key_file" ] || [ ! -r "$key_file" ]; then
  echo "no key file at $key_file (one line, mode 0600)" >&2
  exit 2
fi
mode="$(stat -f '%Lp' "$key_file" 2>/dev/null || stat -c '%a' "$key_file")"
case "$mode" in
  400|600) ;;
  *) echo "$key_file has mode $mode: run chmod 600 on it so only you can read the key" >&2; exit 2 ;;
esac
key="$(tr -d '\r\n' < "$key_file")"
if [ -z "$key" ]; then
  echo "$key_file is empty" >&2
  exit 2
fi

ANTHROPIC_API_KEY="$key" exec "$bin" eval --llm --base-url "$base" --model "$model" "$@"

#!/usr/bin/env bash
# Runs the engine's end-to-end test against the real server, which is checked
# out beside this repository as ../lk-services. The server's own script builds
# it, makes a database of its own and drops it on exit; the local `lk` database
# is never touched.
#
# Needs: ../lk-services, Go, the `lk-postgres` container, and `vips` and
# `ffmpeg` (built with x264 and x265) on the path.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

api_port=8349
bucket_port=8350
services="$(cd .. && pwd)/lk-services"
seeds="$services/scripts/e2e-seeds"

if [ ! -f "$services/scripts/e2e-server.sh" ]; then
  echo "../lk-services is missing or has no scripts/e2e-server.sh: check the server out beside this repository" >&2
  exit 1
fi
for file in transcoder.sql transcoder.env; do
  if [ ! -f "$seeds/$file" ]; then
    echo "$seeds/$file is missing: update ../lk-services to the branch that has it" >&2
    exit 1
  fi
done
for port in "$api_port" "$bucket_port"; do
  if lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1; then
    echo "port $port is taken; stop what listens on it and run again" >&2
    exit 1
  fi
done

set -a
. "$seeds/transcoder.env"
set +a

mkdir -p target/e2e
log="$PWD/target/e2e/api.log"
: > "$log"

LK_E2E_PORT="$api_port" \
LK_E2E_S3_PORT="$bucket_port" \
LK_E2E_WEB_URL="http://localhost:5349" \
LK_E2E_SQL="$seeds/transcoder.sql" \
  "$services/scripts/e2e-server.sh" > "$log" 2>&1 &
server=$!

# One SIGTERM, then up to 60 seconds for the server to end. Never SIGKILL: the
# server's script drops its throwaway database on SIGTERM, and a kill would
# leave the database behind. A server that does not end fails the run.
stuck=0
stop() {
  trap - EXIT
  if kill -0 "$server" 2>/dev/null; then
    kill -TERM "$server" 2>/dev/null || true
    for _ in $(seq 1 120); do
      kill -0 "$server" 2>/dev/null || break
      sleep 0.5
    done
  fi
  if kill -0 "$server" 2>/dev/null; then
    echo "the server did not end within 60 seconds of SIGTERM; it was not killed, because a kill would leave its database behind. Its log is $log; end it by hand (pid $server)" >&2
    stuck=1
  else
    wait "$server" 2>/dev/null || true
  fi
}
trap 'stop; [ "$stuck" = 0 ] || exit 1' EXIT
trap 'exit 130' INT TERM

echo "waiting for the server (the first run builds it)"
ready=0
for _ in $(seq 1 240); do
  if ! kill -0 "$server" 2>/dev/null; then
    echo "the server ended before it was ready; its log is $log" >&2
    exit 1
  fi
  if curl -fsS -o /dev/null "http://127.0.0.1:$api_port/readyz" 2>/dev/null; then
    ready=1
    break
  fi
  sleep 0.5
done
if [ "$ready" != 1 ]; then
  echo "the server was not ready within two minutes; its log is $log" >&2
  exit 1
fi
echo "the server is ready"

status=0
LK_E2E_API="http://127.0.0.1:$api_port" \
LK_E2E_LOG="$log" \
  cargo test -p lk-transcoder-engine --test e2e -- --ignored --nocapture || status=$?
stop
trap - EXIT
[ "$stuck" = 0 ] || exit 1
exit "$status"

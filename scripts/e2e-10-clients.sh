#!/usr/bin/env bash
# End-to-end multi-repo test: 10 clients share one module, one worker compiles
# once, clients hit the server cache, then client/module deletion releases the
# reference graph and GC purges the artifact.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SAQ_BIN="${SAQ_BIN:-${CARGO_TARGET_DIR:-$REPO_ROOT/target}/debug/saq}"
WORKDIR="${SAQ_E2E_DIR:-${TMPDIR:-/tmp}/saqima-10-clients-$$}"
KEEP_WORKDIR="${KEEP_WORKDIR:-0}"
PORT="${SAQ_E2E_PORT:-}"

if [[ ! -x "$SAQ_BIN" ]]; then
  echo "saq binary not found or not executable: $SAQ_BIN" >&2
  echo "build it with: cargo build -p saqima-cli" >&2
  exit 1
fi

if [[ -z "$PORT" ]]; then
  PORT="$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)"
fi
SERVER="http://127.0.0.1:$PORT"

SERVER_PID=""
WORKER_PID=""
cleanup() {
  if [[ -n "$WORKER_PID" ]]; then
    kill "$WORKER_PID" 2>/dev/null || true
    wait "$WORKER_PID" 2>/dev/null || true
  fi
  if [[ -n "$SERVER_PID" ]]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  if [[ "$KEEP_WORKDIR" != "1" ]]; then
    rm -rf "$WORKDIR"
  else
    echo "workdir kept: $WORKDIR"
  fi
}
trap cleanup EXIT

rm -rf "$WORKDIR"
mkdir -p "$WORKDIR/server" "$WORKDIR/worker" "$WORKDIR/repos"
echo "workdir: $WORKDIR"
echo "server:  $SERVER"

"$SAQ_BIN" server \
  --bind "127.0.0.1:$PORT" \
  --db "$WORKDIR/server/manager.db" \
  --cas "$WORKDIR/server/cas" \
  --maintenance-interval 0 \
  --gc-grace 0 \
  --no-trash \
  > "$WORKDIR/server.log" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 100); do
  if curl -sf "$SERVER/health" > /dev/null; then
    break
  fi
  sleep 0.1
done
curl -sf "$SERVER/health" > /dev/null

SAQ_WORKER_EXEC_DELAY_MS=8000 SAQ_WORKER_RESULT_LEASE_SECS=1 "$SAQ_BIN" worker \
  --server "$SERVER" \
  --host e2e-worker \
  --cpus 8 \
  --memory-mb 4096 \
  --poll-ms 100 \
  > "$WORKDIR/worker.log" 2>&1 &
WORKER_PID=$!

for _ in $(seq 1 100); do
  if python3 - "$SERVER" <<'PY'
import json, sys, urllib.request
try:
    with urllib.request.urlopen(sys.argv[1] + "/v1/workers", timeout=1) as response:
        workers = json.load(response)
    raise SystemExit(0 if workers else 1)
except Exception:
    raise SystemExit(1)
PY
  then
    break
  fi
  sleep 0.1
done

for i in $(seq 1 10); do
  repo="$WORKDIR/repos/client$i"
  mkdir -p "$repo"
  cat > "$repo/shared.sqi" <<'EOF'
module shared;
pub fn answer() -> i32 { 42 }
fn main() -> i32 { answer() }
EOF
done

echo "==> launching 10 concurrent remote builds"
BUILD_PIDS=()
for i in $(seq 1 10); do
  (
    cd "$WORKDIR/repos/client$i"
    set +e
    "$SAQ_BIN" build shared.sqi \
      --optimization release \
      --remote \
      --server "$SERVER" \
      --root .client-cache \
      --output out/shared-bin \
      > build.log 2>&1
    echo $? > build.status
    exit 0
  ) &
  BUILD_PIDS+=("$!")
done
for pid in "${BUILD_PIDS[@]}"; do
  wait "$pid" || true
done

for i in $(seq 1 10); do
  status="$(cat "$WORKDIR/repos/client$i/build.status")"
  if [[ "$status" != "0" ]]; then
    echo "client$i build failed (status $status)" >&2
    cat "$WORKDIR/repos/client$i/build.log" >&2
    exit 1
  fi
done

CLIENT_IDS=()
for i in $(seq 1 10); do
  id="$(awk '/^client: / { print $2; exit }' "$WORKDIR/repos/client$i/build.log")"
  if [[ -z "$id" ]]; then
    echo "client$i build did not report a client id" >&2
    cat "$WORKDIR/repos/client$i/build.log" >&2
    exit 1
  fi
  CLIENT_IDS+=("$id")
done
echo "clients: ${#CLIENT_IDS[@]}"
printf 'client id: %s\n' "${CLIENT_IDS[@]}"

ACTION_KEY="$(awk '/^action key: / { print $3; exit }' "$WORKDIR/repos/client1/build.log")"
if [[ -z "$ACTION_KEY" ]]; then
  echo "could not derive action key" >&2
  exit 1
fi
echo "action key: $ACTION_KEY"

python3 - "$SERVER" "$ACTION_KEY" <<'PY'
import json, sys, urllib.request
server, key = sys.argv[1], sys.argv[2]
with urllib.request.urlopen(server + "/v1/actions/" + key, timeout=5) as response:
    action = json.load(response)
print(f"server action: state={action['state']} waiters={action['waiters']} attempts={action['attempts']}")
assert action["state"] == "done", action
assert action["waiters"] >= 10, action
assert action["attempts"] == 1, action
PY

BIN_HASH="$(shasum -a 256 "$WORKDIR/repos/client1/out/shared-bin" 2>/dev/null | awk '{print $1}')"
if [[ -z "$BIN_HASH" ]]; then
  BIN_HASH="$(sha256sum "$WORKDIR/repos/client1/out/shared-bin" | awk '{print $1}')"
fi
for i in $(seq 1 10); do
  hash="$(shasum -a 256 "$WORKDIR/repos/client$i/out/shared-bin" 2>/dev/null | awk '{print $1}')"
  if [[ -z "$hash" ]]; then
    hash="$(sha256sum "$WORKDIR/repos/client$i/out/shared-bin" | awk '{print $1}')"
  fi
  if [[ "$hash" != "$BIN_HASH" ]]; then
    echo "client$i binary differs from client1" >&2
    exit 1
  fi
  set +e
  "$WORKDIR/repos/client$i/out/shared-bin"
  status=$?
  set -e
  if [[ "$status" -ne 42 ]]; then
    echo "client$i binary returned $status, expected 42" >&2
    exit 1
  fi
done
echo "binary: all 10 executables identical and return 42"

python3 - "$SERVER" <<'PY'
import json, sys, urllib.request
server = sys.argv[1]
with urllib.request.urlopen(server + "/v1/stats", timeout=5) as response:
    stats = json.load(response)
with urllib.request.urlopen(server + "/v1/artifacts?limit=20", timeout=5) as response:
    artifacts = json.load(response)
print("server stats after builds: " + json.dumps(stats, sort_keys=True))
print("artifacts: " + json.dumps([{"kind": a["kind"], "state": a["state"]} for a in artifacts]))
assert stats["clients"] >= 10, stats
assert stats["artifacts"] >= 1, stats
assert stats["roots"] >= 10, stats
with urllib.request.urlopen(server + "/v1/module-references", timeout=5) as response:
    refs = json.load(response)
shared = [ref for ref in refs if ref["module"] == "shared"]
assert shared and shared[0]["clients"] >= 10, refs
PY

echo "==> module deletion on one client"
"$SAQ_BIN" client module-remove --server "$SERVER" \
  --client-id "${CLIENT_IDS[0]}" --module shared > /dev/null
python3 - "$SERVER" <<'PY'
import json, sys, urllib.request
server = sys.argv[1]
with urllib.request.urlopen(server + "/v1/module-references", timeout=5) as response:
    refs = json.load(response)
shared = [ref for ref in refs if ref["module"] == "shared"]
print("module references after one delete: " + json.dumps(shared))
assert shared and shared[0]["clients"] == 9, shared
PY

echo "==> cache-hit probe from a fresh repo (worker can stay idle)"
mkdir -p "$WORKDIR/repos/probe"
cp "$WORKDIR/repos/client1/shared.sqi" "$WORKDIR/repos/probe/shared.sqi"
(
  cd "$WORKDIR/repos/probe"
  "$SAQ_BIN" build shared.sqi \
    --optimization release \
    --remote \
    --server "$SERVER" \
    --root .client-cache \
    --output out/shared-bin \
    > build.log 2>&1
)
grep -q "server cache: hit" "$WORKDIR/repos/probe/build.log"
PROBE_ID="$(awk '/^client: / { print $2; exit }' "$WORKDIR/repos/probe/build.log")"
if [[ -z "$PROBE_ID" ]]; then
  echo "cache probe did not report a client id" >&2
  cat "$WORKDIR/repos/probe/build.log" >&2
  exit 1
fi
CLIENT_IDS+=("$PROBE_ID")
echo "cache probe: server cache hit (client $PROBE_ID)"

echo "==> stopping worker and waiting for its result lease to expire"
kill "$WORKER_PID" 2>/dev/null || true
wait "$WORKER_PID" 2>/dev/null || true
WORKER_PID=""
sleep 2

echo "==> deleting all clients"
for id in "${CLIENT_IDS[@]}"; do
  "$SAQ_BIN" client remove --server "$SERVER" --client-id "$id" > /dev/null
done

python3 - "$SERVER" <<'PY'
import json, sys, urllib.request
server = sys.argv[1]
with urllib.request.urlopen(server + "/v1/clients", timeout=5) as response:
    clients = json.load(response)
assert clients, clients
assert all(client["state"] == "offline" for client in clients), clients
with urllib.request.urlopen(server + "/v1/module-references", timeout=5) as response:
    refs = json.load(response)
assert refs == [], refs
with urllib.request.urlopen(server + "/v1/stats", timeout=5) as response:
    stats = json.load(response)
print("server stats after client deletes: " + json.dumps(stats, sort_keys=True))
assert stats["active_leases"] == 0, stats
# The stopped worker's one-second result lease may still be present until the
# next GC/expire pass; client-owned roots and references must already be gone.
assert stats["module_references"] == 0, stats
assert stats["artifacts"] >= 1, stats
PY

echo "==> GC after all clients are gone"
curl -sf -X POST "$SERVER/v1/gc" \
  -H 'content-type: application/json' \
  -d '{"apply":true,"purge_trash":true}' > /dev/null
python3 - "$SERVER" <<'PY'
import json, sys, urllib.request
server = sys.argv[1]
with urllib.request.urlopen(server + "/v1/stats", timeout=5) as response:
    stats = json.load(response)
print("server stats after GC: " + json.dumps(stats, sort_keys=True))
assert stats["active_leases"] == 0, stats
assert stats["roots"] == 0, stats
assert stats["artifacts"] == 0, stats
assert stats["trash_artifacts"] == 0, stats
assert stats["total_bytes"] == 0, stats
PY

echo "PASS: 10 clients shared one compile, cache hit verified, deletion and GC released all state."

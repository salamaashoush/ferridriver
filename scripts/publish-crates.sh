#!/usr/bin/env bash
# Publish every publishable workspace crate to crates.io, dependencies first.
#
# The order comes from `cargo metadata`, so a crate added to the workspace is
# published without anyone editing a list. Versioned dev-dependencies count as
# edges (crates.io rejects a manifest naming a version it does not have);
# path-only dev-dependencies (`req == "*"`) are stripped by `cargo publish`
# and break cycles such as `ferridriver -> ferridriver-perf -> [dev] ferridriver`.
# A version already on the registry is skipped, so a failed release can be
# re-run from the top. `cargo publish` waits for each upload to reach the
# index before returning, so the next crate resolves against it.
set -euo pipefail

order=$(cargo metadata --format-version 1 --no-deps | python3 -c '
import json, sys
meta = json.load(sys.stdin)
pkgs = {p["name"]: p for p in meta["packages"] if p["publish"] is None}
deps = {
  n: {
    d["name"]
    for d in p["dependencies"]
    if d["name"] in pkgs
    and d["name"] != n
    and not (d["kind"] == "dev" and d["req"] == "*")
  }
  for n, p in pkgs.items()
}
done, out = set(), []
while len(done) < len(pkgs):
  ready = sorted(n for n in pkgs if n not in done and deps[n] <= done)
  if not ready:
    sys.exit("dependency cycle among: " + " ".join(sorted(set(pkgs) - done)))
  done.update(ready)
  out.extend(ready)
print("\n".join(out))
')

if [ "${1:-}" = "--list" ]; then
  echo "$order"
  exit 0
fi

for crate in $order; do
  attempt=0
  while true; do
    attempt=$((attempt + 1))
    if output=$(cargo publish --locked -p "$crate" 2>&1); then
      echo "published $crate"
      break
    elif echo "$output" | grep -qE "already exists|already uploaded"; then
      echo "skipped $crate: this version is already on crates.io"
      break
    elif echo "$output" | grep -qE "429 Too Many Requests|too many new crates|try again after"; then
      if [ "$attempt" -ge 30 ]; then
        echo "$output"
        exit 1
      fi
      wait_secs=$(python3 -c '
import datetime, email.utils, re, sys
text = sys.stdin.read()
m = re.search(r"try again after ([^\n]+?)(?:\s+or email|\.\s|$)", text)
if m:
    try:
        target = email.utils.parsedate_to_datetime(m.group(1).strip())
        now = datetime.datetime.now(datetime.timezone.utc)
        delta = int((target - now).total_seconds()) + 10
        print(max(30, min(delta, 900)))
        sys.exit(0)
    except Exception:
        pass
print(65)
' <<< "$output")
      echo "rate-limited publishing $crate (attempt $attempt); waiting ${wait_secs}s..."
      sleep "$wait_secs"
    else
      echo "$output"
      exit 1
    fi
  done
done

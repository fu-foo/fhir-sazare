#!/bin/bash
# The CapabilityStatement of a server with credentials required, for each kind
# sazare can be configured with, written to OUT_DIR for the HL7 validator
# (the Inferno job's offline step). `rest.security` is only there with auth on,
# and CI's servers run with it off: a display written by hand there was an
# error to the validator and nothing showed it.
#
#   ci/capability_security.sh SAZARE_SERVER OUT_DIR
set -euo pipefail
server=$1; out=$2; work=$(mktemp -d); port=18090
jwt='  jwt:
    issuer: "https://sazare.test"
    audience: "https://sazare.test"
    secret: "0123456789abcdef0123456789abcdef"
  smart:
    token_endpoint: "https://sazare.test/token"'
# The hash and the digest as the server's own commands print them (a password
# or a key written out is refused at start).
hash=$(echo "not-a-real-password" | "$server" auth hash-password u 2>/dev/null | grep -o 'password_hash: .*')
digest=$("$server" auth new-api-key 2>/dev/null | grep -o 'key_sha256: .*')
basic="  basic_auth:
    - username: u
      $hash"
key="  api_keys:
    - name: k
      $digest"
for kind in jwt basic key all; do
  case $kind in
    jwt) auth=$jwt ;; basic) auth=$basic ;; key) auth=$key ;;
    all) auth="$jwt"$'\n'"$basic"$'\n'"$key" ;;
  esac
  printf 'server:\n  host: 127.0.0.1\n  port: %s\nauth:\n  enabled: true\n%s\nstorage:\n  data_dir: "%s/%s"\n' \
    "$port" "$auth" "$work" "$kind" > "$work/$kind.yaml"
  "$server" run --config "$work/$kind.yaml" > "$work/$kind.log" 2>&1 &
  for _ in $(seq 100); do curl -sf -o /dev/null "http://127.0.0.1:$port/health" && break; sleep 0.2; done
  curl -sf "http://127.0.0.1:$port/metadata" > "$out/CapabilityStatement_metadata_auth_$kind.json" \
    || { cat "$work/$kind.log"; exit 1; }
  "$server" stop --config "$work/$kind.yaml" > /dev/null
  wait
  # The section is there: a file without it would pass and check nothing.
  python3 - "$out/CapabilityStatement_metadata_auth_$kind.json" "$kind" <<'PY'
import json, sys
services = json.load(open(sys.argv[1]))["rest"][0]["security"]["service"]
print(sys.argv[2], json.dumps(services))
assert len(services) == (3 if sys.argv[2] == "all" else 1), services
PY
done

#!/bin/bash
set -eu
export SIGNALMAST_TOKEN="$(openssl rand -hex 32)"
id=$(docker run --rm -d -e SIGNALMAST_TOKEN -p 127.0.0.1::8787 signalmast-share:0.16)
trap 'docker stop "$id" >/dev/null' EXIT
export SIGNALMAST_SOURCE="http://$(docker port "$id" 8787/tcp)/sessions.json"
cli="${CARGO_TARGET_DIR:-target}/debug/signalmast-cli"
docker exec "$id" /signalmast-share health
docker exec "$id" /signalmast-share people add Lab admin | grep -q signalmast_
"$cli" list
echo '{"name":"Lab/Work","kind":"Ssh","host":"server.invalid","login":"dev"}' | "$cli" put
"$cli" move Lab Engineering
"$cli" get Engineering/Work | grep -q server.invalid
"$cli" remove Engineering/Work
"$cli" list
docker image inspect signalmast-share:0.16 --format '{{.Size}}'

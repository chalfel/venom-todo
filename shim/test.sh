#!/bin/bash
# Builds the app with rustc and runs tests/api.py against it and a real
# PostgreSQL. With TODO_SERVER=external it expects one on 127.0.0.1:55433
# already (user, password and database `todo`); otherwise it starts one with
# Docker.
set -euo pipefail
cd "$(dirname "$0")/.."
binary=${1:-}
if [ -z "$binary" ]; then
  ./shim/build.sh build/shim > /dev/null
  binary=build/shim/todo
fi
if [ "${TODO_SERVER:-docker}" = docker ]; then
  docker rm -f todo-test-postgres > /dev/null 2>&1 || true
  docker run -d --rm --name todo-test-postgres -p 127.0.0.1:55433:5432 \
      -e POSTGRES_USER=todo -e POSTGRES_PASSWORD=todo -e POSTGRES_DB=todo "${TODO_IMAGE:-postgres:18-alpine}" > /dev/null
  trap 'docker rm -f todo-test-postgres > /dev/null 2>&1' EXIT
  for _ in $(seq 1 60); do
    docker exec todo-test-postgres psql -U todo -h 127.0.0.1 -c 'select 1' > /dev/null 2>&1 && break
    sleep 0.5
  done
fi
python3 tests/api.py "$binary"

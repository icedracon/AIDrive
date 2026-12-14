#!/usr/bin/env bash
set -euo pipefail
umask 077
if (( EUID == 0 )); then
    echo 'Run as a non-root OS user; PostgreSQL initdb refuses root' >&2
    exit 2
fi
pg_bin="${AIDRIVE_PG_BIN:-$(pg_config --bindir)}"
if [[ ! -x "$pg_bin/initdb" || ! -x "$pg_bin/pg_ctl" || ! -x "$pg_bin/pg_dump" ]]; then
    echo 'Set AIDRIVE_PG_BIN to the PostgreSQL server/client bin directory' >&2
    exit 2
fi
export PATH="$pg_bin:$PATH"
private_dir="$(mktemp -d /tmp/aidrive-pg.XXXXXXXX)"
private_dir="$(realpath "$private_dir")"
cleanup() {
    local status=$?
    if [[ -f "$private_dir/data/postmaster.pid" ]]; then
        if ! pg_ctl -D "$private_dir/data" -m immediate -w stop >/dev/null 2>&1; then
            echo "Could not stop private PostgreSQL; preserved $private_dir" >&2
            return
        fi
    fi
    if [[ "$private_dir" == /tmp/aidrive-pg.* && -f "$private_dir/.aidrive-private" ]]; then
        if (( status != 0 )); then
            echo 'Private test failure; server log:' >&2
            tail -n 12 "$private_dir/server.log" >&2 2>/dev/null || true
        fi
        rm -rf -- "$private_dir"
    fi
}
touch "$private_dir/.aidrive-private"
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
unset PGHOST PGHOSTADDR PGPORT PGUSER PGPASSWORD PGDATABASE PGSERVICE PGSERVICEFILE PGPASSFILE PGOPTIONS PGSSLMODE
export AIDRIVE_PG_BIN="$pg_bin"
export PGHOST="$private_dir" PGPORT=5432 PGUSER=postgres PGDATABASE=postgres PGSSLMODE=disable
export PGPASSWORD="$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"
printf '%s\n' "$PGPASSWORD" > "$private_dir/password"
case "$(uname -s)" in
MINGW*|MSYS*|CYGWIN*)
    # Native Windows: no C.UTF-8 locale and SQLx has no Unix sockets there,
    # so listen on a random high loopback port with a random password.
    native_dir="$(cygpath -m "$private_dir")"
    export PGHOST=127.0.0.1
    initdb -D "$native_dir/data" -U postgres --encoding=UTF8 --locale=C --locale-provider=builtin --builtin-locale=C.UTF-8 \
        --auth-local=scram-sha-256 --auth-host=scram-sha-256 --pwfile="$native_dir/password" >/dev/null
    # Hyper-V reserves port ranges that refuse to bind; try a few.
    for attempt in 1 2 3 4 5 6; do
        export PGPORT=$((50000 + RANDOM % 10000))
        if pg_ctl -D "$native_dir/data" -l "$native_dir/server.log" \
            -o "-c listen_addresses=127.0.0.1 -c port=$PGPORT" -w start >/dev/null 2>&1; then
            break
        fi
        (( attempt < 6 )) || { echo 'Could not start private PostgreSQL on a loopback port' >&2; exit 1; }
    done
    export AIDRIVE_TEST_CLUSTER_NATIVE="$native_dir"
    export AIDRIVE_BASH="${AIDRIVE_BASH:-$(cygpath -w "$BASH")}"
    # Native psql prints CRLF; the checks compare its output as text.
    psql() { command psql "$@" | tr -d '\r'; return "${PIPESTATUS[0]}"; }
    export -f psql
    ;;
*)
    initdb -D "$private_dir/data" -U postgres --encoding=UTF8 --locale=C.UTF-8 \
        --auth-local=scram-sha-256 --auth-host=reject --pwfile="$private_dir/password" >/dev/null
    pg_ctl -D "$private_dir/data" -l "$private_dir/server.log" \
        -o "-c listen_addresses='' -c unix_socket_directories='$private_dir' -c unix_socket_permissions=0700" -w start >/dev/null
    ;;
esac
export AIDRIVE_TEST_CLUSTER="$private_dir"
"$@"

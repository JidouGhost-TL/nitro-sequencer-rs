#!/usr/bin/env bash
# Serialize and contain real-corpus test runs. Corpus suites can decode many
# large files, so invoking cargo directly is intentionally not the supported
# operator path.

set -euo pipefail

usage() {
    cat <<'USAGE'
usage: FORMATKIT_CORPUS_DIR=/path/to/corpus tools/run-corpus-safe.sh CARGO_TEST_ARGS...

example:
  FORMATKIT_CORPUS_DIR="/path/to/corpus" \
    tools/run-corpus-safe.sh --test corpus

The runner permits one corpus job per user across all worktrees (and across
every formatkit-based workspace), limits Cargo and Rust tests to one worker,
lowers CPU/I/O priority, terminates the complete process group on
interruption, and imposes a 30-minute timeout by default. Override the
timeout with FORMATKIT_CORPUS_TIMEOUT_SECONDS.

The harness reads FORMATKIT_CORPUS_DIR, FORMATKIT_CORPUS_REQUIRED,
FORMATKIT_CORPUS_WRITE and FORMATKIT_CORPUS_MANIFEST_SHA256 unchanged.
USAGE
}

if [[ ${1:-} == "-h" || ${1:-} == "--help" ]]; then
    usage
    exit 0
fi
if (($# == 0)); then
    usage >&2
    exit 64
fi
if [[ -z ${FORMATKIT_CORPUS_DIR:-} ]]; then
    echo "error: FORMATKIT_CORPUS_DIR must name the external corpus" >&2
    exit 64
fi
if [[ ! -d $FORMATKIT_CORPUS_DIR ]]; then
    echo "error: FORMATKIT_CORPUS_DIR is not a directory: $FORMATKIT_CORPUS_DIR" >&2
    exit 66
fi
for arg in "$@"; do
    if [[ $arg == "--" ]]; then
        echo "error: do not supply cargo's '--'; the safe runner owns test arguments" >&2
        exit 64
    fi
done

reject_jobs_override() {
    echo "error: Cargo job-count options are reserved by this runner" >&2
    exit 64
}

# The runner owns parallelism. Reject caller attempts before acquiring locks or
# spawning Cargo, since Cargo rejects duplicate --jobs options rather than
# reliably treating a later value as an override.
skip_value=0
reject_job_argument() {
    local candidate=$1
    case "$candidate" in
        --jobs|--jobs=*) reject_jobs_override ;;
    esac
    if [[ $candidate == -* && $candidate != --* ]]; then
        local short_options=${candidate#-}
        local position option
        for ((position = 0; position < ${#short_options}; position++)); do
            option=${short_options:position:1}
            if [[ $option == "j" ]]; then
                reject_jobs_override
            fi
            case "$option" in
                p|F|Z) break ;;
            esac
        done
    fi
}

for arg in "$@"; do
    if ((skip_value)); then
        skip_value=0
        continue
    fi
    reject_job_argument "$arg"
    case "$arg" in
        --package|--features|--target|--target-dir|--manifest-path|--message-format|--profile|--color|--config|--exclude|--test|--bin|--example|--bench|-p|-F|-Z)
            skip_value=1
            continue
            ;;
    esac
done

timeout_seconds=${FORMATKIT_CORPUS_TIMEOUT_SECONDS:-1800}
if [[ ! $timeout_seconds =~ ^[1-9][0-9]*$ ]]; then
    echo "error: FORMATKIT_CORPUS_TIMEOUT_SECONDS must be a positive integer" >&2
    exit 64
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$script_dir/.." && pwd)
cd -- "$repo_root"

# One per-user lock shared with every formatkit-based workspace and worktree.
# Opening in append mode avoids truncating the active owner's diagnostic
# before lock acquisition.
lock_path=${XDG_RUNTIME_DIR:-/tmp}/formatkit-corpus-${UID}.lock
exec 9>>"$lock_path"
if ! flock -n 9; then
    echo "error: another corpus run owns $lock_path" >&2
    if [[ -s $lock_path ]]; then
        sed 's/^/  /' "$lock_path" >&2
    fi
    exit 75
fi
printf 'pid=%s\nstarted=%s\ncommand=cargo test %q\n' \
    "$$" "$(date --iso-8601=seconds)" "$*" >"$lock_path"

child_pid=
cleanup() {
    local status=$?
    trap - EXIT HUP INT TERM
    if [[ -n $child_pid ]] && kill -0 "$child_pid" 2>/dev/null; then
        # setsid makes child_pid the process-group id. TERM gets a bounded grace
        # period; KILL is the final guarantee that a disconnected tool session
        # cannot leave cargo or a test binary behind.
        kill -TERM -- "-$child_pid" 2>/dev/null || true
        for _ in {1..50}; do
            kill -0 "$child_pid" 2>/dev/null || break
            sleep 0.1
        done
        if kill -0 "$child_pid" 2>/dev/null; then
            kill -KILL -- "-$child_pid" 2>/dev/null || true
        fi
        wait "$child_pid" 2>/dev/null || true
    fi
    : >"$lock_path"
    exit "$status"
}
trap cleanup EXIT HUP INT TERM

export CARGO_BUILD_JOBS=1
export FORMATKIT_CORPUS_RUNNER_LOCKED=1
setsid timeout --signal=TERM --kill-after=10s "${timeout_seconds}s" \
    nice -n 19 ionice -c 3 \
    cargo test "$@" --jobs=1 -- --test-threads=1 --nocapture &
child_pid=$!

set +e
wait "$child_pid"
status=$?
set -e
child_pid=
exit "$status"

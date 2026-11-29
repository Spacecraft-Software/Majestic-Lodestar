#!/bin/sh
# SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
# SPDX-License-Identifier: GPL-3.0-or-later
#
# The local gate: every CI-blocking check (PRD #1 §6.1; CI-Automation), run
# in order, each exit code recorded, and a summary at the end. Every row runs
# even after a failure, so one run reports every problem.
#
#   sh tools/gate.sh            every row
#   sh tools/gate.sh --quick    fmt, clippy and tests only, and say so
#
# Rows that need the network (cargo audit, cargo deny's advisory fetch) are
# skipped with a notice when GATE_OFFLINE=1. Set MAJESTIC_SPEC to a checkout
# of the specification workspace to also prove contract/ is byte-identical
# to it. Exit status: 0 when every row passed, 1 otherwise.
#
# POSIX sh: no Bash extensions (Standard §7.1).

root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2

quick=0
for arg in "$@"; do
    case $arg in
        --quick) quick=1 ;;
        -h | --help)
            sed -n '4,16p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "[ERROR] gate: unknown argument: $arg" >&2
            echo "  hint: sh tools/gate.sh --help" >&2
            exit 2
            ;;
    esac
done

# rustdoc reads RUSTDOCFLAGS, never RUSTFLAGS, so a host that selects its
# linker through RUSTFLAGS (mold, say) would link doctests differently from
# every other test. Hand the same flags to both.
RUSTDOCFLAGS="${RUSTDOCFLAGS:-${RUSTFLAGS:-}}"
export RUSTDOCFLAGS

passed=0
failed=0
failures=""

run() {
    echo "### $*"
    "$@"
    status=$?
    echo "### exit $status :: $*"
    if [ "$status" -eq 0 ]; then
        passed=$((passed + 1))
    else
        failed=$((failed + 1))
        failures="$failures
  $*"
    fi
}

# Standard §6.5: no CRLF or mixed line endings in the index.
# shellcheck disable=SC2329
crlf() {
    # A git that cannot list the index fails the row: an empty listing
    # would otherwise pass it.
    if ! eol=$(git ls-files --eol); then
        echo "[ERROR] crlf: git cannot list the index; line endings are unchecked" >&2
        return 1
    fi
    if printf '%s\n' "$eol" | grep -E 'i/(crlf|mixed)'; then
        return 1
    fi
    return 0
}

# deny.toml excludes the test-only datum crate from the shipping graph;
# that holds only while nothing reaches datum through a normal edge.
# shellcheck disable=SC2329
datum_dev_only() {
    reverse=$(cargo tree --workspace --locked -e normal -i datum --prefix none 2>/dev/null | sort -u | grep -cv '^datum ')
    if [ "$reverse" -ne 0 ]; then
        echo "[ERROR] gate: a crate depends on datum through a normal edge" >&2
        cargo tree --workspace --locked -e normal -i datum >&2
        return 1
    fi
    return 0
}

# contract/ is a byte-identical copy of the specification's corpus.
# shellcheck disable=SC2329
corpus_fresh() {
    diff -r "$MAJESTIC_SPEC/schemas" contract/schemas &&
        diff -r "$MAJESTIC_SPEC/vectors" contract/vectors &&
        cmp "$MAJESTIC_SPEC/sdd/index/requirements.json" contract/sdd/requirements.json
}

run cargo fmt --all --check
run cargo clippy --workspace --all-targets --locked -- -D warnings
run cargo test --workspace --locked

if [ "$quick" -eq 1 ]; then
    echo "### --quick: skipped docs, MSRV, deny, audit, reuse, CRLF, trace, corpus rows"
else
    run env RUSTDOCFLAGS="$RUSTDOCFLAGS -D warnings" cargo doc --workspace --no-deps --locked
    msrv=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)
    run cargo "+$msrv" check --workspace --all-targets --locked
    if [ "${GATE_OFFLINE:-0}" = 1 ]; then
        echo "### GATE_OFFLINE=1: skipped cargo deny and cargo audit"
    else
        run cargo deny --locked check
        run cargo audit
    fi
    run reuse lint
    run crlf
    run datum_dev_only
    run python3 tools/progress.py --check
    if [ -n "${MAJESTIC_SPEC:-}" ]; then
        run corpus_fresh
    else
        echo "### MAJESTIC_SPEC unset: skipped the corpus freshness row"
    fi
fi

echo
echo "### gate: $passed passed, $failed failed"
if [ "$failed" -ne 0 ]; then
    echo "### failed rows:$failures"
    exit 1
fi
exit 0

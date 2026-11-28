#!/bin/sh
# SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Re-vendor the contract corpus from a checkout of the Majestic
# specification workspace:
#
#   sh tools/vendor-contract.sh <spec-checkout>
#
# Replaces contract/schemas, contract/vectors and contract/sdd wholesale, so
# a file deleted upstream is deleted here too, then prints the upstream
# commit to record in contract/VENDORED.md. POSIX sh (Standard §7.1).

spec=${1:?usage: sh tools/vendor-contract.sh <spec-checkout>}
# Resolve the checkout before changing directory, so a relative path names
# what the caller meant.
spec=$(cd "$spec" 2>/dev/null && pwd) || {
    echo "[ERROR] vendor: $1 is not a directory" >&2
    exit 2
}
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2

for dir in schemas vectors sdd/index; do
    if [ ! -d "$spec/$dir" ]; then
        echo "[ERROR] vendor: $spec/$dir does not exist" >&2
        exit 2
    fi
done

rm -rf contract/schemas contract/vectors contract/sdd &&
    mkdir -p contract/sdd &&
    cp -R "$spec/schemas" contract/schemas &&
    cp -R "$spec/vectors" contract/vectors &&
    cp "$spec/sdd/index/requirements.json" contract/sdd/requirements.json || exit 1

commit=$(git -C "$spec" rev-parse --short HEAD) || exit 1
dirty=$(git -C "$spec" status --porcelain -- schemas vectors sdd/index)
echo "[INFO] vendored from $commit${dirty:+ (with uncommitted upstream changes)}"
echo "  hint: add a row to contract/VENDORED.md naming $commit"

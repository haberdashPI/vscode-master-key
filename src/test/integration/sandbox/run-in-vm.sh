#!/bin/bash
# Runs inside the Lima sandbox VM (see lima.yaml). Copies the repository to VM-local
# storage (so Linux `node_modules` and the Linux VS Code download never collide with the
# host's), runs the Playwright integration tests on a virtual display, and copies the
# results back to the host checkout.
#
# usage: NODE_VERSION=... PNPM_VERSION=... run-in-vm.sh <host-repo-path> [playwright args...]
set -euo pipefail

src="$1"; shift
work="$HOME/master-key"
export PATH="$HOME/.local/bin:$PATH"

mkdir -p "$work"
rsync -a --delete \
    --exclude node_modules --exclude .vscode-test --exclude .vscode-test-web \
    --exclude .git --exclude .jj --exclude target --exclude 'src/rust/parsing/target' \
    --exclude test-results --exclude playwright-report --exclude coverage \
    --exclude '*.vsix' \
    "$src/" "$work/"
cd "$work"

# only node and pnpm are needed to run the tests (the build happens on the host); their
# versions come from the host's mise.toml. mise runs from $HOME so it never loads the
# repo's config (which pulls in the whole build toolchain).
tools=("node@$NODE_VERSION" "npm:pnpm@$PNPM_VERSION")
(cd "$HOME" && mise install --quiet "${tools[@]}")
PATH="$(cd "$HOME" && mise bin-paths "${tools[@]}" | paste -sd: -):$PATH"
export PATH

# CI=true skips any postinstall setup meant for host development
CI=true pnpm install --frozen-lockfile --config.confirmModulesPurge=false

status=0
xvfb-run -a -s '-screen 0 1280x1024x24' pnpm exec playwright test "$@" || status=$?

for dir in test-results playwright-report coverage; do
    if [ -d "$work/$dir" ]; then
        rm -rf "${src:?}/$dir"
        cp -r "$work/$dir" "$src/$dir"
    fi
done
exit "$status"

#!/usr/bin/env bash
set -euo pipefail

# GitHub's disposable Linux runners have no /Volumes mount. Keep the same
# scratch contract as local runs; grant only its leaf to the invoking runner.
# Never sudo or change ownership on a developer's local extension volume.
if [[ "${GITHUB_ACTIONS:-}" == "true" && "${RUNNER_OS:-}" == "Linux" ]]; then
  sudo install -d -m 0755 -o "$(id -u)" -g "$(id -g)" /Volumes/extension/tmp/humanagent
fi

python3 scripts/install-appsdk-cli.py
python3 scripts/install-appsdk-table-engine.py
npm install -g playwright
playwright install --with-deps chromium

#!/usr/bin/env bash
set -euo pipefail
python3 scripts/install-appsdk-cli.py
python3 scripts/install-appsdk-table-engine.py
npm install -g playwright
playwright install --with-deps chromium

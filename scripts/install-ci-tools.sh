#!/usr/bin/env bash
set -euo pipefail
bash scripts/install-table-engine.sh
cargo install --locked --git https://github.com/Jasonzhangf/appsdk.git --rev 75c5b63690dbfde0580a0ab4a5f85a94ac80519b pipeline_runtime --bin dagpipe
npm install -g playwright
playwright install --with-deps chromium

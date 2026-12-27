# Git Worktree, Build, PR, Main Sync & Staged Drain OTA Workflow

Every approved code change follows this exact end-to-end delivery loop.

## 1. Exclusive Worktree & Isolated Target Setup

Never edit `/Volumes/extension/code/humanagent` directly. Always work in an exclusive worktree under `/Volumes/extension/playground/humanagent/` (cap 20) with a dedicated `CARGO_TARGET_DIR` (prevents cross-worktree cache corruption).

```sh
git -C /Volumes/extension/code/humanagent fetch origin
~/.local/bin/wt-new <slug>
git -C /Volumes/extension/code/humanagent worktree list | wc -l   # must stay < 20
export WORKTREE=/Volumes/extension/playground/humanagent/<slug>-<yyyymmdd>
export CARGO_TARGET_DIR=/Volumes/extension/tmp/humanagent/target-<slug>
mkdir -p "$CARGO_TARGET_DIR"
cd "$WORKTREE"
```

## 2. Build & Verification Matrix

Run the checks matching what you changed:

```sh
# 1. Governance & Zero-Branch Circuit Netlist
chip-netlist build --root . --strict
python3 ~/.agents/skills/table-driven-architecture/scripts/table_tool.py check-standard --root . --strict
appsdk verify .

# 2. Slow-Evolution Bedrock & Quality Gates
node scripts/slow-evolution-gate.mjs --base origin/main
node scripts/quality-gates.mjs
node --test tests/release/slow-evolution-gate.test.mjs

# 3. Focused Rust Tests (always with isolated CARGO_TARGET_DIR)
cargo test -p ha-config --test lean_role_contract
cargo test -p ha-operators --lib
cargo test -p ha-store --lib
cargo test -p ha-ui --lib
# Add ha-runtime / ha-server / ha-plugins tests covering edited files

# 4. Contract Sync (when ha-types / route/op contracts change)
pnpm run verify:contract

# 5. Web/WASM UI Rebuild & Multi-Client Sync (mandatory whenever crates/ha-ui changes)
cargo build --release --target wasm32-unknown-unknown -p ha-ui
cp "$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/ha_ui.wasm" docs/ui/v2/ha_ui.wasm
node scripts/sync-client-wasm-ui.mjs --write-manifest
node scripts/sync-client-wasm-ui.mjs --dest clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI
pnpm run test:ui:design
pnpm run test:ui:behavior

# 6. Empirical Verification (mandatory before shipping runtime/UI changes)
pnpm run verify:self-proof
pnpm run e2e:ui:v2
# (or: pnpm run verify:empirical)
```

## 3. Commit, PR, Merge & Local `main` Sync

1. Stage explicit file paths only (never `git add -A` blindly when unrelated untracked files exist).
2. Commit with a clear message; include `BUG-...` whenever touching Tier 1 Bedrock or indexed chip files.
3. Re-run `slow-evolution-gate.mjs --base origin/main` and (if applicable) `chip-change-gate check --root . --receipt <receipt> --range origin/main...HEAD --commit-msg "$(git log -1 --pretty=%B)" --enforce-zero-branch`.
4. Push branch and open PR against `main`:
   ```sh
   git push -u origin HEAD
   gh pr create --base main --title "<concise title>" --body "<summary + verification evidence>"
   ```
5. Merge PR to `origin/main` (after checks pass):
   ```sh
   gh pr merge <pr-number> --squash --delete-branch
   ```
6. Fast-forward local `main` (never commit directly on local `main`):
   ```sh
   git -C /Volumes/extension/code/humanagent fetch origin
   git -C /Volumes/extension/code/humanagent pull --ff-only origin main
   git -C /Volumes/extension/code/humanagent status -sb   # expect: ## main...origin/main
   ```

## 4. Release & OTA Modes (`scripts/stage-ota-release.sh`)

Never call `humanagent-rs daemon restart` for normal releases (it interrupts active inference).

| Mode | Command | Effect |
| --- | --- | --- |
| Web/WASM UI hot swap | `bash scripts/stage-ota-release.sh --ui-only` | Builds `ha-ui` WASM, updates `docs/ui/v2/ha_ui.wasm`, manifest, and iOS `OfflineUI`; kernel binary untouched, zero restart |
| Sidecar plugin partial OTA | `bash scripts/stage-ota-release.sh --plugin <id> [--plugin-version <ver>] [--manifest <path>]` | Stages isolated plugin version without restarting `humanagent-rs` |
| Standard Staged Drain OTA | `CARGO_TARGET_DIR=/Volumes/extension/tmp/humanagent/target-ota bash scripts/stage-ota-release.sh` | Builds release `humanagent-rs`, stages under `~/.humanagent/releases/pending/`, notifies daemon via SSE (`重启更新 ->`) |
| Seal Tier 1 Bedrock baseline | `CARGO_TARGET_DIR=/Volumes/extension/tmp/humanagent/target-seal bash scripts/stage-ota-release.sh --seal-bedrock` | Performs Staged Drain OTA AND seals immutable `~/.humanagent/releases/bedrock/humanagent-rs` (`0555`) + `bedrock.json` |

Verify post-stage state:
```sh
curl -s http://127.0.0.1:10086/api/query/daemon/releases | python3 -m json.tool
cat ~/.humanagent/releases/bedrock/bedrock.json
```

### Platform Client Signing

- macOS app install/signing (never ad-hoc `codesign -s -`): `bash scripts/install-macos-signed.sh`.
- Android/Harmony signing & OTA: `.agents/skills/client-signing-and-ota/SKILL.md`.

## 5. Mandatory Post-Ship Cleanup

Remove the temporary worktree, local merged branch, and isolated Cargo target directories immediately after shipping:

```sh
git -C /Volumes/extension/code/humanagent worktree remove --force "$WORKTREE"
git -C /Volumes/extension/code/humanagent branch -D <branch-name> 2>/dev/null || true
rm -rf "$CARGO_TARGET_DIR" /Volumes/extension/tmp/humanagent/target-seal
git -C /Volumes/extension/code/humanagent worktree list | wc -l
```

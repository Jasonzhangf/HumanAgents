---
name: harmony-client-build
description: 在 macOS 本机使用 DevEco Studio 编译、签名、校验、归档并安装 HumanAgent 鸿蒙客户端（clients/harmony / ai.humanagent.mobile）。修改 clients/harmony/、打包 .hap 或通过 hdc 部署鸿蒙真机时使用。
disable-model-invocation: true
user-invocable: true
---

# HarmonyOS Client Build & Deploy（HumanAgent）

本 Skill 是 `clients/harmony/`（Bundle `ai.humanagent.mobile`）在 macOS 本机编译、签名、校验、归档与真机安装的唯一标准流程。

## 1. 工具链探测硬约束

严禁仅凭默认 `PATH` 下的 `which hvigorw`、`which ohpm` 或 `which hdc` 判定本机未安装 DevEco Studio。

固定检查 `/Applications/DevEco-Studio.app/Contents` 并按如下方式导出环境变量：

```bash
export DEVECO_STUDIO_HOME=/Applications/DevEco-Studio.app/Contents
export JAVA_HOME="$DEVECO_STUDIO_HOME/jbr/Contents/Home"
export DEVECO_NODE_HOME="$DEVECO_STUDIO_HOME/tools/node"
export DEVECO_SDK_HOME="$DEVECO_STUDIO_HOME/sdk"
export PATH="$JAVA_HOME/bin:$DEVECO_NODE_HOME/bin:$DEVECO_STUDIO_HOME/tools/hvigor/bin:$DEVECO_SDK_HOME/default/openharmony/toolchains:$PATH"
```

## 2. 编译前检查

1. **先用系统 Node（≥ 22.6）跑单测与契约测试**（在切到 DevEco 内置 Node 之前执行）：
   ```bash
   node --test clients/harmony/tests/endpoint.test.mjs tests/ui/harmony-client-contract.mjs
   ```
2. **升级版本号**：编辑 `clients/harmony/AppScope/app.json5`，同步递增 `versionCode`（整数）与 `versionName`（例如 `"0.1.9"`）。
3. **准备本地 `build-profile.json5`**（已在 `.gitignore` 中忽略，严禁提交到 Git）：
   ```bash
   cd clients/harmony
   test -f build-profile.json5 || cp build-profile.example.json5 build-profile.json5
   ```

## 3. 编译无签名 `.hap`

在 `clients/harmony/` 目录执行：

```bash
hvigorw assembleHap --mode module -p module=entry@default -p product=default -p buildMode=debug --no-daemon
```

产物路径：`clients/harmony/entry/build/default/outputs/default/entry-default-unsigned.hap`。

### ArkTS 编译避坑点

- **禁止内联对象字面量类型**（`arkts-no-obj-literals-as-types` / `arkts-no-untyped-obj-literals`）：在 `.ets` 中把 `JSON.parse(...) as { ok?: boolean }` 与返回 `{ winner, discovered }` 改为显式声明的 `interface`。
- **保持纯 `.ts` 模块无 `@kit.*` 依赖**：`endpoint.ts`、`floating-state.ts`、`bootstrap.ts`、`bridge.ts`、`inbound-share.ts` 会被 Node 直接导入执行单测，所有 `@kit.*` 导入仅放在 `.ets` 文件中。
- **保留 `Index.ets` 触摸穿透回归约束**：必须保持 `if (this.pickerVisible || Boolean(this.pageError) || this.loading) { WithTheme` 条件挂载，不得添加全屏 `.hitTestBehavior(HitTestMode.Transparent)`。

## 4. 本地签名、校验与归档

本机签名材料目录：`~/.ohos/humanagent/`（debug 默认使用；release 证书与 profile 位于 `~/.ohos/humanagent/release/`）。

**安全红线**：密码仅读入 shell 变量传入工具，严禁在终端打印或提交到 Git；校验临时目录严格使用 `/Volumes/extension/tmp/humanagent/verify/`，严禁使用 `/tmp`。

```bash
set -euo pipefail
VERSION="$(node -e "console.log(JSON.parse(require('fs').readFileSync('AppScope/app.json5','utf8')).app.versionName)")"
IN_HAP="entry/build/default/outputs/default/entry-default-unsigned.hap"
OUT_HAP="$HOME/.humanagent/updates/humanagent-harmony-${VERSION}.hap"
PASS="$(tr -d '\r\n' < "$HOME/.ohos/humanagent/humanagent.pass")"

"$JAVA_HOME/bin/java" -jar "$DEVECO_SDK_HOME/default/openharmony/toolchains/lib/hap-sign-tool.jar" sign-app \
  -keyAlias humanagent \
  -signAlg SHA256withECDSA \
  -mode localSign \
  -appCertFile "$HOME/.ohos/humanagent/HumanAgent_Development.cer" \
  -profileFile "$HOME/.ohos/humanagent/HumanAgent_Debug.p7b" \
  -inFile "$IN_HAP" \
  -keystoreFile "$HOME/.ohos/humanagent/humanagent.p12" \
  -outFile "$OUT_HAP" \
  -keyPwd "$PASS" \
  -keystorePwd "$PASS" \
  -signCode 1

VERIFY_DIR="/Volumes/extension/tmp/humanagent/verify"
rm -rf "$VERIFY_DIR" && mkdir -p "$VERIFY_DIR"
"$JAVA_HOME/bin/java" -jar "$DEVECO_SDK_HOME/default/openharmony/toolchains/lib/hap-sign-tool.jar" verify-app \
  -inFile "$OUT_HAP" \
  -outCertChain "$VERIFY_DIR/cert.cer" \
  -outProfile "$VERIFY_DIR/profile.p7b"
rm -rf "$VERIFY_DIR"
```

确认输出包含 `sign-app success`、`verify codesign success`、`verify-app success`。

若覆盖安装报指纹不一致，先用 `hdc -t <target> shell bm dump -n ai.humanagent.mobile | rg fingerprint` 核对设备已装应用证书指纹，再用匹配证书重签。

## 5. `hdc` 真机覆盖安装与验收

```bash
hdc list targets
# 从输出选取目标地址 <target>（如 192.168.0.86:39681）
hdc -t "<target>" install -r "$OUT_HAP"
hdc -t "<target>" shell bm dump -n ai.humanagent.mobile | rg -n '"versionCode"|"versionName"|"appProvisionType"'
hdc -t "<target>" shell aa start -a EntryAbility -b ai.humanagent.mobile
```

验收要点：
- `install -r` 返回 `install bundle successfully.`
- `bm dump` 确认 `versionCode` 与 `versionName` 已更新为目标版本。
- `aa start` 返回 `start ability successfully.` 且应用无闪退。

## 6. 交付前 hygiene

1. 确认 `git status` 不含本地 `build-profile.json5`、`build/` 或签名文件。
2. 如修改了源码或契约，重跑 `node --test clients/harmony/tests/endpoint.test.mjs tests/ui/harmony-client-contract.mjs` 与 `pnpm run test:gates`。
3. 在独占 worktree 提交并推送至 `origin/main`（若仅改文档/Skill 可跳过无关编译步骤）。

#!/usr/bin/env node
/**
 * HumanAgent QQ Bot QR-Pair Helper (Official Tencent SDK).
 *
 * Steady-state gateway, WebSocket, inbound coalescing, status, and outbound send
 * are implemented natively in Rust (`crates/ha-runtime/src/qqbot_native.rs`).
 * This minimal script ONLY owns `qr-pair` (`@tencent-connect/qqbot-connector` + `qrcode`).
 */
import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

const HOME = os.homedir();
const DEFAULT_STATE_DIR = path.join(HOME, ".humanagent", "qqbot", "state");

const CREDENTIALS_FILE = "credentials.json";
const ACTIVE_BOT_FILE = "active-bot.json";
const BOT_PROFILES_FILE = "bot-profiles.json";
const TARGET_FILE = "target.json";
const QR_SESSION_FILE = "qr-session.json";

async function loadSdkModules() {
  const searchRoots = [
    path.join(HOME, ".humanagent", "qqbot", "package.json"),
    path.join(HOME, ".local", "share", "qqbot-channel", "package.json"),
  ];
  let lastErr = null;
  for (const pkgPath of searchRoots) {
    if (!fs.existsSync(pkgPath)) continue;
    try {
      const req = createRequire(pkgPath);
      const loadMod = async (name) => {
        try {
          return req(name);
        } catch {
          const baseDir = path.join(path.dirname(pkgPath), "node_modules", ...name.split("/"));
          const subPkg = JSON.parse(fs.readFileSync(path.join(baseDir, "package.json"), "utf8"));
          const entry =
            subPkg?.exports?.["."]?.import
            || subPkg?.exports?.["."]?.default
            || subPkg?.module
            || subPkg?.main
            || "index.js";
          const entryPath = path.resolve(baseDir, typeof entry === "string" ? entry : entry.default || "index.js");
          return await import(pathToFileURL(entryPath).href);
        }
      };
      const qqbotNode = await loadMod("@tencent-connect/qqbot-nodejs");
      const qqbotConn = await loadMod("@tencent-connect/qqbot-connector");
      const QRCodeMod = await loadMod("qrcode");
      const QRCode = QRCodeMod?.default || QRCodeMod;
      return { qqbotNode, qqbotConn, QRCode };
    } catch (e) {
      lastErr = e;
    }
  }
  throw new Error(
    `QQBot SDK not installed (checked ~/.humanagent/qqbot and ~/.local/share/qqbot-channel): ${lastErr?.message || "not found"}`,
  );
}

function parseArgs(argv) {
  const flags = {};
  const pos = [];
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a.startsWith("--")) {
      const eq = a.indexOf("=");
      if (eq !== -1) {
        flags[a.slice(2, eq)] = a.slice(eq + 1);
      } else {
        const k = a.slice(2);
        const next = argv[i + 1];
        if (next === undefined || next.startsWith("--")) {
          flags[k] = true;
        } else {
          flags[k] = next;
          i += 1;
        }
      }
    } else {
      pos.push(a);
    }
  }
  return { command: pos[0] || "qr-pair", flags };
}

async function ensureDir(dir) {
  await fsp.mkdir(dir, { recursive: true, mode: 0o700 });
  await fsp.chmod(dir, 0o700).catch(() => {});
}

async function writeJson0600(file, obj) {
  await ensureDir(path.dirname(file));
  const tmp = `${file}.tmp-${process.pid}-${Date.now()}`;
  await fsp.writeFile(tmp, `${JSON.stringify(obj, null, 2)}\n`, { mode: 0o600 });
  await fsp.chmod(tmp, 0o600).catch(() => {});
  await fsp.rename(tmp, file);
}

async function readJsonSafe(file) {
  try {
    return JSON.parse(await fsp.readFile(file, "utf8"));
  } catch {
    return null;
  }
}

async function loadAllCredentials(stateDir) {
  const parsed = await readJsonSafe(path.join(stateDir, CREDENTIALS_FILE));
  if (!parsed) return [];
  let list = Array.isArray(parsed) ? parsed : [parsed];
  const out = [];
  const seen = new Set();
  for (const entry of list) {
    if (entry && typeof entry === "object" && !("appSecret" in entry) && "credentials" in entry) {
      const inner = Array.isArray(entry.credentials) ? entry.credentials : [entry.credentials];
      list = list.concat(inner);
      continue;
    }
    if (entry?.appId && entry?.appSecret) {
      const appId = String(entry.appId).trim();
      if (appId && !seen.has(appId)) {
        seen.add(appId);
        out.push({ appId, appSecret: String(entry.appSecret) });
      }
    }
  }
  return out;
}

async function writeActiveAppId(stateDir, appId) {
  if (!appId) {
    await fsp.rm(path.join(stateDir, ACTIVE_BOT_FILE), { force: true }).catch(() => {});
    return;
  }
  await writeJson0600(path.join(stateDir, ACTIVE_BOT_FILE), {
    appId: String(appId).trim(),
    updatedAt: new Date().toISOString(),
  });
}

async function resolveBotProfile(qqbotNode, creds, stateDir) {
  const profilesFile = path.join(stateDir, BOT_PROFILES_FILE);
  const profiles = (await readJsonSafe(profilesFile)) || {};
  if (!qqbotNode?.QQBot) return profiles[creds.appId] || null;
  try {
    const bot = new qqbotNode.QQBot({ appId: creds.appId, appSecret: creds.appSecret });
    const me = await Promise.race([
      bot.api.get("/users/@me"),
      new Promise((_, rej) => setTimeout(() => rej(new Error("profile timeout")), 5000)),
    ]);
    if (me && (me.username || me.id)) {
      const next = {
        appId: creds.appId,
        botId: me.id ? String(me.id) : null,
        botName: me.username ? String(me.username) : null,
        avatar: me.avatar ? String(me.avatar) : null,
        shareUrl: me.share_url ? String(me.share_url) : null,
        updatedAt: new Date().toISOString(),
      };
      profiles[creds.appId] = next;
      await writeJson0600(profilesFile, profiles).catch(() => {});
      return next;
    }
  } catch {
    // Keep cached profile if live lookup fails
  }
  return profiles[creds.appId] || null;
}

async function cmdQrPair(stateDir) {
  await ensureDir(stateDir);
  const { qqbotConn, QRCode } = await loadSdkModules();
  const qrFile = path.join(stateDir, QR_SESSION_FILE);
  await writeJson0600(qrFile, { status: "starting", updatedAt: new Date().toISOString() });

  await new Promise((resolve) => {
    let finished = false;
    let stopFn = null;
    const finish = () => {
      if (finished) return;
      finished = true;
      try {
        stopFn?.();
      } catch {}
      resolve();
    };
    process.on("SIGTERM", finish);
    process.on("SIGINT", finish);

    stopFn = qqbotConn.startQrConnect(
      {
        onQrDisplayed: async (url) => {
          try {
            const qrDataUrl = await QRCode.toDataURL(url, { width: 280, margin: 2 });
            await writeJson0600(qrFile, {
              status: "waiting_scan",
              qrUrl: url,
              qrDataUrl,
              updatedAt: new Date().toISOString(),
            });
          } catch (e) {
            await writeJson0600(qrFile, {
              status: "error",
              error: e?.message || String(e),
              updatedAt: new Date().toISOString(),
            });
          }
        },
        onQrExpired: async () => {
          await writeJson0600(qrFile, { status: "expired", updatedAt: new Date().toISOString() });
        },
        onSuccess: async (credentials) => {
          try {
            const incoming = (Array.isArray(credentials) ? credentials : [credentials]).filter(
              (c) => c?.appId && c?.appSecret,
            );
            const existing = await loadAllCredentials(stateDir);
            const mergedMap = new Map();
            for (const c of existing) mergedMap.set(c.appId, c);
            for (const c of incoming) {
              mergedMap.set(String(c.appId).trim(), {
                appId: String(c.appId).trim(),
                appSecret: String(c.appSecret),
              });
            }
            const merged = [...mergedMap.values()];
            const first = incoming[0] || merged[0] || {};
            await writeJson0600(path.join(stateDir, CREDENTIALS_FILE), merged);
            if (first.appId) {
              await writeActiveAppId(stateDir, first.appId);
              const sdk = await loadSdkModules().catch(() => null);
              await resolveBotProfile(sdk?.qqbotNode, first, stateDir).catch(() => null);
            }
            if (first.userOpenid) {
              await writeJson0600(path.join(stateDir, TARGET_FILE), {
                scope: "c2c",
                targetId: first.userOpenid,
                senderId: first.userOpenid,
                boundAt: new Date().toISOString(),
                boundVia: "qr_connect",
              });
            }
            await writeJson0600(qrFile, {
              status: "scanned",
              appId: first.appId || null,
              updatedAt: new Date().toISOString(),
            });
          } catch (e) {
            await writeJson0600(qrFile, {
              status: "error",
              error: e?.message || String(e),
              updatedAt: new Date().toISOString(),
            });
          }
          finish();
        },
        onFailure: async (err) => {
          await writeJson0600(qrFile, {
            status: "error",
            error: err?.message || String(err),
            updatedAt: new Date().toISOString(),
          });
          finish();
        },
      },
      { displayQrCodeToConsole: false },
    );
  });
}

const { command, flags } = parseArgs(process.argv.slice(2));
const stateDir = typeof flags["state-dir"] === "string" && flags["state-dir"].trim()
  ? flags["state-dir"].trim()
  : DEFAULT_STATE_DIR;

(async () => {
  if (command === "qr-pair") {
    await cmdQrPair(stateDir);
  } else {
    throw new Error(`unsupported qqbot-bridge command: ${command} (only qr-pair is supported; steady-state runs in native Rust)`);
  }
})().catch((e) => {
  process.stderr.write(`${JSON.stringify({ ok: false, error: e?.message || String(e) })}\n`);
  process.exit(1);
});

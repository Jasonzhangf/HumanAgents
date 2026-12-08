#!/usr/bin/env node
/**
 * HumanAgent Integrated QQ Bot Bridge (Zero-Collab, Official Tencent SDK).
 *
 * Capabilities:
 *  1. `qr-pair`: Tencent official QR code login (`@tencent-connect/qqbot-connector`),
 *     renders PNG data URL via `qrcode` and persists `credentials.json` (0600).
 *  2. `gateway`: Single persistent WebSocket gateway (`@tencent-connect/qqbot-nodejs`)
 *     with C2C target binding (open or bindCode), inbound image/file downloads,
 *     30s trailing / 60s hard-cap sliding message coalescing (text + images merged),
 *     and direct HTTP callback to HumanAgent Daemon (`POST /api/qqbot/inbound`).
 *  3. `send`: Outbound text, image (`sendImage`), and file (`sendFile`) sender with
 *     append-only `send-receipts.jsonl`.
 *  4. `status`: Offline/live JSON status snapshot for HumanAgent UI & API.
 */
import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";

const HOME = os.homedir();
const DEFAULT_STATE_DIR = path.join(HOME, ".humanagent", "qqbot", "state");
const LEGACY_STATE_DIR = path.join(HOME, ".local", "share", "qqbot-channel", "state");

const CREDENTIALS_FILE = "credentials.json";
const ACTIVE_BOT_FILE = "active-bot.json";
const BOT_PROFILES_FILE = "bot-profiles.json";
const TARGET_FILE = "target.json";
const PAIRING_FILE = "pairing.json";
const QR_SESSION_FILE = "qr-session.json";
const GATEWAY_STATUS_FILE = "gateway-status.json";
const INBOX_FILE = "inbox.jsonl";
const SEND_RECEIPTS_FILE = "send-receipts.jsonl";
const REF_INDEX_FILE = "ref-index.json";

const MAX_INBOUND_ATTACHMENT_BYTES = 110 * 1024 * 1024;
const INBOUND_DOWNLOAD_TIMEOUT_MS = 30_000;

function positiveDuration(val, fallback) {
  const n = Number(val);
  return Number.isFinite(n) && n > 0 ? n : fallback;
}

const MESSAGE_BATCH_WINDOW_MS = positiveDuration(process.env.HA_QQBOT_BATCH_WINDOW_MS, 30_000);
const MESSAGE_BATCH_MAX_WAIT_MS = positiveDuration(process.env.HA_QQBOT_BATCH_MAX_WAIT_MS, 60_000);

// Resolve official SDKs from ~/.humanagent/qqbot/node_modules or legacy ~/.local/share/qqbot-channel/node_modules.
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
      return { qqbotNode, qqbotConn, QRCode, resolvedFrom: path.dirname(pkgPath) };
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
  return { command: pos[0] || "status", flags, pos };
}

function maskId(v) {
  const s = String(v ?? "");
  if (!s) return "";
  if (s.length <= 8) return `${s[0]}***`;
  return `${s.slice(0, 4)}...${s.slice(-4)}`;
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

async function appendJsonl(file, obj) {
  await ensureDir(path.dirname(file));
  await fsp.appendFile(file, `${JSON.stringify(obj)}\n`, { mode: 0o600 });
  await fsp.chmod(file, 0o600).catch(() => {});
}

/** Auto-import credentials/target from legacy ~/.local/share/qqbot-channel/state if present and local missing. */
async function maybeMigrateLegacyState(stateDir) {
  await ensureDir(stateDir);
  for (const name of [CREDENTIALS_FILE, TARGET_FILE]) {
    const dst = path.join(stateDir, name);
    const src = path.join(LEGACY_STATE_DIR, name);
    if (!fs.existsSync(dst) && fs.existsSync(src)) {
      try {
        const raw = await fsp.readFile(src, "utf8");
        await fsp.writeFile(dst, raw, { mode: 0o600 });
        await fsp.chmod(dst, 0o600).catch(() => {});
      } catch {
        // Ignore read failure on legacy state
      }
    }
  }
}

async function loadAllCredentials(stateDir) {
  const parsed = await readJsonSafe(path.join(stateDir, CREDENTIALS_FILE));
  if (!parsed) return [];
  let list = Array.isArray(parsed) ? parsed : [parsed];
  const out = [];
  const seen = new Set();
  for (let entry of list) {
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

async function readActiveAppId(stateDir) {
  const obj = await readJsonSafe(path.join(stateDir, ACTIVE_BOT_FILE));
  return obj?.appId ? String(obj.appId).trim() : null;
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

async function loadCredentials(stateDir) {
  const all = await loadAllCredentials(stateDir);
  if (all.length === 0) throw new Error("credentials missing");
  const activeId = await readActiveAppId(stateDir);
  if (activeId) {
    const found = all.find((c) => c.appId === activeId);
    if (found) return found;
  }
  return all[0];
}

async function resolveBotProfile(qqbotNode, creds, stateDir, forceRefresh = false) {
  const profilesFile = path.join(stateDir, BOT_PROFILES_FILE);
  const profiles = (await readJsonSafe(profilesFile)) || {};
  const cached = profiles[creds.appId];
  if (cached?.botName && !forceRefresh) return cached;
  if (!qqbotNode?.QQBot) return cached || null;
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
  return cached || null;
}

async function readTarget(stateDir) {
  const t = await readJsonSafe(path.join(stateDir, TARGET_FILE));
  if (t && typeof t.targetId === "string" && t.targetId.length > 0) {
    return {
      scope: t.scope === "group" ? "group" : "c2c",
      targetId: t.targetId,
      senderId: t.senderId || t.targetId,
      boundAt: t.boundAt || null,
    };
  }
  return null;
}

function isPidAlive(pid) {
  const n = Number(pid);
  if (!Number.isInteger(n) || n <= 1) return false;
  try {
    process.kill(n, 0);
    return true;
  } catch {
    return false;
  }
}

function sanitizeSeg(value, fallback) {
  const safe = String(value ?? "")
    .trim()
    .replace(/[/\\\0]/g, "_")
    .replace(/[^A-Za-z0-9._-]/g, "_")
    .slice(0, 120);
  return safe || fallback;
}

function extForAttachment(att) {
  const ct = String(att?.content_type ?? "").toLowerCase().split(";")[0].trim();
  const map = {
    "image/png": ".png",
    "image/jpeg": ".jpg",
    "image/gif": ".gif",
    "image/webp": ".webp",
    "image/bmp": ".bmp",
    "audio/mpeg": ".mp3",
    "audio/mp4": ".m4a",
    "audio/ogg": ".ogg",
    "video/mp4": ".mp4",
    "application/pdf": ".pdf",
    "text/plain": ".txt",
  };
  if (map[ct]) return map[ct];
  const ext = path.extname(String(att?.filename ?? ""));
  if (ext && ext.length > 1 && ext.length <= 16) return ext;
  if (ct.startsWith("image/")) return ".jpg";
  return ".bin";
}

async function downloadInboundAttachment({ att, stateDir, conversationId, messageId, index }) {
  const filename = String(att?.filename ?? `attachment-${index}`).trim();
  const contentType = String(att?.content_type ?? "");
  const url = att?.url;
  if (typeof url !== "string" || !url) {
    return { ok: false, filename, contentType, error: "ATTACHMENT_URL_MISSING" };
  }
  const dir = path.join(
    stateDir,
    "attachments",
    sanitizeSeg(conversationId, "conv"),
    sanitizeSeg(messageId, "msg"),
  );
  const ext = extForAttachment(att);
  const base = sanitizeSeg(path.basename(filename, path.extname(filename)), `att-${index}`);
  const filePath = path.join(dir, `${String(index).padStart(2, "0")}-${base}${ext}`);
  const tmpPath = `${filePath}.tmp-${process.pid}-${Date.now()}`;
  try {
    await ensureDir(dir);
    const resp = await fetch(url, {
      redirect: "follow",
      signal: AbortSignal.timeout(INBOUND_DOWNLOAD_TIMEOUT_MS),
    });
    if (!resp.ok || !resp.body) throw new Error(`HTTP_${resp.status}`);
    let size = 0;
    const source = Readable.fromWeb(resp.body);
    source.on("data", (chunk) => {
      size += chunk.length;
      if (size > MAX_INBOUND_ATTACHMENT_BYTES) {
        source.destroy(new Error("ATTACHMENT_TOO_LARGE"));
      }
    });
    await pipeline(source, fs.createWriteStream(tmpPath, { mode: 0o600 }));
    await fsp.rename(tmpPath, filePath);
    return { ok: true, path: filePath, filename: path.basename(filePath), contentType, size };
  } catch (e) {
    await fsp.rm(tmpPath, { force: true }).catch(() => {});
    return { ok: false, filename, contentType, error: e?.message || String(e) };
  }
}

/** 30s trailing / 60s max-wait sliding batch queue (ported from AppSDK qqbot-receiver). */
function createBatchQueue({ windowMs, maxWaitMs, flush }) {
  const batches = new Map();
  let inflight = 0;
  const deferredQuiet = new Set();
  const deferredMax = new Set();
  const fired = new Set();
  let seq = 0;

  const clearTimers = (b) => {
    if (b.timer) clearTimeout(b.timer);
    if (b.maxTimer) clearTimeout(b.maxTimer);
    b.timer = null;
    b.maxTimer = null;
  };

  const startFlush = (b) => {
    if (!b || fired.has(b.batchId)) return;
    fired.add(b.batchId);
    deferredQuiet.delete(b);
    deferredMax.delete(b);
    batches.delete(b.key);
    clearTimers(b);
    Promise.resolve().then(() => flush(b)).catch(() => {});
  };

  const quietFired = (b) => {
    b.timer = null;
    if (fired.has(b.batchId)) return;
    if (inflight > 0) {
      deferredQuiet.add(b);
      return;
    }
    startFlush(b);
  };

  const maxFired = (b) => {
    b.maxTimer = null;
    if (fired.has(b.batchId)) return;
    if (inflight > 0) {
      deferredMax.add(b);
      return;
    }
    startFlush(b);
  };

  return {
    beginMessage() {
      inflight += 1;
    },
    endMessage() {
      inflight = Math.max(0, inflight - 1);
      if (inflight !== 0) return;
      for (const b of [...deferredMax]) {
        deferredMax.delete(b);
        startFlush(b);
      }
      const now = Date.now();
      for (const b of [...deferredQuiet]) {
        deferredQuiet.delete(b);
        if (now >= b.quietDeadlineMs) {
          startFlush(b);
        } else {
          if (b.timer) clearTimeout(b.timer);
          b.timer = setTimeout(() => quietFired(b), Math.max(0, b.quietDeadlineMs - now));
        }
      }
    },
    enqueue(key, item, meta) {
      const now = Date.now();
      let b = batches.get(key);
      if (!b) {
        b = {
          key,
          batchId: `ha-qq-batch-${now}-${++seq}`,
          meta,
          items: [],
          timer: null,
          maxTimer: null,
          quietDeadlineMs: now + windowMs,
          maxDeadlineMs: now + maxWaitMs,
        };
        batches.set(key, b);
        b.maxTimer = setTimeout(() => maxFired(b), maxWaitMs);
      }
      b.items.push(item);
      b.meta = meta;
      b.quietDeadlineMs = now + windowMs;
      if (b.timer) clearTimeout(b.timer);
      b.timer = setTimeout(() => quietFired(b), windowMs);
      return b;
    },
    flushAll() {
      for (const b of [...batches.values()]) startFlush(b);
    },
  };
}

// --------------------------------------------------------------------------- commands

async function cmdStatus(stateDir) {
  await maybeMigrateLegacyState(stateDir);
  let sdkInstalled = false;
  let sdkRoot = null;
  let qqbotNode = null;
  try {
    const sdk = await loadSdkModules();
    sdkInstalled = true;
    sdkRoot = sdk.resolvedFrom;
    qqbotNode = sdk.qqbotNode;
  } catch {
    sdkInstalled = false;
  }
  const allCreds = await loadAllCredentials(stateDir);
  let creds = null;
  try {
    creds = await loadCredentials(stateDir);
  } catch {
    creds = null;
  }
  const bots = [];
  for (const c of allCreds) {
    const prof = await resolveBotProfile(qqbotNode, c, stateDir, false);
    bots.push({
      appId: c.appId,
      appIdMasked: maskId(c.appId),
      botName: prof?.botName || `QQ Bot (${maskId(c.appId)})`,
      avatar: prof?.avatar || null,
      shareUrl: prof?.shareUrl || null,
      isActive: Boolean(creds && c.appId === creds.appId),
    });
  }
  const activeBot = bots.find((b) => b.isActive) || bots[0] || null;
  const target = await readTarget(stateDir);
  const gw = await readJsonSafe(path.join(stateDir, GATEWAY_STATUS_FILE));
  const qr = await readJsonSafe(path.join(stateDir, QR_SESSION_FILE));
  const pairing = await readJsonSafe(path.join(stateDir, PAIRING_FILE));
  const gwAlive = gw?.pid ? isPidAlive(gw.pid) : false;
  const result = {
    ok: true,
    sdkInstalled,
    sdkRoot,
    stateDir,
    hasCredentials: Boolean(creds),
    activeAppId: activeBot?.appId || null,
    appIdMasked: activeBot?.appIdMasked || null,
    botName: activeBot?.botName || null,
    botAvatar: activeBot?.avatar || null,
    botShareUrl: activeBot?.shareUrl || null,
    bots,
    targetBound: Boolean(target),
    targetScope: target?.scope || null,
    targetMasked: target ? maskId(target.targetId) : null,
    targetBoundAt: target?.boundAt || null,
    gatewayConnected: Boolean(gw?.connected && gwAlive),
    gatewayEvent: gwAlive ? (gw?.event || "ready") : "stopped",
    gatewayPid: gwAlive ? gw.pid : null,
    gatewayUpdatedAt: gw?.updatedAt || null,
    pairingCode: pairing?.code || null,
    pairingActive: Boolean(pairing?.code && (!pairing.expiresAt || Date.parse(pairing.expiresAt) > Date.now())),
    qrSession: qr
      ? {
          status: qr.status,
          qrUrl: qr.qrUrl || null,
          qrDataUrl: qr.qrDataUrl || null,
          appIdMasked: qr.appId ? maskId(qr.appId) : null,
          error: qr.error || null,
          updatedAt: qr.updatedAt || null,
        }
      : null,
  };
  process.stdout.write(`${JSON.stringify(result)}\n`);
}

async function cmdSelectBot(stateDir, flags) {
  await maybeMigrateLegacyState(stateDir);
  const appId = String(flags["app-id"] || "").trim();
  if (!appId) throw new Error("--app-id is required");
  const all = await loadAllCredentials(stateDir);
  const found = all.find((c) => c.appId === appId);
  if (!found) throw new Error(`bot appId not found: ${maskId(appId)}`);
  await writeActiveAppId(stateDir, found.appId);
  let qqbotNode = null;
  try {
    qqbotNode = (await loadSdkModules()).qqbotNode;
  } catch {}
  const prof = await resolveBotProfile(qqbotNode, found, stateDir, true);
  process.stdout.write(
    `${JSON.stringify({ ok: true, activeAppId: found.appId, appIdMasked: maskId(found.appId), botName: prof?.botName || null })}\n`,
  );
}

async function cmdRemoveBot(stateDir, flags) {
  await maybeMigrateLegacyState(stateDir);
  const appId = String(flags["app-id"] || "").trim();
  if (!appId) throw new Error("--app-id is required");
  const all = await loadAllCredentials(stateDir);
  const remaining = all.filter((c) => c.appId !== appId);
  await writeJson0600(path.join(stateDir, CREDENTIALS_FILE), remaining);
  const activeId = await readActiveAppId(stateDir);
  if (activeId === appId) {
    await writeActiveAppId(stateDir, remaining[0]?.appId || null);
  }
  process.stdout.write(
    `${JSON.stringify({ ok: true, removedAppId: maskId(appId), remainingCount: remaining.length, activeAppId: remaining[0]?.appId || null })}\n`,
  );
}

async function cmdQrPair(stateDir) {
  await ensureDir(stateDir);
  const { qqbotConn, QRCode } = await loadSdkModules();
  const qrFile = path.join(stateDir, QR_SESSION_FILE);
  await writeJson0600(qrFile, {
    status: "starting",
    updatedAt: new Date().toISOString(),
  });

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
          await writeJson0600(qrFile, {
            status: "expired",
            updatedAt: new Date().toISOString(),
          });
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
              await resolveBotProfile(sdk?.qqbotNode, first, stateDir, true).catch(() => null);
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

function parseLeadingHeader(text) {
  const trimmed = String(text ?? "").trimStart();
  if (!trimmed.startsWith("[")) return null;
  const close = trimmed.indexOf("]");
  if (close <= 1) return null;
  const addr = trimmed.slice(1, close).trim();
  if (!addr) return null;
  return { address: addr, header: `[${addr}]`, body: trimmed.slice(close + 1).trimStart() };
}

async function recordRefIndex(stateDir, { refIdx, messageId, text }) {
  const keys = [refIdx, messageId].map((k) => String(k || "").trim()).filter(Boolean);
  if (keys.length === 0) return;
  const parsed = parseLeadingHeader(text);
  const file = path.join(stateDir, REF_INDEX_FILE);
  const map = (await readJsonSafe(file)) || {};
  const entry = {
    address: parsed?.address || "ceo",
    header: parsed?.header || "[CEO]",
    preview: String(text || "").slice(0, 240),
    sentAt: new Date().toISOString(),
  };
  for (const k of keys) map[k] = entry;
  const allKeys = Object.keys(map);
  if (allKeys.length > 500) {
    for (const oldKey of allKeys.slice(0, allKeys.length - 500)) {
      delete map[oldKey];
    }
  }
  await writeJson0600(file, map).catch(() => {});
}

async function extractQuoteInfo(stateDir, msg) {
  let refMsgIdx = String(msg?.refMsgIdx || msg?.ref_msg_idx || "").trim();
  if (!refMsgIdx && Array.isArray(msg?.raw?.message_scene?.ext)) {
    for (const kv of msg.raw.message_scene.ext) {
      if (typeof kv === "string" && kv.startsWith("ref_msg_idx=")) {
        refMsgIdx = kv.slice("ref_msg_idx=".length).trim();
        break;
      }
    }
  }
  let quotedText = "";
  const rawEls = msg?.refElements || msg?.raw?.msg_elements;
  if (Array.isArray(rawEls)) {
    for (const el of rawEls) {
      if (!refMsgIdx && el?.msg_idx) refMsgIdx = String(el.msg_idx).trim();
      const t = el?.text_element?.content || el?.content || el?.text || "";
      if (typeof t === "string" && t.trim()) {
        quotedText = quotedText ? `${quotedText}\n${t.trim()}` : t.trim();
      }
    }
  }
  if (!quotedText && typeof msg?.quotedText === "string") {
    quotedText = msg.quotedText.trim();
  }
  const refId = String(msg?.messageReference?.message_id || msg?.raw?.message_reference?.message_id || "").trim();
  const isQuoteReply = Boolean(refMsgIdx || refId || quotedText);
  if (!isQuoteReply) {
    return { isQuoteReply: false, refMsgIdx: null, quotedText: "", quotedAddress: null };
  }
  let quotedAddress = parseLeadingHeader(quotedText)?.address || null;
  if (!quotedAddress || !quotedText) {
    const map = (await readJsonSafe(path.join(stateDir, REF_INDEX_FILE))) || {};
    const hit = (refMsgIdx && map[refMsgIdx]) || (refId && map[refId]) || null;
    if (hit) {
      if (!quotedAddress && hit.address) quotedAddress = hit.address;
      if (!quotedText && hit.preview) quotedText = hit.preview;
    }
  }
  return {
    isQuoteReply: true,
    refMsgIdx: refMsgIdx || refId || null,
    quotedText,
    quotedAddress,
  };
}

async function handleSlashCommand({ content, bot, replyTarget, daemonUrl }) {
  const trimmed = String(content || "").trim();
  if (!trimmed.startsWith("/")) return false;
  const cmd = trimmed.split(/\s+/)[0].toLowerCase();
  if (cmd === "/list" || cmd === "/ls" || cmd === "/targets") {
    try {
      const resp = await fetch(`${daemonUrl}/api/qqbot/targets`, {
        signal: AbortSignal.timeout(8000),
      });
      const data = await resp.json();
      const lines = ["[CEO] 可用投递目标列表："];
      for (const t of data?.targets || []) {
        const badge = t.busy ? `忙碌(${t.liveCount || 1})` : (t.online === false ? "离线" : "空闲");
        const scope = t.remote ? `远端 ${t.machineId}` : "本机";
        lines.push(`- [${t.address}] ${t.label} (${scope} · ${badge})`);
      }
      lines.push("", "用法：直接发消息默认给 CEO；加前缀 [project] 或 [machine.project] 指定项目；引用机器人消息回复自动路由给原发件方。");
      await bot.sendText(replyTarget, lines.join("\n"));
    } catch (e) {
      await bot.sendText(replyTarget, `[CEO] 获取目标列表失败：${e?.message || e}`).catch(() => {});
    }
    return true;
  }
  if (cmd === "/status") {
    try {
      const [hResp, qResp] = await Promise.all([
        fetch(`${daemonUrl}/api/health`, { signal: AbortSignal.timeout(5000) }),
        fetch(`${daemonUrl}/api/qqbot/status`, { signal: AbortSignal.timeout(5000) }),
      ]);
      const h = await hResp.json().catch(() => ({}));
      const q = await qResp.json().catch(() => ({}));
      const msg = [
        "[CEO] HumanAgent 状态",
        `- 节点：${h?.nodeId || "local"} (${h?.role || "active_ceo"})`,
        `- 当前机器人：${q?.botName || q?.appIdMasked || "已绑定"}`,
        `- 网关状态：${q?.gatewayConnected ? `在线 (PID ${q.gatewayPid})` : "连接中"}`,
        `- 活跃任务数：${h?.tasks ?? "-"}`,
      ].join("\n");
      await bot.sendText(replyTarget, msg);
    } catch (e) {
      await bot.sendText(replyTarget, `[CEO] 状态查询失败：${e?.message || e}`).catch(() => {});
    }
    return true;
  }
  if (cmd === "/help") {
    const help = [
      "[CEO] QQ Bot 使用说明（哪里入哪里出）",
      "- 直接发消息：默认发给全局 CEO",
      "- [project] 内容：发给本机对应项目显式 Agent",
      "- [machine.project] 内容：发给指定机器的项目显式 Agent（如 [homewrt.net-patrol]）",
      "- 引用回复：自动解析被引用消息首行 [xxx] 发回对应 Agent（不并入前一条 30 秒队列）",
      "- 30 秒合并：上一条发出后 30 秒内的连续文字/图片自动合并投递",
      "- /list：列出所有可投递对象",
      "- /status：查看节点与网关状态",
    ].join("\n");
    await bot.sendText(replyTarget, help).catch(() => {});
    return true;
  }
  return false;
}

async function cmdSend(stateDir, flags) {
  await maybeMigrateLegacyState(stateDir);
  const { qqbotNode } = await loadSdkModules();
  const { QQBot, MediaFileType, getMaxUploadSize } = qqbotNode;
  const creds = await loadCredentials(stateDir);
  const target = await readTarget(stateDir);
  if (!target) throw new Error("no bound QQ target yet (send a C2C message or scan QR first)");

  const kind = String(flags.kind || (flags.file ? "image" : "text")).toLowerCase();
  const bot = new QQBot({ appId: creds.appId, appSecret: creds.appSecret });
  const replyTarget = { scope: target.scope, targetId: target.targetId };

  let textContent = typeof flags.text === "string" ? flags.text : "";
  if (!textContent && typeof flags["text-file"] === "string") {
    textContent = await fsp.readFile(flags["text-file"], "utf8");
  }

  if (kind === "text") {
    if (!textContent.trim()) throw new Error("text content is empty");
    const receipt = await bot.sendText(replyTarget, textContent);
    const out = {
      ok: true,
      kind: "text",
      messageId: receipt?.id ?? null,
      timestamp: receipt?.timestamp ?? null,
      refIdx: receipt?.ext_info?.ref_idx ?? null,
    };
    await appendJsonl(path.join(stateDir, SEND_RECEIPTS_FILE), {
      sentAt: new Date().toISOString(),
      toScope: target.scope,
      toUser: target.targetId,
      ...out,
      bytes: textContent.length,
    });
    await recordRefIndex(stateDir, { refIdx: out.refIdx, messageId: out.messageId, text: textContent });
    process.stdout.write(`${JSON.stringify(out)}\n`);
    return;
  }

  const filePath = flags.file;
  if (!filePath || !path.isAbsolute(filePath)) {
    throw new Error("--file must be an absolute path");
  }
  const stat = await fsp.stat(filePath);
  const fileType = kind === "file" ? MediaFileType.FILE : MediaFileType.IMAGE;
  const maxBytes = getMaxUploadSize(fileType);
  if (Number.isFinite(maxBytes) && stat.size > maxBytes) {
    throw new Error(`file exceeds ${kind} limit (${stat.size} > ${maxBytes})`);
  }
  const fileName = flags["file-name"] || path.basename(filePath);
  const caption = textContent.trim() || undefined;
  const res =
    fileType === MediaFileType.IMAGE
      ? await bot.sendImage(replyTarget, { localPath: filePath }, caption ? { content: caption } : undefined)
      : await bot.sendFile(replyTarget, { localPath: filePath }, { fileName, content: caption });
  const out = {
    ok: true,
    kind,
    filePath,
    fileName,
    messageId: res?.message?.id ?? null,
    timestamp: res?.message?.timestamp ?? null,
    fileUuid: res?.upload?.file_uuid ?? null,
  };
  await appendJsonl(path.join(stateDir, SEND_RECEIPTS_FILE), {
    sentAt: new Date().toISOString(),
    toScope: target.scope,
    toUser: target.targetId,
    ...out,
    bytes: stat.size,
  });
  await recordRefIndex(stateDir, { refIdx: null, messageId: out.messageId, text: caption || fileName });
  process.stdout.write(`${JSON.stringify(out)}\n`);
}

async function cmdGateway(stateDir, flags) {
  await maybeMigrateLegacyState(stateDir);
  const daemonUrl = String(flags["daemon-url"] || process.env.HA_DAEMON_URL || "http://127.0.0.1:10086").replace(/\/+$/, "");
  const { qqbotNode } = await loadSdkModules();
  const { QQBot } = qqbotNode;
  const creds = await loadCredentials(stateDir);
  const statusPath = path.join(stateDir, GATEWAY_STATUS_FILE);

  const writeGwStatus = async (event, connected, extra = {}) => {
    await writeJson0600(statusPath, {
      pid: process.pid,
      event,
      connected,
      daemonUrl,
      updatedAt: new Date().toISOString(),
      ...extra,
    });
  };

  await writeGwStatus("starting", false);
  const bot = new QQBot({ appId: creds.appId, appSecret: creds.appSecret });
  const seenIds = new Set();

  const batchQueue = createBatchQueue({
    windowMs: MESSAGE_BATCH_WINDOW_MS,
    maxWaitMs: MESSAGE_BATCH_MAX_WAIT_MS,
    flush: async (batch) => {
      const mergedText = batch.items
        .map((it) => String(it.text || "").trim())
        .filter(Boolean)
        .join("\n\n");
      const attachments = batch.items.flatMap((it) => it.attachments || []);
      const failedAttachments = batch.items.flatMap((it) => it.failedAttachments || []);
      const messageIds = batch.items.map((it) => it.messageId).filter(Boolean);
      const payload = {
        batchId: batch.batchId,
        senderId: batch.meta.senderId,
        targetScope: batch.meta.scope,
        targetId: batch.meta.targetId,
        text: mergedText,
        attachments,
        failedAttachments,
        messageIds,
        newlyBound: Boolean(batch.meta.newlyBound),
      };
      try {
        const resp = await fetch(`${daemonUrl}/api/qqbot/inbound`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(payload),
          signal: AbortSignal.timeout(15_000),
        });
        if (!resp.ok) {
          process.stderr.write(`[qqbot-gateway] inbound HTTP ${resp.status}\n`);
        }
      } catch (e) {
        process.stderr.write(`[qqbot-gateway] inbound post failed: ${e?.message || e}\n`);
      }
    },
  });

  bot.on("ready", () => {
    void writeGwStatus("ready", true);
  });
  bot.on("error", (e) => {
    void writeGwStatus("error", false, { error: e?.message || String(e) });
  });

  bot.on("message", async (ctxOrMsg, maybeMsg) => {
    const msg = maybeMsg || ctxOrMsg?.message || ctxOrMsg;
    if (!msg || typeof msg !== "object") return;
    const kind = msg?.replyTarget?.scope || msg?.kind || (msg?.groupOpenid ? "group" : "c2c");
    if (kind !== "c2c") return;
    const msgId = String(msg?.id || msg?.messageId || `${Date.now()}-${Math.random()}`);
    if (seenIds.has(msgId)) return;
    seenIds.add(msgId);
    if (seenIds.size > 500) {
      const first = seenIds.values().next().value;
      if (first) seenIds.delete(first);
    }

    const senderId = String(
      msg?.sender?.id
      || msg?.author?.user_openid
      || msg?.replyTarget?.targetId
      || msg?.senderId
      || "",
    ).trim();
    if (!senderId) return;
    const content = String(msg?.content || "").trim();

    let target = await readTarget(stateDir);
    const pairing = await readJsonSafe(path.join(stateDir, PAIRING_FILE));
    const activeCode =
      pairing?.code && (!pairing.expiresAt || Date.parse(pairing.expiresAt) > Date.now())
        ? String(pairing.code).trim()
        : null;

    let newlyBound = false;
    if (!target) {
      if (activeCode && content !== activeCode) {
        return;
      }
      target = {
        scope: "c2c",
        targetId: senderId,
        senderId,
        boundAt: new Date().toISOString(),
        boundVia: activeCode ? "bind_code" : "first_c2c",
      };
      await writeJson0600(path.join(stateDir, TARGET_FILE), target);
      if (activeCode) {
        await fsp.rm(path.join(stateDir, PAIRING_FILE), { force: true }).catch(() => {});
        await bot.sendText({ scope: "c2c", targetId: senderId }, "[CEO] 配对成功！已绑定 HumanAgent CEO 通信通道。").catch(() => {});
        return;
      }
      newlyBound = true;
    } else if (activeCode && content === activeCode) {
      target = {
        scope: "c2c",
        targetId: senderId,
        senderId,
        boundAt: new Date().toISOString(),
        boundVia: "bind_code_rebind",
      };
      await writeJson0600(path.join(stateDir, TARGET_FILE), target);
      await fsp.rm(path.join(stateDir, PAIRING_FILE), { force: true }).catch(() => {});
      await bot.sendText({ scope: "c2c", targetId: senderId }, "[CEO] 重新配对成功！已绑定到当前 QQ 账号。").catch(() => {});
      return;
    } else if (senderId !== (target.senderId || target.targetId)) {
      return;
    }

    if (await handleSlashCommand({ content, bot, replyTarget: { scope: "c2c", targetId: senderId }, daemonUrl })) {
      return;
    }

    const quoteInfo = await extractQuoteInfo(stateDir, msg);

    if (quoteInfo.isQuoteReply) {
      // Quote-reply bypasses the previous pending 30s batch and routes immediately by quoted header.
      const saved = [];
      const failed = [];
      const rawAtts = Array.isArray(msg?.attachments) ? msg.attachments : [];
      for (let i = 0; i < rawAtts.length; i += 1) {
        const res = await downloadInboundAttachment({
          att: rawAtts[i],
          stateDir,
          conversationId: senderId,
          messageId: msgId,
          index: i + 1,
        });
        if (res.ok) saved.push(res);
        else failed.push(res);
      }
      await appendJsonl(path.join(stateDir, INBOX_FILE), {
        receivedAt: new Date().toISOString(),
        messageId: msgId,
        senderId,
        content,
        attachments: saved,
        failedAttachments: failed,
        quoteInfo,
      });
      try {
        await fetch(`${daemonUrl}/api/qqbot/inbound`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({
            batchId: `ha-qq-quote-${Date.now()}`,
            senderId,
            targetScope: "c2c",
            targetId: senderId,
            text: content,
            attachments: saved,
            failedAttachments: failed,
            messageIds: [msgId],
            newlyBound,
            isQuoteReply: true,
            quotedAddress: quoteInfo.quotedAddress,
            quotedText: quoteInfo.quotedText,
          }),
          signal: AbortSignal.timeout(15_000),
        });
      } catch (e) {
        process.stderr.write(`[qqbot-gateway] quote inbound post failed: ${e?.message || e}\n`);
      }
      return;
    }

    batchQueue.beginMessage();
    try {
      const saved = [];
      const failed = [];
      const rawAtts = Array.isArray(msg?.attachments) ? msg.attachments : [];
      for (let i = 0; i < rawAtts.length; i += 1) {
        const res = await downloadInboundAttachment({
          att: rawAtts[i],
          stateDir,
          conversationId: senderId,
          messageId: msgId,
          index: i + 1,
        });
        if (res.ok) saved.push(res);
        else failed.push(res);
      }

      const record = {
        receivedAt: new Date().toISOString(),
        messageId: msgId,
        senderId,
        content,
        attachments: saved,
        failedAttachments: failed,
      };
      await appendJsonl(path.join(stateDir, INBOX_FILE), record);

      batchQueue.enqueue(
        `c2c:${senderId}`,
        { messageId: msgId, text: content, attachments: saved, failedAttachments: failed },
        { scope: "c2c", targetId: senderId, senderId, newlyBound },
      );
    } finally {
      batchQueue.endMessage();
    }
  });

  const shutdown = async () => {
    batchQueue.flushAll();
    await writeGwStatus("stopped", false).catch(() => {});
    try {
      await bot.stop?.();
    } catch {}
    process.exit(0);
  };
  process.on("SIGTERM", () => void shutdown());
  process.on("SIGINT", () => void shutdown());

  await bot.start();
}

// --------------------------------------------------------------------------- main
const { command, flags } = parseArgs(process.argv.slice(2));
const stateDir = typeof flags["state-dir"] === "string" && flags["state-dir"].trim()
  ? flags["state-dir"].trim()
  : DEFAULT_STATE_DIR;

(async () => {
  if (command === "status") {
    await cmdStatus(stateDir);
  } else if (command === "qr-pair") {
    await cmdQrPair(stateDir);
  } else if (command === "select-bot") {
    await cmdSelectBot(stateDir, flags);
  } else if (command === "remove-bot") {
    await cmdRemoveBot(stateDir, flags);
  } else if (command === "send") {
    await cmdSend(stateDir, flags);
  } else if (command === "gateway") {
    await cmdGateway(stateDir, flags);
  } else {
    throw new Error(`unknown command: ${command}`);
  }
})().catch((e) => {
  process.stderr.write(`${JSON.stringify({ ok: false, error: e?.message || String(e) })}\n`);
  process.exit(1);
});

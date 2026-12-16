// Thin, zero-policy Pi extension bridging HumanAgent's per-step kernel controller
// into Pi's RPC agent loop. All compression budgets, checkpoints, and safety guards
// remain owned by HumanAgent's Rust kernel.

const CTRL_URL = process.env.HA_PI_CTRL_URL || "";
const CTRL_TOKEN = process.env.HA_PI_CTRL_TOKEN || "";

async function postController(path, payload) {
  if (!CTRL_URL) {
    throw new Error("HA_PI_CTRL_URL is not configured");
  }
  const resp = await fetch(`${CTRL_URL}${path}`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-ha-ctrl-token": CTRL_TOKEN,
    },
    body: JSON.stringify(payload),
  });
  const text = await resp.text();
  let parsed = {};
  try {
    parsed = text ? JSON.parse(text) : {};
  } catch (err) {
    throw new Error(`Invalid JSON from controller ${path}: ${err?.message || err}`);
  }
  if (!resp.ok) {
    throw new Error(parsed.error || `Controller ${path} failed with HTTP ${resp.status}`);
  }
  return parsed;
}

function parseKernelTools() {
  const raw = process.env.HA_PI_KERNEL_TOOLS_JSON;
  if (!raw) return [];
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw new Error(`Invalid HA_PI_KERNEL_TOOLS_JSON: ${err?.message || err}`);
  }
  if (!Array.isArray(parsed)) {
    throw new Error("HA_PI_KERNEL_TOOLS_JSON must decode to an array");
  }
  return parsed;
}

export default function humanAgentStepController(pi) {
  let stopRequestedByTool = false;
  let lastAbortReason = null;

  for (const spec of parseKernelTools()) {
    if (!spec || typeof spec.wireName !== "string" || typeof spec.kernelName !== "string") {
      continue;
    }
    pi.registerTool({
      name: spec.wireName,
      label: spec.kernelName,
      description: String(spec.description || `HumanAgent kernel tool ${spec.kernelName}`),
      promptSnippet: `HumanAgent kernel tool \`${spec.kernelName}\` (wire name \`${spec.wireName}\`)`,
      parameters:
        spec.parameters && typeof spec.parameters === "object"
          ? spec.parameters
          : { type: "object", properties: {} },
      async execute(toolCallId, params) {
        const res = await postController("/kernel-tool", {
          callId: toolCallId,
          wireName: spec.wireName,
          kernelName: spec.kernelName,
          arguments: params && typeof params === "object" ? params : {},
        });
        if (res.shouldStop) {
          stopRequestedByTool = true;
        }
        return {
          content: [{ type: "text", text: String(res.output ?? "") }],
          details: { ok: Boolean(res.ok), kernelName: spec.kernelName },
          isError: !res.ok,
        };
      },
    });
  }

  // Disable Pi's built-in compaction unconditionally; HumanAgent controls checkpoint rotation.
  pi.on("session_before_compact", async () => {
    return { cancel: true };
  });

  // Enforce HumanAgent sandbox / safety_guard before any Pi built-in file or shell tool runs.
  pi.on("tool_call", async (event) => {
    const toolName = String(event.toolName || "");
    if (!["bash", "powershell", "edit", "write", "read"].includes(toolName)) {
      return undefined;
    }
    const res = await postController("/tool-guard", {
      toolCallId: event.toolCallId,
      toolName,
      input: event.input || {},
    });
    if (!res.allow) {
      return {
        block: true,
        reason: String(res.reason || `Tool ${toolName} blocked by HumanAgent safety guard`),
        terminate: Boolean(res.terminate),
      };
    }
    return undefined;
  });

  // Synchronize every LLM/tool step with HumanAgent Organ Journal and apply folding/compaction.
  pi.on("turn_end", async (event, ctx) => {
    const contextUsage = typeof ctx.getContextUsage === "function" ? ctx.getContextUsage() : null;
    const res = await postController("/step-end", {
      turnIndex: event.turnIndex,
      outcome: event.outcome,
      message: event.message,
      messageEntryId: event.messageEntryId,
      toolResults: Array.isArray(event.toolResults) ? event.toolResults : [],
      toolResultEntryIds: Array.isArray(event.toolResultEntryIds) ? event.toolResultEntryIds : [],
      contextTokens:
        contextUsage && typeof contextUsage.tokens === "number" ? contextUsage.tokens : null,
      stopRequestedByTool,
    });

    if (res.abort || stopRequestedByTool) {
      lastAbortReason = res.reason || lastAbortReason;
      if (typeof ctx.abort === "function") {
        ctx.abort();
      }
      return {
        entries: Array.isArray(res.entries) ? res.entries : [],
        continue: false,
      };
    }

    return {
      entries: Array.isArray(res.entries) ? res.entries : [],
      continue: Boolean(res.continue),
    };
  });
}

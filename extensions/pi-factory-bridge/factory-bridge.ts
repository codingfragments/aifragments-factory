import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

interface ModelSpec {
  provider: string;
  id: string;
  thinking: "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";
}

interface StageEnvConfig {
  stage_run_id: string;
  run_id?: string;
  stage_id?: string;
  project_slug?: string;
  requirement_slug?: string;
  models: ModelSpec[];
  max_transient_errors_before_failover: number;
  stage_budget_cap_usd: number | null;
}

interface InboxEnvelope {
  seq: number;
  cmd_id: string;
  type: "steer" | "follow_up" | "set_model" | "abort" | "resume_takeover" | "shutdown";
  message?: string;
  provider?: string;
  model_id?: string;
  reason?: string;
  note?: string | null;
}

interface BridgeState {
  stageDir: string;
  eventsPath: string;
  inboxPath: string;
  gatesDir: string;
  artifactsDir: string;
  promptPath: string;
  cursorPath: string;
  config: StageEnvConfig;
  inboxOffset: number;
  lastProcessedSeq: number;
  initialPromptSent: boolean;
  takeoverActive: boolean;
  stageCompleted: boolean;
  settlementNudgeCount: number;
  modelIndex: number;
  transientErrors: number;
  cumulativeCostUsd: number;
  pendingModelSwitchKind: "automatic_failover" | "manual_override" | null;
  pendingModelSwitchReason: string | null;
  lastModelQualified: string;
  toolStartTimes: Map<string, number>;
  inboxWatcher: fs.FSWatcher | null;
  inboxPollTimer: ReturnType<typeof setInterval> | null;
  inboxProcessing: boolean;
  inboxDirty: boolean;
}

const MAX_SAFE_JS_INT = Number.MAX_SAFE_INTEGER;

function nowMs(): number {
  return Date.now();
}

function writeFileAtomic(targetPath: string, content: string): void {
  const dir = path.dirname(targetPath);
  fs.mkdirSync(dir, { recursive: true });
  const tmpPath = path.join(
    dir,
    `.${path.basename(targetPath)}.tmp.${process.pid}.${randomUUID()}`
  );
  try {
    fs.writeFileSync(tmpPath, content, "utf8");
    fs.renameSync(tmpPath, targetPath);
  } catch (err) {
    try {
      fs.unlinkSync(tmpPath);
    } catch {
      // ignore cleanup errors
    }
    throw err;
  }
}

function appendJsonLine(filePath: string, record: unknown): void {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const line = `${JSON.stringify(record)}\n`;
  fs.appendFileSync(filePath, line, "utf8");
}

function readJsonFile<T>(filePath: string): T | null {
  try {
    return JSON.parse(fs.readFileSync(filePath, "utf8")) as T;
  } catch {
    return null;
  }
}

function extractCompleteLfLines(buf: Buffer): { lines: Buffer[]; consumed: number } {
  const lines: Buffer[] = [];
  let start = 0;
  for (let i = 0; i < buf.length; i += 1) {
    if (buf[i] === 0x0a) {
      let end = i;
      if (end > start && buf[end - 1] === 0x0d) {
        end -= 1;
      }
      lines.push(buf.subarray(start, end));
      start = i + 1;
    }
  }
  return { lines, consumed: start };
}

function safeRelativeArtifactPath(artifactsDir: string, relPath: string): string {
  if (!relPath || relPath !== relPath.trim() || path.isAbsolute(relPath)) {
    throw new Error(`Artifact path must be a clean non-empty relative path: ${relPath}`);
  }
  const normalized = path.normalize(relPath);
  if (normalized === "." || normalized === ".." || normalized.startsWith(`..${path.sep}`)) {
    throw new Error(`Artifact path escapes artifacts directory: ${relPath}`);
  }
  const resolvedRoot = path.resolve(artifactsDir);
  const resolvedTarget = path.resolve(resolvedRoot, normalized);
  if (!resolvedTarget.startsWith(`${resolvedRoot}${path.sep}`)) {
    throw new Error(`Artifact path escapes artifacts directory: ${relPath}`);
  }
  return resolvedTarget;
}

export default function factoryBridgeExtension(pi: ExtensionAPI): void {
  const stageDirEnv = process.env.FACTORY_STAGE_DIR;
  if (!stageDirEnv || !stageDirEnv.trim()) {
    // Inactive outside a factory-launched stage.
    return;
  }

  const stageDir = path.resolve(stageDirEnv);
  const configPath = path.join(stageDir, "stage.env.json");
  const parsedConfig = readJsonFile<StageEnvConfig>(configPath);
  const config: StageEnvConfig = parsedConfig ?? {
    stage_run_id: path.basename(stageDir),
    models: [],
    max_transient_errors_before_failover: 2,
    stage_budget_cap_usd: null,
  };

  const cursorPath = path.join(stageDir, "bridge-cursor.json");
  const savedCursor = readJsonFile<{
    inboxOffset?: number;
    lastProcessedSeq?: number;
    initialPromptSent?: boolean;
  }>(cursorPath);

  const state: BridgeState = {
    stageDir,
    eventsPath: path.join(stageDir, "events.jsonl"),
    inboxPath: path.join(stageDir, "inbox.jsonl"),
    gatesDir: path.join(stageDir, "gates"),
    artifactsDir: path.join(stageDir, "artifacts"),
    promptPath: path.join(stageDir, "stage-prompt.md"),
    cursorPath,
    config,
    inboxOffset: savedCursor?.inboxOffset ?? 0,
    lastProcessedSeq: savedCursor?.lastProcessedSeq ?? 0,
    initialPromptSent: savedCursor?.initialPromptSent ?? false,
    takeoverActive: false,
    stageCompleted: false,
    settlementNudgeCount: 0,
    modelIndex: 0,
    transientErrors: 0,
    cumulativeCostUsd: 0,
    pendingModelSwitchKind: null,
    pendingModelSwitchReason: null,
    lastModelQualified: config.models[0]
      ? `${config.models[0].provider}/${config.models[0].id}`
      : "unknown",
    toolStartTimes: new Map(),
    inboxWatcher: null,
    inboxPollTimer: null,
    inboxProcessing: false,
    inboxDirty: false,
  };

  function persistCursor(): void {
    try {
      writeFileAtomic(
        state.cursorPath,
        JSON.stringify({
          inboxOffset: state.inboxOffset,
          lastProcessedSeq: state.lastProcessedSeq,
          initialPromptSent: state.initialPromptSent,
        })
      );
    } catch {
      // best-effort durability
    }
  }

  function emit(event: Record<string, unknown>): void {
    appendJsonLine(state.eventsPath, event);
  }

  function updateStatusBanner(ctx: ExtensionContext, extra?: string): void {
    const label = [
      state.config.project_slug,
      state.config.requirement_slug,
      state.config.stage_id ?? state.config.stage_run_id,
    ]
      .filter(Boolean)
      .join("/");
    const mode = state.takeoverActive
      ? "PAUSED FOR HUMAN TAKEOVER (run /factory-resume to hand back)"
      : extra ?? "AUTO";
    ctx.ui.setStatus("factory-bridge", `Factory [${label}] ${mode}`);
  }

  async function processInbox(ctx: ExtensionContext): Promise<void> {
    if (state.inboxProcessing) {
      state.inboxDirty = true;
      return;
    }
    state.inboxProcessing = true;
    try {
      do {
        state.inboxDirty = false;
        await drainInboxOnce(ctx);
      } while (state.inboxDirty);
    } finally {
      state.inboxProcessing = false;
    }
  }

  async function drainInboxOnce(ctx: ExtensionContext): Promise<void> {
    if (!fs.existsSync(state.inboxPath)) {
      return;
    }
    let stat: fs.Stats;
    try {
      stat = fs.statSync(state.inboxPath);
    } catch {
      return;
    }
    if (state.inboxOffset >= stat.size) {
      return;
    }

    const fd = fs.openSync(state.inboxPath, "r");
    let raw: Buffer;
    try {
      const len = stat.size - state.inboxOffset;
      raw = Buffer.alloc(len);
      fs.readSync(fd, raw, 0, len, state.inboxOffset);
    } finally {
      fs.closeSync(fd);
    }

    const { lines, consumed } = extractCompleteLfLines(raw);
    if (consumed === 0) {
      return;
    }

    state.inboxOffset += consumed;
    for (const lineBuf of lines) {
      const text = lineBuf.toString("utf8").trim();
      if (!text) continue;
      let envelope: InboxEnvelope;
      try {
        envelope = JSON.parse(text) as InboxEnvelope;
      } catch {
        continue;
      }
      if (
        typeof envelope.seq !== "number" ||
        envelope.seq <= state.lastProcessedSeq ||
        envelope.seq > MAX_SAFE_JS_INT
      ) {
        continue;
      }
      state.lastProcessedSeq = envelope.seq;
      persistCursor();
      await handleInboxCommand(envelope, ctx);
    }
    persistCursor();
  }

  async function handleInboxCommand(cmd: InboxEnvelope, ctx: ExtensionContext): Promise<void> {
    switch (cmd.type) {
      case "steer": {
        if (!cmd.message) return;
        if (ctx.isIdle()) {
          pi.sendUserMessage(cmd.message);
        } else {
          pi.sendUserMessage(cmd.message, { deliverAs: "steer" });
        }
        break;
      }
      case "follow_up": {
        if (!cmd.message) return;
        if (ctx.isIdle()) {
          pi.sendUserMessage(cmd.message);
        } else {
          pi.sendUserMessage(cmd.message, { deliverAs: "followUp" });
        }
        break;
      }
      case "set_model": {
        if (!cmd.provider || !cmd.model_id) return;
        const found = ctx.modelRegistry.find(cmd.provider, cmd.model_id);
        if (!found) {
          emit({
            kind: "error",
            code: "model_not_found",
            message: `Requested model ${cmd.provider}/${cmd.model_id} not found`,
            retryable: false,
            ts_ms: nowMs(),
          });
          return;
        }
        state.pendingModelSwitchKind = "manual_override";
        state.pendingModelSwitchReason = cmd.reason ?? "coordinator_override";
        await pi.setModel(found);
        break;
      }
      case "abort": {
        ctx.abort();
        break;
      }
      case "resume_takeover": {
        if (state.takeoverActive) {
          state.takeoverActive = false;
          emit({
            kind: "human_takeover_released",
            note: cmd.note ?? null,
            ts_ms: nowMs(),
          });
          updateStatusBanner(ctx, "AUTO");
          if (cmd.note && cmd.note.trim()) {
            const noteMsg = `Human handed control back with note: ${cmd.note.trim()}`;
            if (ctx.isIdle()) {
              pi.sendUserMessage(noteMsg);
            } else {
              pi.sendUserMessage(noteMsg, { deliverAs: "followUp" });
            }
          }
        }
        break;
      }
      case "shutdown": {
        ctx.shutdown();
        break;
      }
    }
  }

  async function attemptModelFailover(ctx: ExtensionContext, httpStatus: number): Promise<void> {
    const nextIdx = state.modelIndex + 1;
    if (nextIdx >= state.config.models.length) {
      emit({
        kind: "error",
        code: "model_fallback_exhausted",
        message: `All ${state.config.models.length} Persona models failed (last HTTP ${httpStatus})`,
        retryable: false,
        ts_ms: nowMs(),
      });
      return;
    }
    const nextSpec = state.config.models[nextIdx];
    const found = ctx.modelRegistry.find(nextSpec.provider, nextSpec.id);
    if (!found) {
      state.modelIndex = nextIdx;
      await attemptModelFailover(ctx, httpStatus);
      return;
    }
    state.modelIndex = nextIdx;
    state.transientErrors = 0;
    state.pendingModelSwitchKind = "automatic_failover";
    state.pendingModelSwitchReason = `provider_http_${httpStatus}`;
    const ok = await pi.setModel(found);
    if (ok) {
      pi.setThinkingLevel(nextSpec.thinking);
    } else {
      await attemptModelFailover(ctx, httpStatus);
    }
  }

  async function runBlockingGate(
    gateType: "ask" | "brief" | "grill",
    payload: Record<string, unknown>,
    ctx: ExtensionContext,
    signal?: AbortSignal
  ): Promise<unknown> {
    fs.mkdirSync(state.gatesDir, { recursive: true });
    const gateId = `gate-${gateType}-${randomUUID()}`;
    const reqPath = path.join(state.gatesDir, `${gateId}.req.json`);
    const resPath = path.join(state.gatesDir, `${gateId}.res.json`);

    writeFileAtomic(
      reqPath,
      JSON.stringify(
        {
          id: gateId,
          stage_run_id: state.config.stage_run_id,
          gate_type: gateType,
          request: payload,
          created_at_ms: nowMs(),
        },
        null,
        2
      )
    );

    emit({
      kind: "gate_requested",
      gate_id: gateId,
      gate_type: gateType,
      ts_ms: nowMs(),
    });
    updateStatusBanner(ctx, `WAITING ON ${gateType.toUpperCase()} GATE (${gateId})`);

    let resolved = false;
    try {
      const answer = await new Promise<unknown>((resolve, reject) => {
        const check = (): boolean => {
          if (!fs.existsSync(resPath)) return false;
          try {
            const parsed = JSON.parse(fs.readFileSync(resPath, "utf8")) as unknown;
            cleanup();
            resolve(parsed);
            return true;
          } catch {
            return false;
          }
        };

        const onAbort = (): void => {
          cleanup();
          reject(new Error(`Gate ${gateId} aborted`));
        };

        let watcher: fs.FSWatcher | null = null;
        const timer = setInterval(() => {
          check();
        }, 250);

        const cleanup = (): void => {
          clearInterval(timer);
          if (watcher) {
            try {
              watcher.close();
            } catch {
              // ignore
            }
            watcher = null;
          }
          signal?.removeEventListener("abort", onAbort);
        };

        if (signal?.aborted) {
          onAbort();
          return;
        }
        signal?.addEventListener("abort", onAbort, { once: true });

        try {
          watcher = fs.watch(state.gatesDir, () => {
            check();
          });
        } catch {
          // 250ms poll remains active
        }
        check();
      });
      resolved = true;
      return answer;
    } finally {
      if (resolved) {
        emit({
          kind: "gate_resolved",
          gate_id: gateId,
          ts_ms: nowMs(),
        });
      }
      updateStatusBanner(ctx);
    }
  }

  // ---- Lifecycle Hooks ----

  pi.on("session_start", async (_event, ctx) => {
    fs.mkdirSync(state.gatesDir, { recursive: true });
    fs.mkdirSync(state.artifactsDir, { recursive: true });
    if (ctx.model) {
      state.lastModelQualified = `${ctx.model.provider}/${ctx.model.id}`;
    }

    emit({
      kind: "session_started",
      harness: "pi",
      session_id: ctx.sessionManager.getSessionId?.() ?? state.config.stage_run_id,
      model: state.lastModelQualified,
      ts_ms: nowMs(),
    });
    updateStatusBanner(ctx, "AUTO");

    try {
      state.inboxWatcher = fs.watch(state.stageDir, (_evt, filename) => {
        if (!filename || filename === "inbox.jsonl") {
          void processInbox(ctx);
        }
      });
    } catch {
      // poll timer handles delivery
    }
    state.inboxPollTimer = setInterval(() => {
      void processInbox(ctx);
    }, 250);

    await processInbox(ctx);

    if (!state.initialPromptSent && fs.existsSync(state.promptPath)) {
      const initialPrompt = fs.readFileSync(state.promptPath, "utf8").trim();
      if (initialPrompt) {
        state.initialPromptSent = true;
        persistCursor();
        pi.sendUserMessage(initialPrompt);
      }
    }
  });

  pi.on("agent_start", async () => {
    emit({ kind: "agent_started", ts_ms: nowMs() });
  });

  pi.on("input", async (event, ctx) => {
    // Only interactive keyboard input in the Rex pane triggers Human Takeover Lease.
    if (event.source === "interactive" && !state.takeoverActive) {
      state.takeoverActive = true;
      emit({
        kind: "human_takeover_started",
        trigger: "rex_pane_keyboard_input",
        ts_ms: nowMs(),
      });
      updateStatusBanner(ctx);
    }
    return { action: "continue" };
  });

  pi.on("ui_prompt_start", async (event, ctx) => {
    emit({
      kind: "human_prompt_opened",
      source: "pi_tui_dialog",
      title: (event as { title?: string }).title ?? null,
      ts_ms: nowMs(),
    });
    updateStatusBanner(ctx, "WAITING FOR TUI DIALOG");
  });

  pi.on("ui_prompt_end", async (_event, ctx) => {
    emit({
      kind: "human_prompt_closed",
      source: "pi_tui_dialog",
      ts_ms: nowMs(),
    });
    updateStatusBanner(ctx);
  });

  pi.on("tool_execution_start", async (event) => {
    const e = event as { toolCallId?: string; toolName?: string; args?: unknown };
    const callId = e.toolCallId ?? randomUUID();
    state.toolStartTimes.set(callId, nowMs());
    emit({
      kind: "tool_started",
      tool_name: e.toolName ?? "unknown",
      call_id: callId,
      summary: typeof e.args === "object" && e.args !== null ? JSON.stringify(e.args).slice(0, 180) : "",
      ts_ms: nowMs(),
    });
  });

  pi.on("tool_execution_end", async (event) => {
    const e = event as { toolCallId?: string; toolName?: string; isError?: boolean };
    const callId = e.toolCallId ?? "";
    const started = state.toolStartTimes.get(callId) ?? nowMs();
    state.toolStartTimes.delete(callId);
    emit({
      kind: "tool_ended",
      tool_name: e.toolName ?? "unknown",
      call_id: callId,
      is_error: Boolean(e.isError),
      duration_ms: Math.max(0, nowMs() - started),
      ts_ms: nowMs(),
    });
  });

  pi.on("model_select", async (event) => {
    const e = event as { model?: { provider: string; id: string } };
    const nextQualified = e.model ? `${e.model.provider}/${e.model.id}` : "unknown";
    const switchKind = state.pendingModelSwitchKind ?? "manual_override";
    const reason = state.pendingModelSwitchReason ?? "tui_model_select";
    state.pendingModelSwitchKind = null;
    state.pendingModelSwitchReason = null;

    if (nextQualified !== state.lastModelQualified) {
      emit({
        kind: "model_switched",
        from_model: state.lastModelQualified,
        to_model: nextQualified,
        switch_kind: switchKind,
        reason,
        ts_ms: nowMs(),
      });
      state.lastModelQualified = nextQualified;
    }
  });

  pi.on("after_provider_response", (event, ctx) => {
    const status = (event as { status?: number }).status ?? 200;
    if (status === 429 || status >= 500) {
      state.transientErrors += 1;
      const threshold = Math.max(1, state.config.max_transient_errors_before_failover);
      if (state.transientErrors >= threshold) {
        void attemptModelFailover(ctx, status);
      }
    } else if (status >= 200 && status < 300) {
      state.transientErrors = 0;
    }
  });

  pi.on("turn_end", async (event, ctx) => {
    const e = event as {
      turnIndex?: number;
      message?: {
        usage?: {
          input?: number;
          output?: number;
          cacheRead?: number;
          cost?: { total?: number };
        };
      };
    };
    const usage = e.message?.usage;
    const turnCost = typeof usage?.cost?.total === "number" ? usage.cost.total : null;
    if (turnCost !== null) {
      state.cumulativeCostUsd += turnCost;
    }

    emit({
      kind: "turn_ended",
      turn_index: e.turnIndex ?? 0,
      model: state.lastModelQualified,
      input_tokens: usage?.input ?? 0,
      output_tokens: usage?.output ?? 0,
      cache_read_tokens: usage?.cacheRead ?? 0,
      cost_usd: turnCost,
      ts_ms: nowMs(),
    });

    if (
      state.config.stage_budget_cap_usd !== null &&
      state.cumulativeCostUsd >= state.config.stage_budget_cap_usd
    ) {
      emit({
        kind: "error",
        code: "budget_cap_reached",
        message: `Stage spend ${state.cumulativeCostUsd.toFixed(4)} USD reached budget cap ${state.config.stage_budget_cap_usd.toFixed(2)} USD`,
        retryable: false,
        ts_ms: nowMs(),
      });
      ctx.abort();
    }
  });

  pi.on("agent_settled", async (event, ctx) => {
    const aborted = Boolean((event as { aborted?: boolean }).aborted);
    emit({ kind: "agent_settled", aborted, ts_ms: nowMs() });

    // 1-Strike Silent-Settlement Guard (RFC-002 Stress-Test 1)
    if (!aborted && !state.takeoverActive && !state.stageCompleted) {
      if (state.settlementNudgeCount === 0) {
        state.settlementNudgeCount = 1;
        pi.sendUserMessage(
          "Factory reminder: emit any required stage artifacts using `factory_emit_artifact` and finish by calling `factory_complete_stage` with your verdict."
        );
      } else {
        emit({
          kind: "human_prompt_opened",
          source: "silent_settlement",
          title: "Agent settled without calling factory_complete_stage",
          ts_ms: nowMs(),
        });
        updateStatusBanner(ctx, "NEEDS HUMAN: SILENT SETTLEMENT");
      }
    }
  });

  pi.on("session_shutdown", async () => {
    if (state.inboxWatcher) {
      try {
        state.inboxWatcher.close();
      } catch {
        // ignore
      }
      state.inboxWatcher = null;
    }
    if (state.inboxPollTimer) {
      clearInterval(state.inboxPollTimer);
      state.inboxPollTimer = null;
    }
    emit({ kind: "session_ended", ts_ms: nowMs() });
  });

  // ---- Human Handback Slash Command ----

  pi.registerCommand("factory-resume", {
    description: "Release Human Takeover Lease and hand stage control back to aifragments-factory",
    handler: async (args, ctx) => {
      const note = typeof args === "string" && args.trim().length > 0 ? args.trim() : null;
      state.takeoverActive = false;
      emit({
        kind: "human_takeover_released",
        note,
        ts_ms: nowMs(),
      });
      updateStatusBanner(ctx, "AUTO");
      ctx.ui.notify("Handed control back to aifragments-factory.", "info");
    },
  });

  // ---- Factory-Native LLM Tools ----

  const AskOptionSchema = Type.Object({
    label: Type.String(),
    description: Type.Optional(Type.String()),
    recommended: Type.Optional(Type.Boolean()),
    tradeoffs: Type.Optional(Type.Array(Type.String())),
  });

  const AskQuestionSchema = Type.Object({
    id: Type.String(),
    question: Type.String(),
    context: Type.Optional(Type.String()),
    multi_select: Type.Optional(Type.Boolean()),
    options: Type.Array(AskOptionSchema),
  });

  pi.registerTool({
    name: "factory_ask",
    label: "Factory Ask",
    description:
      "Ask the human operator 1-4 structured decision questions (2-4 options each) via the Factory Web/TUI gate.",
    parameters: Type.Object({
      questions: Type.Array(AskQuestionSchema, { minItems: 1, maxItems: 4 }),
    }),
    async execute(_callId, params, signal, _onUpdate, ctx) {
      for (const q of params.questions) {
        if (q.options.length < 2 || q.options.length > 4) {
          throw new Error(`factory_ask question "${q.id}" must have 2-4 options`);
        }
      }
      const response = await runBlockingGate(
        "ask",
        { type: "ask", questions: params.questions },
        ctx,
        signal
      );
      return {
        content: [{ type: "text", text: JSON.stringify(response) }],
        details: { gate_type: "ask" },
      };
    },
  });

  pi.registerTool({
    name: "factory_brief",
    label: "Factory Brief",
    description:
      "Present a paced multi-chunk briefing (with optional inline questions) in the Factory Browser UI and wait for human feedback.",
    parameters: Type.Object({
      title: Type.String(),
      goal: Type.String(),
      tray: Type.Optional(
        Type.Object({
          running_summary: Type.Optional(Type.String()),
          key_context: Type.Optional(Type.Array(Type.String())),
          open_questions: Type.Optional(Type.Array(Type.String())),
        })
      ),
      chunks: Type.Array(
        Type.Object({
          title: Type.String(),
          main_point: Type.String(),
          purpose: Type.Optional(Type.String()),
          key_points: Type.Optional(Type.Array(Type.String())),
          details: Type.Optional(Type.String()),
          remember: Type.Optional(Type.Array(Type.String())),
          questions: Type.Optional(Type.Array(AskQuestionSchema)),
        }),
        { minItems: 1, maxItems: 10 }
      ),
      summary_questions: Type.Optional(Type.Array(AskQuestionSchema)),
    }),
    async execute(_callId, params, signal, _onUpdate, ctx) {
      const response = await runBlockingGate(
        "brief",
        {
          type: "brief",
          title: params.title,
          goal: params.goal,
          tray: params.tray ?? null,
          chunks: params.chunks,
          summary_questions: params.summary_questions ?? [],
        },
        ctx,
        signal
      );
      return {
        content: [{ type: "text", text: JSON.stringify(response) }],
        details: { gate_type: "brief" },
      };
    },
  });

  pi.registerTool({
    name: "factory_grill",
    label: "Factory Grill",
    description:
      "Run an adversarial stress-test decision round in the Factory Web UI during Discovery or Planning.",
    parameters: Type.Object({
      topic: Type.String(),
      round: Type.Integer({ minimum: 1 }),
      question: AskQuestionSchema,
      prior_decisions: Type.Optional(
        Type.Array(
          Type.Object({
            round: Type.Integer({ minimum: 1 }),
            question: Type.String(),
            selected: Type.String(),
          })
        )
      ),
    }),
    async execute(_callId, params, signal, _onUpdate, ctx) {
      const response = await runBlockingGate(
        "grill",
        {
          type: "grill",
          topic: params.topic,
          round: params.round,
          question: params.question,
          prior_decisions: params.prior_decisions ?? [],
        },
        ctx,
        signal
      );
      return {
        content: [{ type: "text", text: JSON.stringify(response) }],
        details: { gate_type: "grill" },
      };
    },
  });

  pi.registerTool({
    name: "factory_emit_artifact",
    label: "Factory Emit Artifact",
    description:
      "Write and register a structured stage artifact (e.g. discovery.md, plan.md, arch-check.json, docs-diff.md).",
    parameters: Type.Object({
      name: Type.String(),
      content: Type.String(),
    }),
    async execute(_callId, params) {
      const absTarget = safeRelativeArtifactPath(state.artifactsDir, params.name);
      writeFileAtomic(absTarget, params.content);
      const sha256 = createHash("sha256").update(params.content, "utf8").digest("hex");
      const relPath = path.relative(state.stageDir, absTarget).replaceAll("\\", "/");
      emit({
        kind: "artifact_emitted",
        name: params.name,
        rel_path: relPath,
        sha256,
        ts_ms: nowMs(),
      });
      return {
        content: [{ type: "text", text: `Artifact registered: ${relPath} (sha256=${sha256})` }],
        details: { rel_path: relPath, sha256 },
      };
    },
  });

  pi.registerTool({
    name: "factory_complete_stage",
    label: "Factory Complete Stage",
    description:
      "Finish the current workflow stage with an explicit verdict (pass, backtrack_implement, backtrack_plan, or needs_human).",
    parameters: Type.Object({
      verdict: Type.Union([
        Type.Literal("pass"),
        Type.Literal("backtrack_implement"),
        Type.Literal("backtrack_plan"),
        Type.Literal("needs_human"),
      ]),
      summary: Type.String(),
    }),
    async execute(_callId, params, _signal, _onUpdate, ctx) {
      state.stageCompleted = true;
      emit({
        kind: "stage_completed",
        verdict: params.verdict,
        summary: params.summary,
        ts_ms: nowMs(),
      });
      updateStatusBanner(ctx, `COMPLETED (${params.verdict})`);
      return {
        content: [{ type: "text", text: `Stage marked completed with verdict=${params.verdict}.` }],
        details: { verdict: params.verdict },
      };
    },
  });
}

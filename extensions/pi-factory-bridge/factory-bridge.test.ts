import { afterEach, describe, expect, test } from "bun:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import factoryBridgeExtension, { type StageEnvConfig } from "./factory-bridge";

type EventHandler = (event: unknown, ctx: MockContext) => unknown;

interface RegisteredTool {
  name: string;
  execute: (
    callId: string,
    params: Record<string, unknown>,
    signal: AbortSignal | undefined,
    onUpdate: unknown,
    ctx: MockContext
  ) => Promise<{ content: Array<{ type: string; text: string }>; details?: unknown }>;
}

interface MockModel {
  provider: string;
  id: string;
}

interface MockContext {
  model: MockModel;
  ui: {
    setStatus: (key: string, text: string) => void;
    notify: (msg: string, level?: string) => void;
  };
  sessionManager: { getSessionId: () => string };
  modelRegistry: { find: (provider: string, id: string) => MockModel | undefined };
  isIdle: () => boolean;
  abort: () => void;
  shutdown: () => void;
}

class MockPiHarness {
  handlers = new Map<string, EventHandler[]>();
  tools = new Map<string, RegisteredTool>();
  commands = new Map<string, { handler: (args: string, ctx: MockContext) => Promise<void> }>();
  sentUserMessages: Array<{ content: string; options?: unknown }> = [];
  statuses: string[] = [];
  abortedCount = 0;
  shutdownCount = 0;
  idle = true;
  availableModels: MockModel[] = [
    { provider: "anthropic", id: "claude-sonnet-4-6" },
    { provider: "openai", id: "gpt-6.3-astra" },
    { provider: "google", id: "gemini-2.5-pro" },
  ];
  failSetModelFor = new Set<string>();
  setModelHook: ((model: MockModel) => Promise<void>) | null = null;
  throwOnSendMessageFor = new Set<string>();
  thinkingLevels: string[] = [];
  currentModel: MockModel = { provider: "anthropic", id: "claude-sonnet-4-6" };

  ctx: MockContext;

  constructor() {
    this.ctx = {
      model: this.currentModel,
      ui: {
        setStatus: (_k, text) => {
          this.statuses.push(text);
        },
        notify: () => {},
      },
      sessionManager: { getSessionId: () => "sess-test-1" },
      modelRegistry: {
        find: (provider, id) =>
          this.availableModels.find((m) => m.provider === provider && m.id === id),
      },
      isIdle: () => this.idle,
      abort: () => {
        this.abortedCount += 1;
      },
      shutdown: () => {
        this.shutdownCount += 1;
      },
    };
  }

  api(): Record<string, unknown> {
    return {
      on: (name: string, fn: EventHandler) => {
        const list = this.handlers.get(name) ?? [];
        list.push(fn);
        this.handlers.set(name, list);
      },
      registerTool: (tool: RegisteredTool) => {
        this.tools.set(tool.name, tool);
      },
      registerCommand: (
        name: string,
        cmd: { handler: (args: string, ctx: MockContext) => Promise<void> }
      ) => {
        this.commands.set(name, cmd);
      },
      sendUserMessage: (content: string, options?: unknown) => {
        if (this.throwOnSendMessageFor.has(content)) {
          throw new Error(`simulated send failure for ${content}`);
        }
        this.sentUserMessages.push({ content, options });
      },
      setModel: async (model: MockModel) => {
        if (this.setModelHook) {
          await this.setModelHook(model);
        }
        const q = `${model.provider}/${model.id}`;
        if (this.failSetModelFor.has(q)) {
          return false;
        }
        this.currentModel = model;
        this.ctx.model = model;
        await this.fire("model_select", { model });
        return true;
      },
      setThinkingLevel: (level: string) => {
        this.thinkingLevels.push(level);
      },
    };
  }

  async fire(name: string, event: unknown): Promise<void> {
    for (const fn of this.handlers.get(name) ?? []) {
      await fn(event, this.ctx);
    }
  }
}

const tempDirs: string[] = [];

function createStageDir(config: StageEnvConfig, initialPrompt?: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "factory-bridge-test-"));
  tempDirs.push(dir);
  fs.writeFileSync(path.join(dir, "stage.env.json"), JSON.stringify(config, null, 2));
  if (initialPrompt !== undefined) {
    fs.writeFileSync(path.join(dir, "stage-prompt.md"), initialPrompt);
  }
  return dir;
}

function readEvents(stageDir: string): Array<Record<string, unknown>> {
  const p = path.join(stageDir, "events.jsonl");
  if (!fs.existsSync(p)) return [];
  return fs
    .readFileSync(p, "utf8")
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
}

afterEach(() => {
  delete process.env.FACTORY_STAGE_DIR;
  for (const dir of tempDirs.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("factory-bridge runtime invariants", () => {
  test("P0-1: failed inbox command does not advance cursor past subsequent commands", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-inbox",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: null,
    });
    fs.writeFileSync(
      path.join(stageDir, "inbox.jsonl"),
      [
        JSON.stringify({ seq: 10, cmd_id: "c10", type: "steer", message: "first-fails" }),
        JSON.stringify({ seq: 11, cmd_id: "c11", type: "steer", message: "second-ok" }),
        JSON.stringify({ seq: 12, cmd_id: "c12", type: "steer", message: "third-ok" }),
      ].join("\n") + "\n"
    );

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h1 = new MockPiHarness();
    h1.throwOnSendMessageFor.add("first-fails");
    factoryBridgeExtension(h1.api() as never);
    await h1.fire("session_start", {});
    await h1.fire("session_shutdown", {});

    // None of the 3 commands should have been lost!
    expect(h1.sentUserMessages).toHaveLength(0);

    // Restart bridge without failure -> all 3 commands delivered in exact order!
    const h2 = new MockPiHarness();
    factoryBridgeExtension(h2.api() as never);
    await h2.fire("session_start", {});
    await h2.fire("session_shutdown", {});

    expect(h2.sentUserMessages.map((m) => m.content)).toEqual([
      "first-fails",
      "second-ok",
      "third-ok",
    ]);
  });

  test("P0-2: Human Takeover Lease blocks shutdown, completion & failover, and survives reload", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-takeover",
      models: [
        { provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" },
        { provider: "openai", id: "gpt-6.3-astra", thinking: "high" },
      ],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    process.env.FACTORY_STAGE_DIR = stageDir;

    const h1 = new MockPiHarness();
    factoryBridgeExtension(h1.api() as never);
    await h1.fire("session_start", {});

    // Human types directly in Rex pane
    await h1.fire("input", { source: "interactive", text: "Wait, let me inspect this" });
    await h1.fire("session_shutdown", {});

    // Reload extension: lease MUST still be active!
    fs.writeFileSync(
      path.join(stageDir, "inbox.jsonl"),
      `${JSON.stringify({ seq: 1, cmd_id: "s1", type: "shutdown" })}\n`
    );
    const h2 = new MockPiHarness();
    factoryBridgeExtension(h2.api() as never);
    await h2.fire("session_start", {});

    // Shutdown blocked
    expect(h2.shutdownCount).toBe(0);

    // Auto failover blocked
    await h2.fire("after_provider_response", { status: 429 });
    expect(h2.currentModel.id).toBe("claude-sonnet-4-6");

    // factory_complete_stage blocked
    const completeTool = h2.tools.get("factory_complete_stage")!;
    const res = await completeTool.execute(
      "call-1",
      { verdict: "pass", summary: "done" },
      undefined,
      undefined,
      h2.ctx
    );
    expect(res.content[0].text).toContain("Human Takeover");
    expect(readEvents(stageDir).some((e) => e.kind === "stage_completed")).toBe(false);

    // Explicit /factory-resume releases lease, allowing completion
    await h2.commands.get("factory-resume")!.handler("looks good", h2.ctx);
    await completeTool.execute(
      "call-2",
      { verdict: "pass", summary: "done" },
      undefined,
      undefined,
      h2.ctx
    );
    expect(readEvents(stageDir).some((e) => e.kind === "stage_completed")).toBe(true);
    expect(h2.abortedCount).toBe(1);

    // P1-8: Duplicate completion MUST be rejected
    await expect(
      completeTool.execute(
        "call-3",
        { verdict: "backtrack_plan", summary: "contradictory" },
        undefined,
        undefined,
        h2.ctx
      )
    ).rejects.toThrow("already completed");

    await h2.fire("session_shutdown", {});
  });

  test("P0-3: factory_emit_artifact rejects symlinked parent directory escapes", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-art",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: null,
    });
    const outsideDir = fs.mkdtempSync(path.join(os.tmpdir(), "factory-outside-"));
    tempDirs.push(outsideDir);

    fs.mkdirSync(path.join(stageDir, "artifacts"), { recursive: true });
    fs.symlinkSync(outsideDir, path.join(stageDir, "artifacts", "escape-link"));

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    const emitTool = h.tools.get("factory_emit_artifact")!;
    await expect(
      emitTool.execute(
        "c1",
        { name: "escape-link/pwn.md", content: "bad" },
        undefined,
        undefined,
        h.ctx
      )
    ).rejects.toThrow("symlink");
    expect(fs.existsSync(path.join(outsideDir, "pwn.md"))).toBe(false);

    // Clean nested artifact succeeds
    const ok = await emitTool.execute(
      "c2",
      { name: "reports/plan.md", content: "# Plan" },
      undefined,
      undefined,
      h.ctx
    );
    expect(ok.content[0].text).toContain("artifacts/reports/plan.md");
    await h.fire("session_shutdown", {});
  });

  test("P1-9: budget persists across reloads, applies fallback rates, and latches exhaustion", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-budget",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: 1.0,
      fallback_rates: {
        "anthropic/claude-sonnet-4-6": {
          input_per_million: 10.0,
          output_per_million: 20.0,
        },
      },
    });
    process.env.FACTORY_STAGE_DIR = stageDir;

    // Run 1: spend 0.60 USD via fallback rate (no usage.cost.total)
    const h1 = new MockPiHarness();
    factoryBridgeExtension(h1.api() as never);
    await h1.fire("session_start", {});
    await h1.fire("turn_end", {
      turnIndex: 1,
      message: { usage: { input: 20_000, output: 20_000 } }, // 0.20 + 0.40 = 0.60 USD
    });
    expect(h1.abortedCount).toBe(0);
    await h1.fire("session_shutdown", {});

    // Reload: spend another 0.50 USD -> cumulative 1.10 >= 1.00 -> aborts & latches!
    const h2 = new MockPiHarness();
    factoryBridgeExtension(h2.api() as never);
    await h2.fire("session_start", {});
    await h2.fire("turn_end", {
      turnIndex: 2,
      message: { usage: { input: 10_000, output: 20_000 } }, // +0.50 = 1.10 USD
    });
    expect(h2.abortedCount).toBe(1);
    expect(
      readEvents(stageDir).some((e) => e.kind === "error" && e.code === "budget_cap_reached")
    ).toBe(true);
    await h2.fire("session_shutdown", {});
  });

  test("P1-10: serialized model failover handles overlapping 429s and network timeout errors", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-failover",
      models: [
        { provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" },
        { provider: "openai", id: "gpt-6.3-astra", thinking: "high" },
        { provider: "google", id: "gemini-2.5-pro", thinking: "medium" },
      ],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    process.env.FACTORY_STAGE_DIR = stageDir;

    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    // Fire two overlapping 429s simultaneously -> must step only once to gpt-6.3-astra (not skip!)
    await Promise.all([
      h.fire("after_provider_response", { status: 429 }),
      h.fire("after_provider_response", { status: 429 }),
    ]);
    await new Promise((r) => setTimeout(r, 20));
    expect(h.currentModel.id).toBe("gpt-6.3-astra");

    // Next: network timeout on turn 2 advances to gemini-2.5-pro
    await h.fire("turn_start", {});
    await h.fire("turn_end", {
      turnIndex: 2,
      outcome: "error",
      message: { stopReason: "error", errorMessage: "request timed out (ETIMEDOUT)" },
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(h.currentModel.id).toBe("gemini-2.5-pro");

    await h.fire("session_shutdown", {});
  });

  test("P1-11: gate tools enforce Rust GatePayload cardinality rules and handle resolution & abort", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-gates",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: null,
    });
    process.env.FACTORY_STAGE_DIR = stageDir;

    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    // Invalid empty question text in factory_ask rejected before writing req file
    const askTool = h.tools.get("factory_ask")!;
    await expect(
      askTool.execute(
        "g1",
        {
          questions: [
            {
              id: "q1",
              question: "   ",
              options: [{ label: "A" }, { label: "B" }],
            },
          ],
        },
        undefined,
        undefined,
        h.ctx
      )
    ).rejects.toThrow("must not be empty");

    // Invalid 1-option factory_grill rejected
    const grillTool = h.tools.get("factory_grill")!;
    await expect(
      grillTool.execute(
        "g2",
        {
          topic: "DB",
          round: 1,
          question: { id: "q1", question: "WAL?", options: [{ label: "Only 1" }] },
        },
        undefined,
        undefined,
        h.ctx
      )
    ).rejects.toThrow("2-4 options");

    // Invalid empty brief title rejected
    const briefTool = h.tools.get("factory_brief")!;
    await expect(
      briefTool.execute(
        "g3",
        {
          title: " ",
          goal: "Goal",
          chunks: [{ title: "C1", main_point: "M1" }],
        },
        undefined,
        undefined,
        h.ctx
      )
    ).rejects.toThrow("non-empty title and goal");

    // Valid blocking ask resolves when coordinator writes .res.json
    const askPromise = askTool.execute(
      "g4",
      {
        questions: [
          {
            id: "q1",
            question: "Pick transport?",
            options: [{ label: "Local" }, { label: "SSH" }],
          },
        ],
      },
      undefined,
      undefined,
      h.ctx
    );
    await new Promise((r) => setTimeout(r, 30));
    const gatesDir = path.join(stageDir, "gates");
    const reqFile = fs.readdirSync(gatesDir).find((f) => f.endsWith(".req.json"))!;
    const resFile = reqFile.replace(".req.json", ".res.json");
    fs.writeFileSync(path.join(gatesDir, resFile), JSON.stringify({ selected: ["Local"] }));

    const result = await askPromise;
    expect(result.content[0].text).toContain("Local");

    // Aborted gate does NOT emit gate_resolved
    const ac = new AbortController();
    const abortedPromise = askTool.execute(
      "g5",
      {
        questions: [
          {
            id: "q2",
            question: "Cancel me?",
            options: [{ label: "Yes" }, { label: "No" }],
          },
        ],
      },
      ac.signal,
      undefined,
      h.ctx
    );
    ac.abort();
    await expect(abortedPromise).rejects.toThrow("aborted");
    const resolvedCount = readEvents(stageDir).filter((e) => e.kind === "gate_resolved").length;
    expect(resolvedCount).toBe(1);

    await h.fire("session_shutdown", {});
  });

  test("P0: corrupt bridge-cursor.json fails closed and refuses to overwrite or shut down", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-corrupt",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    fs.writeFileSync(path.join(stageDir, "bridge-cursor.json"), "{corrupt-json!!!");
    fs.writeFileSync(
      path.join(stageDir, "inbox.jsonl"),
      `${JSON.stringify({ seq: 1, cmd_id: "s1", type: "shutdown" })}\n`
    );

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    expect(h.shutdownCount).toBe(0);
    expect(
      readEvents(stageDir).some((e) => e.kind === "error" && e.code === "cursor_corrupt_fail_closed")
    ).toBe(true);
    // Corrupt cursor preserved untouched for operator forensics, and /factory-resume MUST refuse
    expect(fs.readFileSync(path.join(stageDir, "bridge-cursor.json"), "utf8")).toBe(
      "{corrupt-json!!!"
    );
    await h.commands.get("factory-resume")!.handler("force", h.ctx);
    const completeBlocked = await h.tools
      .get("factory_complete_stage")!
      .execute("c", { verdict: "pass", summary: "blocked" }, undefined, undefined, h.ctx);
    expect(completeBlocked.content[0].text).toContain("Human Takeover");
    await h.fire("session_shutdown", {});

    // Empty `{}` cursor object must ALSO fail schema validation & fail closed
    const stageEmptyObj = createStageDir({
      stage_run_id: "st-empty-cursor",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    fs.writeFileSync(path.join(stageEmptyObj, "bridge-cursor.json"), "{}");
    process.env.FACTORY_STAGE_DIR = stageEmptyObj;
    const hEmpty = new MockPiHarness();
    factoryBridgeExtension(hEmpty.api() as never);
    await hEmpty.fire("session_start", {});
    expect(
      readEvents(stageEmptyObj).some(
        (e) => e.kind === "error" && e.code === "cursor_corrupt_fail_closed"
      )
    ).toBe(true);
    await hEmpty.fire("session_shutdown", {});
  });

  test("P0: interactive takeover during in-flight failover stops further candidates and abort", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-inflight",
      models: [
        { provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" },
        { provider: "openai", id: "gpt-6.3-astra", thinking: "high" },
        { provider: "google", id: "gemini-2.5-pro", thinking: "medium" },
      ],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    process.env.FACTORY_STAGE_DIR = stageDir;

    const h = new MockPiHarness();
    h.failSetModelFor.add("openai/gpt-6.3-astra");
    let attemptedModels: string[] = [];
    h.setModelHook = async (model) => {
      attemptedModels.push(`${model.provider}/${model.id}`);
      // Human takes over while first candidate switch is in flight
      await h.fire("input", { source: "interactive", text: "Hold on" });
    };
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    await h.fire("after_provider_response", { status: 429 });
    await new Promise((r) => setTimeout(r, 30));

    // Must NOT try gemini-2.5-pro or call ctx.abort() after takeover arrived!
    expect(attemptedModels).toEqual(["openai/gpt-6.3-astra"]);
    expect(h.abortedCount).toBe(0);
    await h.fire("session_shutdown", {});
  });

  test("P1: pending completion reconciles on reload, single 429 is not double-counted, and missing usage fails closed", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-reconcile",
      models: [
        { provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" },
        { provider: "openai", id: "gpt-6.3-astra", thinking: "high" },
      ],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: 2.0,
    });

    // Simulate crash after writing pendingCompletion before events.jsonl append
    fs.writeFileSync(
      path.join(stageDir, "bridge-cursor.json"),
      JSON.stringify({
        inboxOffset: 0,
        lastProcessedSeq: 0,
        initialPromptSent: true,
        takeoverActive: false,
        stageCompleted: false,
        completedVerdict: null,
        pendingCompletion: { verdict: "pass", summary: "recovered", ts_ms: 12345 },
        cumulativeCostUsd: 0,
        budgetExhausted: false,
        modelIndex: 0,
        failoverExhausted: false,
      })
    );

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h1 = new MockPiHarness();
    factoryBridgeExtension(h1.api() as never);
    await h1.fire("session_start", {});
    expect(
      readEvents(stageDir).some((e) => e.kind === "stage_completed" && e.summary === "recovered")
    ).toBe(true);
    await h1.fire("session_shutdown", {});

    // Second crash window: stage_completed already written to events.jsonl, pendingCompletion not yet cleared
    const stageDup = createStageDir({
      stage_run_id: "st-reconcile-dedupe",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    fs.writeFileSync(
      path.join(stageDup, "events.jsonl"),
      `${JSON.stringify({ kind: "stage_completed", verdict: "pass", summary: "already-sent", ts_ms: 999 })}\n`
    );
    fs.writeFileSync(
      path.join(stageDup, "bridge-cursor.json"),
      JSON.stringify({
        inboxOffset: 0,
        lastProcessedSeq: 0,
        initialPromptSent: true,
        takeoverActive: false,
        stageCompleted: false,
        completedVerdict: null,
        pendingCompletion: { verdict: "pass", summary: "already-sent", ts_ms: 999 },
        cumulativeCostUsd: 0,
        budgetExhausted: false,
        modelIndex: 0,
        failoverExhausted: false,
      })
    );
    process.env.FACTORY_STAGE_DIR = stageDup;
    const hDup = new MockPiHarness();
    factoryBridgeExtension(hDup.api() as never);
    await hDup.fire("session_start", {});
    expect(readEvents(stageDup).filter((e) => e.kind === "stage_completed")).toHaveLength(1);
    await hDup.fire("session_shutdown", {});

    // Threshold=1: single 429 + same-turn timeout error MUST switch only ONCE (to gpt-6.3-astra, NOT gemini!)
    const stageThresh1 = createStageDir({
      stage_run_id: "st-thresh1",
      models: [
        { provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" },
        { provider: "openai", id: "gpt-6.3-astra", thinking: "high" },
        { provider: "google", id: "gemini-2.5-pro", thinking: "medium" },
      ],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: 1.0,
      fallback_rates: {
        "*": { input_per_million: 100.0, output_per_million: 100.0 },
      },
    });
    process.env.FACTORY_STAGE_DIR = stageThresh1;
    const hT1 = new MockPiHarness();
    factoryBridgeExtension(hT1.api() as never);
    await hT1.fire("session_start", {});
    await hT1.fire("turn_start", {});
    await hT1.fire("after_provider_response", { status: 429 });
    await new Promise((r) => setTimeout(r, 20));
    expect(hT1.currentModel.id).toBe("gpt-6.3-astra");
    // Same turn ends with error + billable usage (0.50 USD) -> must NOT failover again, AND must count fallback cost!
    await hT1.fire("turn_end", {
      turnIndex: 1,
      outcome: "error",
      message: {
        stopReason: "error",
        errorMessage: "request timed out",
        usage: { input: 5_000, output: 0 }, // 0.50 USD at 100/M
      },
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(hT1.currentModel.id).toBe("gpt-6.3-astra");
    const turnEvt = readEvents(stageThresh1).find((e) => e.kind === "turn_ended");
    expect(turnEvt?.cost_usd).toBeCloseTo(0.5, 4);
    await hT1.fire("session_shutdown", {});

    // Fresh stage: verify 1 HTTP 429 + turn_end error does NOT double-count to threshold=2
    const stage2 = createStageDir({
      stage_run_id: "st-dedupe",
      models: [
        { provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" },
        { provider: "openai", id: "gpt-6.3-astra", thinking: "high" },
      ],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: 2.0,
    });
    process.env.FACTORY_STAGE_DIR = stage2;
    const h2 = new MockPiHarness();
    factoryBridgeExtension(h2.api() as never);
    await h2.fire("session_start", {});
    await h2.fire("turn_start", {});
    await h2.fire("after_provider_response", { status: 429 });
    await h2.fire("turn_end", {
      turnIndex: 1,
      outcome: "error",
      message: { stopReason: "error", errorMessage: "HTTP 429 rate limit timeout" },
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(h2.currentModel.id).toBe("claude-sonnet-4-6"); // threshold=2, only 1 error counted!

    // Non-error turn with absent usage under budget cap MUST fail closed and block completion
    await h2.fire("turn_start", {});
    await h2.fire("turn_end", { turnIndex: 2, outcome: "completed", message: {} });
    expect(h2.abortedCount).toBe(1);
    expect(
      readEvents(stage2).some(
        (e) => e.kind === "error" && e.code === "budget_accounting_unavailable"
      )
    ).toBe(true);
    const completeRes = await h2.tools
      .get("factory_complete_stage")!
      .execute("c", { verdict: "pass", summary: "try" }, undefined, undefined, h2.ctx);
    expect(completeRes.content[0].text).toContain("budget cap");
    await h2.fire("session_shutdown", {});
  });

  test("fb-5d70e3ee: a durable abort latch survives reload and suppresses the initial prompt", async () => {
    const stageDir = createStageDir(
      {
        stage_run_id: "st-abort-latch",
        models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
        max_transient_errors_before_failover: 2,
        stage_budget_cap_usd: null,
      },
      "Do the whole implementation now"
    );
    // Abort arrives BEFORE the bridge ever sends its initial prompt (operator aborted on spawn).
    fs.writeFileSync(
      path.join(stageDir, "inbox.jsonl"),
      JSON.stringify({
        seq: 1,
        cmd_id: "c1",
        type: "abort",
        reason: "operator_abort",
        close_run: true,
      }) + "\n"
    );

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h1 = new MockPiHarness();
    factoryBridgeExtension(h1.api() as never);
    await h1.fire("session_start", {});
    await new Promise((r) => setTimeout(r, 30));
    expect(h1.abortedCount).toBe(1);
    expect(h1.sentUserMessages).toHaveLength(0);

    // A later automated steer over the SAME inbox must also be ignored after reload.
    await h1.fire("session_shutdown", {});
    fs.appendFileSync(
      path.join(stageDir, "inbox.jsonl"),
      JSON.stringify({ seq: 2, cmd_id: "c2", type: "steer", message: "keep going" }) + "\n"
    );
    const h2 = new MockPiHarness();
    factoryBridgeExtension(h2.api() as never);
    await h2.fire("session_start", {});
    await new Promise((r) => setTimeout(r, 30));
    expect(h2.sentUserMessages).toHaveLength(0);
    expect(
      readEvents(stageDir).some(
        (e) => e.kind === "error" && e.code === "stage_already_completed"
      )
    ).toBe(true);
    await h2.fire("session_shutdown", {});
  });

  test("fb-5d70e3ee: a transient Abort Turn keeps the stage steerable", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-turn-abort",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: null,
    });
    fs.writeFileSync(
      path.join(stageDir, "inbox.jsonl"),
      [
        JSON.stringify({ seq: 1, cmd_id: "c1", type: "abort", reason: "turn_only", close_run: false }),
        JSON.stringify({ seq: 2, cmd_id: "c2", type: "steer", message: "still steerable" }),
      ].join("\n") + "\n"
    );

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});
    await new Promise((r) => setTimeout(r, 30));

    expect(h.abortedCount).toBe(1);
    // A turn abort must NOT latch permanent closure: later steering still reaches the agent.
    expect(h.sentUserMessages.map((m) => m.content)).toContain("still steerable");
    await h.fire("session_shutdown", {});
  });

  test("harness profile stage_env is applied to process.env without overriding FACTORY_STAGE_DIR", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-stage-env",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 2,
      stage_budget_cap_usd: null,
      stage_env: {
        FACTORY_TEST_NONSECRET_FLAG: "enabled-42",
        FACTORY_STAGE_DIR: "/evil/override",
      },
    });
    process.env.FACTORY_STAGE_DIR = stageDir;
    delete process.env.FACTORY_TEST_NONSECRET_FLAG;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    expect(process.env.FACTORY_TEST_NONSECRET_FLAG).toBe("enabled-42");
    expect(process.env.FACTORY_STAGE_DIR).toBe(stageDir);
    delete process.env.FACTORY_TEST_NONSECRET_FLAG;
  });

  test("RFC-004 P1-4: factory_complete_stage emits named transition and preserves it across reload", async () => {
    const stageDirect = createStageDir({
      stage_run_id: "st-named-transition-direct",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    process.env.FACTORY_STAGE_DIR = stageDirect;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    // Blank transition rejected cleanly
    await expect(
      h.tools
        .get("factory_complete_stage")!
        .execute("c-bad", { verdict: "pass", transition: "   ", summary: "bad" }, undefined, undefined, h.ctx)
    ).rejects.toThrow("non-empty");

    await h.tools
      .get("factory_complete_stage")!
      .execute(
        "c-ok",
        { verdict: "pass", transition: "re_discover", summary: "need deeper discovery" },
        undefined,
        undefined,
        h.ctx
      );
    const directEvents = readEvents(stageDirect);
    expect(
      directEvents.some(
        (e) =>
          e.kind === "stage_completed" &&
          e.verdict === "pass" &&
          e.transition === "re_discover"
      )
    ).toBe(true);
    await h.fire("session_shutdown", {});

    // Crash recovery preserves pendingCompletion.transition!
    const stageRec = createStageDir({
      stage_run_id: "st-named-transition-recover",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    fs.writeFileSync(
      path.join(stageRec, "bridge-cursor.json"),
      JSON.stringify({
        inboxOffset: 0,
        lastProcessedSeq: 0,
        initialPromptSent: true,
        takeoverActive: false,
        stageCompleted: false,
        completedVerdict: null,
        pendingCompletion: {
          verdict: "pass",
          transition: "re_discover",
          summary: "recovered transition",
          ts_ms: 54321,
        },
        cumulativeCostUsd: 0,
        budgetExhausted: false,
        modelIndex: 0,
        failoverExhausted: false,
      })
    );
    process.env.FACTORY_STAGE_DIR = stageRec;
    const hRec = new MockPiHarness();
    factoryBridgeExtension(hRec.api() as never);
    await hRec.fire("session_start", {});
    expect(
      readEvents(stageRec).some(
        (e) =>
          e.kind === "stage_completed" &&
          e.transition === "re_discover" &&
          e.summary === "recovered transition"
      )
    ).toBe(true);
    await hRec.fire("session_shutdown", {});
  });

  test("in-turn artifact schema validation catches malformed arch-check.json, pr-result.json, and memory-proposals.json", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-artifact-schema-guards",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
    });
    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    const emitTool = h.tools.get("factory_emit_artifact")!;
    const completeTool = h.tools.get("factory_complete_stage")!;

    // 1. Malformed arch-check.json (exact `{ "status": "pass" }` shape hit on todoapp!) is rejected in-turn!
    const badArch = (await emitTool.execute(
      "c1",
      {
        name: "arch-check.json",
        content: JSON.stringify({ status: "pass", violations: [] }),
      },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean; content: Array<{ text: string }> };
    expect(badArch.isError).toBe(true);
    expect(badArch.content[0].text).toContain('use "verdict" instead');

    // Valid arch-check.json is accepted!
    const goodArch = (await emitTool.execute(
      "c2",
      {
        name: "arch-check.json",
        content: JSON.stringify({ verdict: "pass", violations: [] }),
      },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean };
    expect(goodArch.isError).toBeUndefined();

    // 2. Malformed pr-result.json (missing head_sha / non-integer pr_number) is rejected in-turn!
    const badPr = (await emitTool.execute(
      "c3",
      {
        name: "pr-result.json",
        content: JSON.stringify([{ repo_id: "repo-1", branch: "b", base_branch: "main", pr_number: "1" }]),
      },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean; content: Array<{ text: string }> };
    expect(badPr.isError).toBe(true);
    expect(badPr.content[0].text).toContain("pr-result.json");

    // Valid pr-result.json is accepted!
    const goodPr = (await emitTool.execute(
      "c4",
      {
        name: "pr-result.json",
        content: JSON.stringify([
          {
            repo_id: "repo-1",
            branch: "factory/ch-1",
            base_branch: "main",
            pr_number: 1,
            pr_url: "https://github.com/org/repo/pull/1",
            head_sha: "0123456789abcdef",
          },
        ]),
      },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean };
    expect(goodPr.isError).toBeUndefined();

    // 3. Malformed memory-proposals.json (ephemeral target_layer="task") is rejected!
    const badMem = (await emitTool.execute(
      "c5",
      {
        name: "memory-proposals.json",
        content: JSON.stringify([
          {
            target_layer: "task",
            scope_id: "r1",
            target_path: "a.md",
            rationale: "bad",
            diff_markdown: "x",
          },
        ]),
      },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean };
    expect(badMem.isError).toBe(true);

    // 4. Direct disk write of malformed arch-check.json STILL blocks factory_complete_stage(verdict="pass")!
    fs.writeFileSync(
      path.join(stageDir, "artifacts", "arch-check.json"),
      JSON.stringify({ status: "pass", violations: [] })
    );
    const blockedComplete = (await completeTool.execute(
      "c6",
      { verdict: "pass", summary: "done" },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean; content: Array<{ text: string }> };
    expect(blockedComplete.isError).toBe(true);
    expect(blockedComplete.content[0].text).toContain("arch-check.json");

    // 2b. Malformed optional typed fields `parent_change_id` / `branch_point_sha` rejected!
    const badPrOptional = (await emitTool.execute(
      "c3b",
      {
        name: "pr-result.json",
        content: JSON.stringify([
          {
            repo_id: "repo-1",
            branch: "factory/ch-1",
            base_branch: "main",
            pr_number: 1,
            head_sha: "0123456789abcdef",
            parent_change_id: 12345,
            branch_point_sha: { bad: true },
          },
        ]),
      },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean; content: Array<{ text: string }> };
    expect(badPrOptional.isError).toBe(true);
    expect(badPrOptional.content[0].text).toContain("parent_change_id");
    expect(badPrOptional.content[0].text).toContain("branch_point_sha");

    // 4b. Direct disk write with invalid UTF-8 bytes is rejected by fatal UTF-8 decoder!
    fs.writeFileSync(
      path.join(stageDir, "artifacts", "arch-check.json"),
      Buffer.from([0x7b, 0x22, 0xff, 0xfe, 0x22, 0x7d])
    );
    const badUtf8Complete = (await completeTool.execute(
      "c6b",
      { verdict: "pass", summary: "bad utf8" },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean; content: Array<{ text: string }> };
    expect(badUtf8Complete.isError).toBe(true);
    expect(badUtf8Complete.content[0].text).toContain("invalid UTF-8");

    // Once repaired to valid ArchCheckReport JSON, factory_complete_stage succeeds!
    fs.writeFileSync(
      path.join(stageDir, "artifacts", "arch-check.json"),
      JSON.stringify({ verdict: "pass", violations: [] })
    );
    const okComplete = (await completeTool.execute(
      "c7",
      { verdict: "pass", summary: "clean arch check" },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean };
    expect(okComplete.isError).toBeUndefined();
    await h.fire("session_shutdown", {});
  });

  test("Item #8: factory_complete_stage rejects undeclared transition keys (e.g. human:approve) in-turn so agent self-corrects", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-allowed-transitions",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: null,
      allowed_transitions: ["pass", "$needs_intervention"],
    });
    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    const completeTool = h.tools.get("factory_complete_stage")!;
    // Echoing incoming trigger "human:approve" MUST return an immediate tool error WITHOUT ending the stage!
    const rejected = (await completeTool.execute(
      "c-bad-tr",
      { verdict: "pass", transition: "human:approve", summary: "opened PR" },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean; content: Array<{ text: string }> };
    expect(rejected.isError).toBe(true);
    expect(rejected.content[0].text).toContain("human:approve");
    expect(rejected.content[0].text).toContain('"pass"');

    // Verify no `stage_completed` event was written yet!
    const eventsBefore = fs.existsSync(path.join(stageDir, "events.jsonl"))
      ? fs.readFileSync(path.join(stageDir, "events.jsonl"), "utf8")
      : "";
    expect(eventsBefore).not.toContain('"stage_completed"');

    // Self-correction in the next turn with valid transition="pass" succeeds cleanly!
    const accepted = (await completeTool.execute(
      "c-ok-tr",
      { verdict: "pass", transition: "pass", summary: "opened PR" },
      undefined,
      undefined,
      h.ctx
    )) as { isError?: boolean };
    expect(accepted.isError).toBeUndefined();
    const eventsAfter = fs.readFileSync(path.join(stageDir, "events.jsonl"), "utf8");
    expect(eventsAfter).toContain('"stage_completed"');
    expect(eventsAfter).toContain('"transition":"pass"');
    await h.fire("session_shutdown", {});
  });

  test("Phase D1 #26 & #29: resolves model-family fallback rates when gateway reports cost=0 and skips post-complete 0-token aborted turns", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-aigw-cost-fallback",
      models: [{ provider: "ai-gw-anthropic-1m", id: "claude-opus-5-5", thinking: "high" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: 10.0,
      fallback_rates: {
        "claude-opus": {
          input_per_million: 15.0,
          output_per_million: 75.0,
          cache_read_per_million: 1.5,
        },
      },
    });
    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    h.availableModels.push({ provider: "ai-gw-anthropic-1m", id: "claude-opus-5-5" });
    h.ctx.model = { provider: "ai-gw-anthropic-1m", id: "claude-opus-5-5" };
    factoryBridgeExtension(h.api() as never);
    await h.fire("session_start", {});

    // Simulate AI Gateway reporting cost.total = 0 alongside real token counts!
    await h.fire("turn_end", {
      turnIndex: 1,
      outcome: "success",
      message: {
        usage: {
          input: 100_000,
          output: 10_000,
          cacheRead: 1_000_000,
          cost: { total: 0 },
        },
      },
    });

    // Complete stage, then fire synthetic 0-token aborted turn_end (should be suppressed!)
    await h.tools
      .get("factory_complete_stage")!
      .execute("c-done", { verdict: "pass", summary: "done" }, undefined, undefined, h.ctx);
    await h.fire("turn_end", {
      turnIndex: 2,
      outcome: "aborted",
      message: { usage: { input: 0, output: 0, cacheRead: 0, cost: { total: 0 } } },
    });
    // Non-aborted 0-token turn post-completion MUST still be emitted!
    await h.fire("turn_end", {
      turnIndex: 3,
      outcome: "success",
      message: { usage: { input: 0, output: 0, cacheRead: 0, cost: { total: 0 } } },
    });
    // Aborted turn with positive reported cost MUST still be emitted!
    await h.fire("turn_end", {
      turnIndex: 4,
      outcome: "aborted",
      message: { usage: { input: 0, output: 0, cacheRead: 0, cost: { total: 0.12 } } },
    });

    const events = fs
      .readFileSync(path.join(stageDir, "events.jsonl"), "utf8")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    const turnEnds = events.filter((e) => e.kind === "turn_ended");
    expect(turnEnds).toHaveLength(3);
    // 0.1M * 15 + 0.01M * 75 + 1.0M * 1.5 = 1.5 + 0.75 + 1.5 = 3.75 USD
    expect(turnEnds[0].cost_usd).toBeCloseTo(3.75, 5);
    expect(turnEnds[1].turn_index).toBe(3);
    expect(turnEnds[2].turn_index).toBe(4);
    expect(turnEnds[2].cost_usd).toBeCloseTo(0.12, 5);
    await h.fire("session_shutdown", {});
  });

  test("exposes 4 zero-inbound bundle-backed read-only context tools with strict containment & bounds (Phase D4 #14)", async () => {
    const stageDir = createStageDir({
      stage_run_id: "st-d4-ctx",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "medium" }],
      max_transient_errors_before_failover: 1,
      stage_budget_cap_usd: 5.0,
    });
    const inputsDir = path.join(stageDir, "inputs");
    const priorDir = path.join(inputsDir, "prior-artifacts");
    fs.mkdirSync(priorDir, { recursive: true });
    fs.writeFileSync(
      path.join(priorDir, "verification-report.md"),
      "# Cycle 1 Report\n- Fixed null pointer\n"
    );
    fs.writeFileSync(path.join(priorDir, "big.txt"), "A".repeat(1024));
    // Symlink escape attempt inside prior-artifacts MUST be rejected!
    const secretFile = path.join(stageDir, "secret.txt");
    fs.writeFileSync(secretFile, "TOP_SECRET");
    fs.symlinkSync(secretFile, path.join(priorDir, "escape.txt"));

    fs.writeFileSync(
      path.join(inputsDir, "stage-context.json"),
      JSON.stringify({
        schema_version: 1,
        run: {
          run_id: "run-d4",
          stage_id: "test_review",
          attempt_no: 2,
          review_cycle_count: 1,
          allowed_transitions: ["pass", "backtrack_implement"],
        },
        plan: {
          plan_id: "plan-d4",
          version: 1,
          changes: [{ slug: "ch-1", status: "running", review_cycle_count: 1 }],
        },
        artifacts: [
          {
            name: "verification-report.md",
            staged_file: "verification-report.md",
            attempt_id: "att-prev",
            stage_id: "test_review",
            attempt_no: 1,
            size_bytes: 38,
            sha256: "abc",
          },
        ],
        feedback: {
          gate_decisions: [{ gate_id: "g-1", stage_id: "plan_signoff" }],
          operator_comments: [{ body: "Keep API stable" }],
          pr_comments: [
            {
              pr_number: 12,
              author: "alice",
              body: "Handle empty list",
              comment_url: "https://github.com/org/repo/pull/12#discussion_r1",
            },
          ],
        },
      })
    );

    process.env.FACTORY_STAGE_DIR = stageDir;
    const h = new MockPiHarness();
    factoryBridgeExtension(h.api() as never);

    // 1. factory_get_run_context
    const runCtx = (await h.tools
      .get("factory_get_run_context")!
      .execute("c1", {}, undefined, undefined, h.ctx)) as { content: Array<{ text: string }> };
    expect(JSON.parse(runCtx.content[0].text).run_id).toBe("run-d4");

    // 2. factory_get_plan
    const planRes = (await h.tools
      .get("factory_get_plan")!
      .execute("c2", {}, undefined, undefined, h.ctx)) as { content: Array<{ text: string }> };
    expect(JSON.parse(planRes.content[0].text).plan_id).toBe("plan-d4");

    // 3. factory_read_artifact (list mode + read mode + bounded truncation + traversal/symlink rejection)
    const listRes = (await h.tools
      .get("factory_read_artifact")!
      .execute("c3", {}, undefined, undefined, h.ctx)) as { content: Array<{ text: string }> };
    expect(JSON.parse(listRes.content[0].text).artifacts).toHaveLength(1);

    const readRes = (await h.tools
      .get("factory_read_artifact")!
      .execute("c4", { name: "verification-report.md" }, undefined, undefined, h.ctx)) as {
      isError?: boolean;
      content: Array<{ text: string }>;
    };
    expect(readRes.isError).toBeUndefined();
    expect(readRes.content[0].text).toContain("Fixed null pointer");

    const truncRes = (await h.tools
      .get("factory_read_artifact")!
      .execute("c5", { name: "big.txt", max_bytes: 16 }, undefined, undefined, h.ctx)) as {
      content: Array<{ text: string }>;
      details: { truncated: boolean; bytes_read: number };
    };
    expect(truncRes.details.truncated).toBe(true);
    expect(truncRes.details.bytes_read).toBe(16);
    expect(truncRes.content[0].text).toContain("truncated to 16 of 1024 bytes");

    const travRes = (await h.tools
      .get("factory_read_artifact")!
      .execute("c6", { name: "../secret.txt" }, undefined, undefined, h.ctx)) as { isError?: boolean };
    expect(travRes.isError).toBe(true);

    const symRes = (await h.tools
      .get("factory_read_artifact")!
      .execute("c7", { name: "escape.txt" }, undefined, undefined, h.ctx)) as { isError?: boolean };
    expect(symRes.isError).toBe(true);

    // 4. factory_get_feedback
    const fbRes = (await h.tools
      .get("factory_get_feedback")!
      .execute("c8", {}, undefined, undefined, h.ctx)) as { content: Array<{ text: string }> };
    const fbJson = JSON.parse(fbRes.content[0].text) as {
      pr_comments: Array<{ author: string; comment_url: string }>;
    };
    expect(fbJson.pr_comments[0].author).toBe("alice");
    expect(fbJson.pr_comments[0].comment_url).toBe(
      "https://github.com/org/repo/pull/12#discussion_r1"
    );

    // 5. P0-2: Symlinked `inputs/` directory escape MUST fail closed for BOTH context & artifacts!
    const outsideDir = fs.mkdtempSync(path.join(os.tmpdir(), "factory-outside-inputs-"));
    fs.mkdirSync(path.join(outsideDir, "prior-artifacts"), { recursive: true });
    fs.writeFileSync(path.join(outsideDir, "stage-context.json"), JSON.stringify({ run: { run_id: "escaped" } }));
    fs.writeFileSync(path.join(outsideDir, "prior-artifacts", "leak.md"), "LEAKED");
    const symStage = createStageDir({
      stage_run_id: "st-d4-symdir",
      models: [{ provider: "anthropic", id: "claude-sonnet-4-6", thinking: "medium" }],
      max_transient_errors_before_failover: 1,
    });
    fs.symlinkSync(outsideDir, path.join(symStage, "inputs"));
    process.env.FACTORY_STAGE_DIR = symStage;
    const hSym = new MockPiHarness();
    factoryBridgeExtension(hSym.api() as never);
    const symCtx = (await hSym.tools
      .get("factory_get_run_context")!
      .execute("s1", {}, undefined, undefined, hSym.ctx)) as { details: { present: boolean } };
    expect(symCtx.details.present).toBe(false);
    const symArt = (await hSym.tools
      .get("factory_read_artifact")!
      .execute("s2", { name: "leak.md" }, undefined, undefined, hSym.ctx)) as { isError?: boolean };
    expect(symArt.isError).toBe(true);

    // 6. Multibyte UTF-8 truncation trims partial codepoint cleanly (no U+FFFD) & accurate bytes_read!
    fs.writeFileSync(path.join(priorDir, "emoji.txt"), "🚀🎉🔥✅", "utf8");
    process.env.FACTORY_STAGE_DIR = stageDir;
    const h2 = new MockPiHarness();
    factoryBridgeExtension(h2.api() as never);
    const utf8Res = (await h2.tools
      .get("factory_read_artifact")!
      .execute("u1", { name: "emoji.txt", max_bytes: 6 }, undefined, undefined, h2.ctx)) as {
      content: Array<{ text: string }>;
      details: { truncated: boolean; bytes_read: number };
    };
    expect(utf8Res.details.truncated).toBe(true);
    expect(utf8Res.details.bytes_read).toBe(4);
    expect(utf8Res.content[0].text).toContain("🚀");
    expect(utf8Res.content[0].text).not.toContain("\uFFFD");

    // 7. Non-regular FIFO returns an error immediately (O_NONBLOCK) without hanging the event loop!
    if (process.platform !== "win32") {
      const fifoPath = path.join(priorDir, "stall.fifo");
      const mk = Bun.spawnSync(["mkfifo", fifoPath]);
      if (mk.exitCode === 0) {
        const fifoRes = (await h2.tools
          .get("factory_read_artifact")!
          .execute("f1", { name: "stall.fifo" }, undefined, undefined, h2.ctx)) as {
          isError?: boolean;
          content: Array<{ text: string }>;
        };
        expect(fifoRes.isError).toBe(true);
        expect(fifoRes.content[0].text).toContain("non-regular");
      }
    }
  });
});

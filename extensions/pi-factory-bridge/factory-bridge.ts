import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

export interface ModelSpec {
  provider: string;
  id: string;
  thinking: "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";
}

export interface FallbackRateSpec {
  input_per_million: number;
  output_per_million: number;
  cache_read_per_million?: number;
}

export interface StageEnvConfig {
  stage_run_id: string;
  run_id?: string;
  stage_id?: string;
  project_slug?: string;
  requirement_slug?: string;
  models: ModelSpec[];
  max_transient_errors_before_failover: number;
  stage_budget_cap_usd: number | null;
  fallback_rates?: Record<string, FallbackRateSpec>;
  /** Strictly non-secret profile stage_env entries applied inside the worker process (never via rex --env). */
  stage_env?: Record<string, string>;
  /** Declared outgoing transition keys for this stage (fail-fast validation on `factory_complete_stage`). */
  allowed_transitions?: string[];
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
  /** `true` = permanent Run closure; `false`/absent = cancel the current turn only. */
  close_run?: boolean;
}

interface PendingCompletion {
  verdict: string;
  transition?: string;
  summary: string;
  ts_ms: number;
}

interface PersistedCursor {
  inboxOffset: number;
  lastProcessedSeq: number;
  initialPromptSent: boolean;
  takeoverActive: boolean;
  stageCompleted: boolean;
  completedVerdict: string | null;
  pendingCompletion: PendingCompletion | null;
  cumulativeCostUsd: number;
  budgetExhausted: boolean;
  /**
   * Durable Run-level abort latch: once set, NO automated prompt is ever sent again.
   * Optional so cursors written by older bridge builds still load (treated as `false`).
   */
  aborted?: boolean;
  modelIndex: number;
  failoverExhausted: boolean;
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
  cursorCorrupt: boolean;
  cursorLoadError: string | null;
  inboxOffset: number;
  lastProcessedSeq: number;
  initialPromptSent: boolean;
  takeoverActive: boolean;
  stageCompleted: boolean;
  completedVerdict: string | null;
  completedStatusText: string | null;
  pendingCompletion: PendingCompletion | null;
  settlementNudgeCount: number;
  modelIndex: number;
  transientErrors: number;
  turnHadHttpTransientError: boolean;
  failoverInProgress: boolean;
  failoverExhausted: boolean;
  cumulativeCostUsd: number;
  budgetExhausted: boolean;
  /** Durable Run-level abort latch (see `PersistedCursor.aborted`). */
  aborted: boolean;
  pendingModelSwitchKind: "automatic_failover" | "manual_override" | null;
  pendingModelSwitchReason: string | null;
  lastModelQualified: string;
  toolStartTimes: Map<string, number>;
  inboxWatcher: fs.FSWatcher | null;
  inboxPollTimer: ReturnType<typeof setInterval> | null;
  inboxProcessing: boolean;
  inboxDirty: boolean;
}

interface AskOptionInput {
  label: string;
  description?: string;
  recommended?: boolean;
  tradeoffs?: string[];
}

interface AskQuestionInput {
  id: string;
  question: string;
  context?: string;
  multi_select?: boolean;
  options: AskOptionInput[];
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
    fs.writeFileSync(tmpPath, content, { encoding: "utf8", flag: "wx" });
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

export function extractCompleteLfLinesWithOffsets(
  buf: Buffer
): Array<{ line: Buffer; endOffset: number }> {
  const records: Array<{ line: Buffer; endOffset: number }> = [];
  let start = 0;
  for (let i = 0; i < buf.length; i += 1) {
    if (buf[i] === 0x0a) {
      let end = i;
      if (end > start && buf[end - 1] === 0x0d) {
        end -= 1;
      }
      records.push({ line: buf.subarray(start, end), endOffset: i + 1 });
      start = i + 1;
    }
  }
  return records;
}

/**
 * Filesystem-safe artifact path resolution (P0-3):
 * - Rejects blank, whitespace-padded, absolute, and `.`/`..` traversal paths.
 * - Walks every existing path component using `lstatSync` to reject symlinks anywhere
 *   along the root, intermediate directories, or target file.
 * - Verifies `realpathSync` of the deepest existing parent stays strictly inside `artifactsDir`.
 */
export function safeRelativeArtifactPath(artifactsDir: string, relPath: string): string {
  if (!relPath || relPath !== relPath.trim() || path.isAbsolute(relPath)) {
    throw new Error(`Artifact path must be a clean non-empty relative path: ${relPath}`);
  }
  const rawSegments = relPath.split(/[\\/]/);
  if (
    rawSegments.length === 0 ||
    rawSegments.some((seg) => seg === "" || seg === "." || seg === "..")
  ) {
    throw new Error(`Artifact path contains invalid segment: ${relPath}`);
  }

  fs.mkdirSync(artifactsDir, { recursive: true });
  const rootStat = fs.lstatSync(artifactsDir);
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) {
    throw new Error(`Artifacts root is not a real directory: ${artifactsDir}`);
  }
  const realRoot = fs.realpathSync(artifactsDir);

  let current = realRoot;
  let deepestExisting = realRoot;
  for (let i = 0; i < rawSegments.length; i += 1) {
    current = path.join(current, rawSegments[i]);
    if (fs.existsSync(current)) {
      const st = fs.lstatSync(current);
      if (st.isSymbolicLink()) {
        throw new Error(`Artifact path traverses symlink component: ${relPath}`);
      }
      const isLast = i === rawSegments.length - 1;
      if (!isLast && !st.isDirectory()) {
        throw new Error(`Artifact parent component is not a directory: ${relPath}`);
      }
      if (isLast && st.isDirectory()) {
        throw new Error(`Artifact target is an existing directory: ${relPath}`);
      }
      deepestExisting = current;
    } else {
      break;
    }
  }

  const realExisting = fs.realpathSync(deepestExisting);
  if (realExisting !== realRoot && !realExisting.startsWith(`${realRoot}${path.sep}`)) {
    throw new Error(`Artifact path escapes artifacts directory: ${relPath}`);
  }

  const finalTarget = path.join(realRoot, ...rawSegments);
  if (!finalTarget.startsWith(`${realRoot}${path.sep}`)) {
    throw new Error(`Artifact path escapes artifacts directory: ${relPath}`);
  }
  return finalTarget;
}

/**
 * Validate AskQuestion cardinality matching canonical Rust `GatePayload::validate()` (P1-11).
 */
export function validateAskQuestion(q: AskQuestionInput, requireOptions: boolean): void {
  if (!q.question || !q.question.trim()) {
    throw new Error(`Gate question "${q.id}" text must not be empty`);
  }
  const count = Array.isArray(q.options) ? q.options.length : 0;
  if (requireOptions) {
    if (count < 2 || count > 4) {
      throw new Error(`Gate question "${q.id}" must have 2-4 options (got ${count})`);
    }
  } else if (count !== 0 && (count < 2 || count > 4)) {
    throw new Error(`Gate question "${q.id}" must have 0 or 2-4 options (got ${count})`);
  }
}

function loadCursorFile(
  filePath: string
): { cursor: PersistedCursor | null; corruptError: string | null } {
  let raw: string;
  try {
    raw = fs.readFileSync(filePath, "utf8");
  } catch (err) {
    const code = (err as NodeJS.ErrnoException)?.code;
    if (code === "ENOENT") {
      return { cursor: null, corruptError: null };
    }
    return { cursor: null, corruptError: `unreadable cursor file: ${String(err)}` };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw) as unknown;
  } catch (err) {
    return { cursor: null, corruptError: `malformed cursor JSON: ${String(err)}` };
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return { cursor: null, corruptError: "cursor JSON root is not an object" };
  }
  const obj = parsed as Record<string, unknown>;
  const isNonNegInt = (v: unknown): v is number =>
    typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= MAX_SAFE_JS_INT;
  const isNonNegNum = (v: unknown): v is number =>
    typeof v === "number" && Number.isFinite(v) && v >= 0;
  const isValidPending = (v: unknown): v is PendingCompletion | null => {
    if (v === null) return true;
    if (typeof v !== "object" || Array.isArray(v)) return false;
    const p = v as Record<string, unknown>;
    const transitionOk =
      p.transition === undefined ||
      (typeof p.transition === "string" && p.transition.trim().length > 0);
    return (
      typeof p.verdict === "string" &&
      transitionOk &&
      typeof p.summary === "string" &&
      typeof p.ts_ms === "number" &&
      Number.isFinite(p.ts_ms)
    );
  };

  if (
    !isNonNegInt(obj.inboxOffset) ||
    !isNonNegInt(obj.lastProcessedSeq) ||
    typeof obj.initialPromptSent !== "boolean" ||
    typeof obj.takeoverActive !== "boolean" ||
    typeof obj.stageCompleted !== "boolean" ||
    (obj.completedVerdict !== null && typeof obj.completedVerdict !== "string") ||
    !isValidPending(obj.pendingCompletion) ||
    !isNonNegNum(obj.cumulativeCostUsd) ||
    typeof obj.budgetExhausted !== "boolean" ||
    (obj.aborted !== undefined && typeof obj.aborted !== "boolean") ||
    !isNonNegInt(obj.modelIndex) ||
    typeof obj.failoverExhausted !== "boolean"
  ) {
    return {
      cursor: null,
      corruptError: "cursor JSON failed strict schema validation (missing or invalid fields)",
    };
  }

  return { cursor: obj as unknown as PersistedCursor, corruptError: null };
}

function eventsFileHasStageCompleted(eventsPath: string): boolean {
  if (!fs.existsSync(eventsPath)) return false;
  try {
    const raw = fs.readFileSync(eventsPath, "utf8");
    for (const line of raw.split("\n")) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      try {
        const rec = JSON.parse(trimmed) as { kind?: string };
        if (rec.kind === "stage_completed") return true;
      } catch {
        // ignore malformed lines
      }
    }
  } catch {
    return false;
  }
  return false;
}

function resolveFallbackRate(
  rates: Record<string, FallbackRateSpec> | undefined,
  qualifiedModel: string
): FallbackRateSpec | undefined {
  if (!rates) return undefined;
  const trimmed = qualifiedModel.trim();
  if (!trimmed) return rates["*"];
  if (rates[trimmed]) return rates[trimmed];
  const bare = trimmed.includes("/") ? trimmed.slice(trimmed.lastIndexOf("/") + 1) : trimmed;
  if (bare && rates[bare]) return rates[bare];
  // Match longest model-family prefix (e.g. `ai-gw-anthropic-1m/claude-opus-5-5` -> `claude-opus`)
  const lowerBare = bare.toLowerCase();
  const lowerFull = trimmed.toLowerCase();
  let bestKey = "";
  let bestRate: FallbackRateSpec | undefined;
  for (const [k, spec] of Object.entries(rates)) {
    if (k === "*") continue;
    const lk = k.toLowerCase();
    if (
      (lowerBare === lk ||
        lowerBare.startsWith(`${lk}-`) ||
        lowerBare.startsWith(`${lk}.`) ||
        lowerFull.startsWith(`${lk}-`)) &&
      lk.length > bestKey.length
    ) {
      bestKey = lk;
      bestRate = spec;
    }
  }
  return bestRate ?? rates["*"];
}

function looksLikeTransientNetworkError(message: string): boolean {
  const lower = message.toLowerCase();
  return (
    lower.includes("timeout") ||
    lower.includes("timed out") ||
    lower.includes("etimedout") ||
    lower.includes("econnreset") ||
    lower.includes("econnrefused") ||
    lower.includes("socket hang up") ||
    lower.includes("fetch failed") ||
    lower.includes("network")
  );
}

export default function factoryBridgeExtension(pi: ExtensionAPI): void {
  const stageDirEnv = process.env.FACTORY_STAGE_DIR;
  if (!stageDirEnv || !stageDirEnv.trim()) {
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

  // Apply non-secret HarnessProfile `stage_env` entries synchronously at extension load time so
  // sibling extensions (e.g. web search) see them without relaxing Rex's strict `--env` allowlist.
  if (config.stage_env && typeof config.stage_env === "object") {
    for (const [k, v] of Object.entries(config.stage_env)) {
      if (k !== "FACTORY_STAGE_DIR" && typeof v === "string") {
        process.env[k] = v;
      }
    }
  }

  const cursorPath = path.join(stageDir, "bridge-cursor.json");
  const { cursor: savedCursor, corruptError } = loadCursorFile(cursorPath);

  const initialModelIndex =
    typeof savedCursor?.modelIndex === "number" &&
    savedCursor.modelIndex >= 0 &&
    savedCursor.modelIndex < config.models.length
      ? savedCursor.modelIndex
      : 0;

  const state: BridgeState = {
    stageDir,
    eventsPath: path.join(stageDir, "events.jsonl"),
    inboxPath: path.join(stageDir, "inbox.jsonl"),
    gatesDir: path.join(stageDir, "gates"),
    artifactsDir: path.join(stageDir, "artifacts"),
    promptPath: path.join(stageDir, "stage-prompt.md"),
    cursorPath,
    config,
    cursorCorrupt: corruptError !== null,
    cursorLoadError: corruptError,
    inboxOffset: savedCursor?.inboxOffset ?? 0,
    lastProcessedSeq: savedCursor?.lastProcessedSeq ?? 0,
    initialPromptSent: savedCursor?.initialPromptSent ?? false,
    // Fail closed if persisted cursor is corrupt/unreadable so takeover/completion/budget state is never lost.
    takeoverActive: corruptError !== null ? true : (savedCursor?.takeoverActive ?? false),
    stageCompleted: savedCursor?.stageCompleted ?? false,
    completedVerdict: savedCursor?.completedVerdict ?? null,
    completedStatusText: null,
    pendingCompletion: savedCursor?.pendingCompletion ?? null,
    settlementNudgeCount: 0,
    modelIndex: initialModelIndex,
    transientErrors: 0,
    turnHadHttpTransientError: false,
    failoverInProgress: false,
    failoverExhausted: savedCursor?.failoverExhausted ?? false,
    cumulativeCostUsd: savedCursor?.cumulativeCostUsd ?? 0,
    budgetExhausted: savedCursor?.budgetExhausted ?? false,
    aborted: savedCursor?.aborted ?? false,
    pendingModelSwitchKind: null,
    pendingModelSwitchReason: null,
    lastModelQualified: config.models[initialModelIndex]
      ? `${config.models[initialModelIndex].provider}/${config.models[initialModelIndex].id}`
      : "unknown",
    toolStartTimes: new Map(),
    inboxWatcher: null,
    inboxPollTimer: null,
    inboxProcessing: false,
    inboxDirty: false,
  };

  function emit(event: Record<string, unknown>): void {
    appendJsonLine(state.eventsPath, event);
  }

  function persistCursor(): void {
    if (state.cursorCorrupt) {
      // Never overwrite a corrupt cursor file automatically.
      return;
    }
    const payload: PersistedCursor = {
      inboxOffset: state.inboxOffset,
      lastProcessedSeq: state.lastProcessedSeq,
      initialPromptSent: state.initialPromptSent,
      takeoverActive: state.takeoverActive,
      stageCompleted: state.stageCompleted,
      completedVerdict: state.completedVerdict,
      pendingCompletion: state.pendingCompletion,
      cumulativeCostUsd: state.cumulativeCostUsd,
      budgetExhausted: state.budgetExhausted,
      aborted: state.aborted,
      modelIndex: state.modelIndex,
      failoverExhausted: state.failoverExhausted,
    };
    try {
      writeFileAtomic(state.cursorPath, JSON.stringify(payload, null, 2));
    } catch (err) {
      emit({
        kind: "error",
        code: "cursor_persist_failed",
        message: `Failed to persist bridge cursor: ${String(err)}`,
        retryable: true,
        ts_ms: nowMs(),
      });
      throw err;
    }
  }

  function updateStatusBanner(ctx: ExtensionContext, extra?: string): void {
    const label = [
      state.config.project_slug,
      state.config.requirement_slug,
      state.config.stage_id ?? state.config.stage_run_id,
    ]
      .filter(Boolean)
      .join("/");
    let mode = extra ?? "AUTO";
    const displayMode = state.takeoverActive
      ? "PAUSED FOR HUMAN TAKEOVER (run /factory-resume to hand back)"
      : state.budgetExhausted
        ? "PAUSED: BUDGET CAP REACHED"
        : state.stageCompleted
          ? (state.completedStatusText ?? `COMPLETED (${state.completedVerdict ?? "done"})`)
          : mode;
    ctx.ui.setStatus("factory-bridge", `Factory [${label}] ${displayMode}`);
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
    if (state.cursorCorrupt) {
      return;
    }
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

    const baseOffset = state.inboxOffset;
    const fd = fs.openSync(state.inboxPath, "r");
    let raw: Buffer;
    try {
      const len = stat.size - baseOffset;
      raw = Buffer.alloc(len);
      fs.readSync(fd, raw, 0, len, baseOffset);
    } finally {
      fs.closeSync(fd);
    }

    const records = extractCompleteLfLinesWithOffsets(raw);
    if (records.length === 0) {
      return;
    }

    // P0-1: Execute each command BEFORE advancing & persisting its exact byte offset and seq.
    for (const rec of records) {
      const nextOffset = baseOffset + rec.endOffset;
      const text = rec.line.toString("utf8").trim();
      if (!text) {
        state.inboxOffset = nextOffset;
        persistCursor();
        continue;
      }

      let envelope: InboxEnvelope;
      try {
        envelope = JSON.parse(text) as InboxEnvelope;
      } catch {
        emit({
          kind: "error",
          code: "inbox_malformed_line",
          message: `Skipped malformed inbox JSONL record at offset ${baseOffset}`,
          retryable: false,
          ts_ms: nowMs(),
        });
        state.inboxOffset = nextOffset;
        persistCursor();
        continue;
      }

      if (
        typeof envelope.seq !== "number" ||
        !Number.isInteger(envelope.seq) ||
        envelope.seq <= state.lastProcessedSeq ||
        envelope.seq > MAX_SAFE_JS_INT
      ) {
        state.inboxOffset = nextOffset;
        persistCursor();
        continue;
      }

      try {
        await handleInboxCommand(envelope, ctx);
      } catch (err) {
        emit({
          kind: "error",
          code: "inbox_command_failed",
          message: `Inbox seq=${envelope.seq} (${envelope.type}) failed: ${String(err)}`,
          retryable: true,
          ts_ms: nowMs(),
        });
        // Do NOT advance offset or seq past a failed command; stop batch cleanly.
        return;
      }

      state.lastProcessedSeq = envelope.seq;
      state.inboxOffset = nextOffset;
      persistCursor();
    }
  }

  async function handleInboxCommand(cmd: InboxEnvelope, ctx: ExtensionContext): Promise<void> {
    switch (cmd.type) {
      case "steer": {
        if (!cmd.message) return;
        if (state.stageCompleted || state.budgetExhausted || state.aborted) {
          emit({
            kind: "error",
            code: state.budgetExhausted ? "budget_cap_reached" : "stage_already_completed",
            message: `Ignored automated steer seq=${cmd.seq}: stage is halted`,
            retryable: false,
            ts_ms: nowMs(),
          });
          return;
        }
        if (ctx.isIdle()) {
          pi.sendUserMessage(cmd.message);
        } else {
          pi.sendUserMessage(cmd.message, { deliverAs: "steer" });
        }
        break;
      }
      case "follow_up": {
        if (!cmd.message) return;
        if (state.stageCompleted || state.budgetExhausted || state.aborted) {
          emit({
            kind: "error",
            code: state.budgetExhausted ? "budget_cap_reached" : "stage_already_completed",
            message: `Ignored automated follow_up seq=${cmd.seq}: stage is halted`,
            retryable: false,
            ts_ms: nowMs(),
          });
          return;
        }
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
        const ok = await pi.setModel(found);
        if (!ok) {
          state.pendingModelSwitchKind = null;
          state.pendingModelSwitchReason = null;
          emit({
            kind: "error",
            code: "model_switch_rejected",
            message: `Provider rejected manual model switch to ${cmd.provider}/${cmd.model_id}`,
            retryable: false,
            ts_ms: nowMs(),
          });
        }
        break;
      }
      case "abort": {
        // `close_run` distinguishes PERMANENT Run closure from a transient turn cancellation:
        // only closure latches durably (survives restarts and replays); a turn abort must leave
        // later steering/follow-up commands fully functional.
        if (cmd.close_run === true && !state.aborted) {
          state.aborted = true;
          persistCursor();
        }
        ctx.abort();
        break;
      }
      case "resume_takeover": {
        // Always emit `human_takeover_released` on explicit `resume_takeover` (even if takeover
        // was initiated coordinator-side via Web raw key/PTY input before Pi emitted `input`!).
        state.takeoverActive = false;
        persistCursor();
        emit({
          kind: "human_takeover_released",
          note: cmd.note ?? null,
          ts_ms: nowMs(),
        });
        updateStatusBanner(ctx, "AUTO");
        if (
          cmd.note &&
          cmd.note.trim() &&
          !state.aborted &&
          !state.stageCompleted &&
          !state.budgetExhausted
        ) {
          const noteMsg = `Human handed control back with note: ${cmd.note.trim()}`;
          if (ctx.isIdle()) {
            pi.sendUserMessage(noteMsg);
          } else {
            pi.sendUserMessage(noteMsg, { deliverAs: "followUp" });
          }
        }
        break;
      }
      case "shutdown": {
        // P0-2: Never tear down a live session while Human Takeover Lease is active!
        if (state.takeoverActive) {
          emit({
            kind: "error",
            code: "takeover_active_shutdown_blocked",
            message: "Deferred shutdown command while Human Takeover Lease is active",
            retryable: true,
            ts_ms: nowMs(),
          });
          updateStatusBanner(ctx);
          return;
        }
        ctx.shutdown();
        break;
      }
    }
  }

  // P1-10 & P0: Serialized model failover rechecking Human Takeover Lease after every await.
  async function attemptModelFailover(ctx: ExtensionContext, reasonTag: string): Promise<void> {
    if (
      state.failoverInProgress ||
      state.failoverExhausted ||
      state.takeoverActive ||
      state.stageCompleted ||
      state.budgetExhausted ||
      state.cursorCorrupt
    ) {
      return;
    }
    state.failoverInProgress = true;
    try {
      for (
        let candidateIdx = state.modelIndex + 1;
        candidateIdx < state.config.models.length;
        candidateIdx += 1
      ) {
        if (state.takeoverActive || state.stageCompleted || state.budgetExhausted) {
          return;
        }
        const nextSpec = state.config.models[candidateIdx];
        const found = ctx.modelRegistry.find(nextSpec.provider, nextSpec.id);
        if (!found) {
          continue;
        }
        state.pendingModelSwitchKind = "automatic_failover";
        state.pendingModelSwitchReason = reasonTag;
        let ok = false;
        try {
          ok = await pi.setModel(found);
        } catch {
          ok = false;
        }
        // Recheck takeover lease immediately after awaiting setModel.
        if (state.takeoverActive || state.stageCompleted || state.budgetExhausted) {
          state.pendingModelSwitchKind = null;
          state.pendingModelSwitchReason = null;
          return;
        }
        if (ok) {
          state.modelIndex = candidateIdx;
          state.transientErrors = 0;
          pi.setThinkingLevel(nextSpec.thinking);
          persistCursor();
          return;
        }
        state.pendingModelSwitchKind = null;
        state.pendingModelSwitchReason = null;
      }

      if (state.takeoverActive || state.stageCompleted || state.budgetExhausted) {
        return;
      }
      state.failoverExhausted = true;
      persistCursor();
      emit({
        kind: "error",
        code: "model_fallback_exhausted",
        message: `All ${state.config.models.length} Persona models failed (${reasonTag})`,
        retryable: false,
        ts_ms: nowMs(),
      });
      ctx.abort();
    } finally {
      state.failoverInProgress = false;
    }
  }

  function recordTransientFailure(ctx: ExtensionContext, reasonTag: string): void {
    if (state.takeoverActive || state.stageCompleted || state.budgetExhausted || state.failoverExhausted) {
      return;
    }
    state.transientErrors += 1;
    const threshold = Math.max(1, state.config.max_transient_errors_before_failover);
    if (state.transientErrors >= threshold) {
      void attemptModelFailover(ctx, reasonTag);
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

    if (state.cursorCorrupt) {
      emit({
        kind: "error",
        code: "cursor_corrupt_fail_closed",
        message: `Persisted bridge cursor could not be loaded (${state.cursorLoadError}); failing closed under Human Takeover Lease.`,
        retryable: false,
        ts_ms: nowMs(),
      });
      updateStatusBanner(ctx, "FAIL-CLOSED: CORRUPT CURSOR");
      return;
    }

    // Reconcile any persisted pending completion verdict without duplicating already-published events.
    if (state.pendingCompletion && !state.stageCompleted) {
      const pending = state.pendingCompletion;
      if (!eventsFileHasStageCompleted(state.eventsPath)) {
        emit({
          kind: "stage_completed",
          verdict: pending.verdict,
          ...(pending.transition ? { transition: pending.transition } : {}),
          summary: pending.summary,
          ts_ms: pending.ts_ms,
        });
      }
      state.stageCompleted = true;
      state.completedVerdict = pending.verdict;
      state.pendingCompletion = null;
      persistCursor();
    }

    updateStatusBanner(ctx);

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

    // P0-1: Send initial prompt BEFORE persisting initialPromptSent = true.
    if (
      !state.initialPromptSent &&
      !state.aborted &&
      !state.takeoverActive &&
      !state.stageCompleted &&
      !state.budgetExhausted &&
      fs.existsSync(state.promptPath)
    ) {
      const initialPrompt = fs.readFileSync(state.promptPath, "utf8").trim();
      if (initialPrompt) {
        pi.sendUserMessage(initialPrompt);
        state.initialPromptSent = true;
        persistCursor();
      }
    }
  });

  pi.on("agent_start", async () => {
    state.turnHadHttpTransientError = false;
    emit({ kind: "agent_started", ts_ms: nowMs() });
  });

  pi.on("turn_start", async () => {
    state.turnHadHttpTransientError = false;
  });

  pi.on("input", async (event, ctx) => {
    if (event.source === "interactive" && !state.takeoverActive) {
      state.takeoverActive = true;
      persistCursor();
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
      summary:
        typeof e.args === "object" && e.args !== null
          ? JSON.stringify(e.args).slice(0, 180)
          : "",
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
    const status = (event as { status?: number }).status;
    if (typeof status !== "number") {
      return;
    }
    if (status === 429 || status >= 500) {
      state.turnHadHttpTransientError = true;
      recordTransientFailure(ctx, `provider_http_${status}`);
    } else if (status >= 200 && status < 300) {
      state.transientErrors = 0;
    }
  });

  pi.on("turn_end", async (event, ctx) => {
    const e = event as {
      turnIndex?: number;
      outcome?: string;
      message?: {
        stopReason?: string;
        errorMessage?: string;
        usage?: {
          input?: number;
          output?: number;
          cacheRead?: number;
          cost?: { total?: number };
        };
      };
    };
    const isErrorTurn = e.outcome === "error" || e.message?.stopReason === "error";
    const isAbortedTurn = e.outcome === "aborted" || e.message?.stopReason === "aborted";
    const usage = e.message?.usage;
    const inputTokens = usage?.input ?? 0;
    const outputTokens = usage?.output ?? 0;
    const cacheReadTokens = usage?.cacheRead ?? 0;
    const reportedCost: number | null =
      typeof usage?.cost?.total === "number" ? usage.cost.total : null;
    const hasPositiveReportedCost = reportedCost !== null && reportedCost > 0;

    // Phase D1 #29: Skip emitting synthetic trailing 0-token aborted turn after `factory_complete_stage`
    // has already completed cleanly (never dropping non-aborted turns or turns with positive cost!).
    const hasBillableUsage =
      usage !== undefined && (inputTokens > 0 || outputTokens > 0 || cacheReadTokens > 0);
    if (
      state.stageCompleted &&
      isAbortedTurn &&
      !hasBillableUsage &&
      !hasPositiveReportedCost &&
      !isErrorTurn
    ) {
      return;
    }

    let turnCost: number | null = reportedCost;

    // P1-9 & Phase D1 #26: Apply fallback pricing whenever billable usage is present and the
    // provider either omitted `cost.total` OR reported `0` (common on AI gateways!).
    if (
      (turnCost === null || (turnCost <= 0 && hasBillableUsage)) &&
      (hasBillableUsage || !isErrorTurn)
    ) {
      const rate = resolveFallbackRate(state.config.fallback_rates, state.lastModelQualified);
      if (rate && usage !== undefined) {
        turnCost =
          (inputTokens / 1_000_000) * rate.input_per_million +
          (outputTokens / 1_000_000) * rate.output_per_million +
          (cacheReadTokens / 1_000_000) * (rate.cache_read_per_million ?? 0);
      } else if (reportedCost === null && state.config.stage_budget_cap_usd !== null) {
        state.budgetExhausted = true;
        persistCursor();
        emit({
          kind: "turn_ended",
          turn_index: e.turnIndex ?? 0,
          model: state.lastModelQualified,
          input_tokens: inputTokens,
          output_tokens: outputTokens,
          cache_read_tokens: cacheReadTokens,
          cost_usd: null,
          ts_ms: nowMs(),
        });
        emit({
          kind: "error",
          code: "budget_accounting_unavailable",
          message: `Budget cap is set (${state.config.stage_budget_cap_usd.toFixed(2)} USD) but turn omitted usage/cost and no fallback rate could be computed for ${state.lastModelQualified}`,
          retryable: false,
          ts_ms: nowMs(),
        });
        updateStatusBanner(ctx);
        state.turnHadHttpTransientError = false;
        ctx.abort();
        return;
      }
    }

    if (turnCost !== null) {
      state.cumulativeCostUsd += turnCost;
      persistCursor();
    }

    emit({
      kind: "turn_ended",
      turn_index: e.turnIndex ?? 0,
      model: state.lastModelQualified,
      input_tokens: inputTokens,
      output_tokens: outputTokens,
      cache_read_tokens: cacheReadTokens,
      cost_usd: turnCost,
      ts_ms: nowMs(),
    });

    // P1-10: Network/timeout errors ONLY when after_provider_response did NOT already count this turn.
    const errMsg = e.message?.errorMessage ?? "";
    const alreadyCountedHttp = state.turnHadHttpTransientError;
    state.turnHadHttpTransientError = false;
    if (isErrorTurn && !alreadyCountedHttp && errMsg && looksLikeTransientNetworkError(errMsg)) {
      recordTransientFailure(ctx, "provider_network_error");
    }

    if (
      state.config.stage_budget_cap_usd !== null &&
      state.cumulativeCostUsd >= state.config.stage_budget_cap_usd &&
      !state.budgetExhausted
    ) {
      state.budgetExhausted = true;
      persistCursor();
      emit({
        kind: "error",
        code: "budget_cap_reached",
        message: `Stage spend ${state.cumulativeCostUsd.toFixed(4)} USD reached budget cap ${state.config.stage_budget_cap_usd.toFixed(2)} USD`,
        retryable: false,
        ts_ms: nowMs(),
      });
      updateStatusBanner(ctx);
      ctx.abort();
    }
  });

  pi.on("agent_settled", async (event, ctx) => {
    const aborted = Boolean((event as { aborted?: boolean }).aborted);
    emit({ kind: "agent_settled", aborted, ts_ms: nowMs() });

    // 1-Strike Silent-Settlement Guard (suppressed under takeover, completion, budget cap, or exhausted failover)
    if (
      !aborted &&
      !state.aborted &&
      !state.takeoverActive &&
      !state.stageCompleted &&
      !state.budgetExhausted &&
      !state.failoverExhausted
    ) {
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
    description:
      "Release Human Takeover Lease and hand stage control back to aifragments-factory",
    handler: async (args, ctx) => {
      if (state.cursorCorrupt) {
        ctx.ui.notify(
          "Cannot release takeover while bridge-cursor.json is corrupt; repair and reload first.",
          "error"
        );
        return;
      }
      const note = typeof args === "string" && args.trim().length > 0 ? args.trim() : null;
      state.takeoverActive = false;
      persistCursor();
      emit({
        kind: "human_takeover_released",
        note,
        ts_ms: nowMs(),
      });
      updateStatusBanner(ctx);
      ctx.ui.notify("Handed control back to aifragments-factory.", "info");
    },
  });

  // ---- Factory-Native LLM Tools (plain JSON Schema; zero external runtime deps) ----

  const AskOptionSchema = {
    type: "object",
    properties: {
      label: { type: "string" },
      description: { type: "string" },
      recommended: { type: "boolean" },
      tradeoffs: { type: "array", items: { type: "string" } },
    },
    required: ["label"],
  };

  const AskQuestionSchema = {
    type: "object",
    properties: {
      id: { type: "string" },
      question: { type: "string" },
      context: { type: "string" },
      multi_select: { type: "boolean" },
      options: { type: "array", items: AskOptionSchema },
    },
    required: ["id", "question", "options"],
  };

  pi.registerTool({
    name: "factory_ask",
    label: "Factory Ask",
    description:
      "Ask the human operator 1-4 structured decision questions (2-4 options each) via the Factory Web/TUI gate.",
    parameters: {
      type: "object",
      properties: {
        questions: { type: "array", items: AskQuestionSchema, minItems: 1, maxItems: 4 },
      },
      required: ["questions"],
    } as never,
    async execute(_callId, rawParams, signal, _onUpdate, ctx) {
      const params = rawParams as { questions: AskQuestionInput[] };
      if (params.questions.length < 1 || params.questions.length > 4) {
        throw new Error(`factory_ask requires 1-4 questions (got ${params.questions.length})`);
      }
      for (const q of params.questions) {
        validateAskQuestion(q, true);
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
    parameters: {
      type: "object",
      properties: {
        title: { type: "string" },
        goal: { type: "string" },
        tray: {
          type: "object",
          properties: {
            running_summary: { type: "string" },
            key_context: { type: "array", items: { type: "string" } },
            open_questions: { type: "array", items: { type: "string" } },
          },
        },
        chunks: {
          type: "array",
          minItems: 1,
          maxItems: 10,
          items: {
            type: "object",
            properties: {
              title: { type: "string" },
              main_point: { type: "string" },
              purpose: { type: "string" },
              key_points: { type: "array", items: { type: "string" } },
              details: { type: "string" },
              remember: { type: "array", items: { type: "string" } },
              questions: { type: "array", items: AskQuestionSchema },
            },
            required: ["title", "main_point"],
          },
        },
        summary_questions: { type: "array", items: AskQuestionSchema },
      },
      required: ["title", "goal", "chunks"],
    } as never,
    async execute(_callId, rawParams, signal, _onUpdate, ctx) {
      const params = rawParams as {
        title: string;
        goal: string;
        tray?: Record<string, unknown>;
        chunks: Array<{ title: string; main_point: string; questions?: AskQuestionInput[] }>;
        summary_questions?: AskQuestionInput[];
      };
      if (!params.title.trim() || !params.goal.trim()) {
        throw new Error("factory_brief requires non-empty title and goal");
      }
      if (params.chunks.length < 1 || params.chunks.length > 10) {
        throw new Error(`factory_brief requires 1-10 chunks (got ${params.chunks.length})`);
      }
      for (const chunk of params.chunks) {
        for (const q of chunk.questions ?? []) {
          validateAskQuestion(q, false);
        }
      }
      for (const q of params.summary_questions ?? []) {
        validateAskQuestion(q, false);
      }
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
    parameters: {
      type: "object",
      properties: {
        topic: { type: "string" },
        round: { type: "integer", minimum: 1 },
        question: AskQuestionSchema,
        prior_decisions: {
          type: "array",
          items: {
            type: "object",
            properties: {
              round: { type: "integer", minimum: 1 },
              question: { type: "string" },
              selected: { type: "string" },
            },
            required: ["round", "question", "selected"],
          },
        },
      },
      required: ["topic", "round", "question"],
    } as never,
    async execute(_callId, rawParams, signal, _onUpdate, ctx) {
      const params = rawParams as {
        topic: string;
        round: number;
        question: AskQuestionInput;
        prior_decisions?: Array<{ round: number; question: string; selected: string }>;
      };
      if (!params.topic.trim() || params.round < 1) {
        throw new Error("factory_grill requires a non-empty topic and round >= 1");
      }
      validateAskQuestion(params.question, true);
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

const MAX_PLAN_YAML_BYTES = 256 * 1024;

function stripYamlScalarQuotes(v: string): string {
  const t = v.trim();
  if ((t.startsWith('"') && t.endsWith('"')) || (t.startsWith("'") && t.endsWith("'"))) {
    return t.slice(1, -1).trim();
  }
  return t;
}

function parseFlowStringList(raw: string): string[] | null {
  const t = raw.trim();
  if (!t.startsWith("[") || !t.endsWith("]")) return null;
  const inner = t.slice(1, -1).trim();
  if (!inner) return [];
  return inner
    .split(",")
    .map((item) => stripYamlScalarQuotes(item))
    .filter((s) => s.length > 0);
}

function validateParsedPlanObject(obj: unknown): string | null {
  if (!obj || typeof obj !== "object" || Array.isArray(obj)) {
    return "plan.yaml root must be a YAML mapping";
  }
  const rec = obj as Record<string, unknown>;
  const errs: string[] = [];
  if (typeof rec.plan_version !== "number" || !Number.isInteger(rec.plan_version) || rec.plan_version < 1) {
    errs.push("top-level `plan_version` must be an integer >= 1");
  }
  if (typeof rec.summary !== "string" || rec.summary.trim().length === 0) {
    errs.push("top-level `summary` must be a non-empty string");
  }
  if (!Array.isArray(rec.changes) || rec.changes.length === 0) {
    errs.push("top-level `changes` must be a non-empty list");
  } else {
    rec.changes.forEach((entry, idx) => {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        errs.push(`changes[${idx}] must be a mapping`);
        return;
      }
      const ch = entry as Record<string, unknown>;
      if (typeof ch.id !== "string" || ch.id.trim().length === 0) {
        errs.push(`changes[${idx}].id must be a non-empty string`);
      }
      if (typeof ch.title !== "string" || ch.title.trim().length === 0) {
        errs.push(`changes[${idx}].title must be a non-empty string`);
      }
      if (
        !Array.isArray(ch.target_repos) ||
        ch.target_repos.length === 0 ||
        !ch.target_repos.every((r) => typeof r === "string" && r.trim().length > 0)
      ) {
        errs.push(`changes[${idx}].target_repos must be a non-empty list of repo slugs`);
      }
    });
  }
  return errs.length > 0 ? formatPlanSchemaError(errs) : null;
}

function formatPlanSchemaError(errors: string[]): string {
  return (
    `Invalid plan.yaml schema: ${errors.join("; ")}.\n` +
    `Required structure:\n` +
    `plan_version: 1\n` +
    `summary: "Concise plan summary"\n` +
    `changes:\n` +
    `  - id: change-1\n` +
    `    title: "Change title"\n` +
    `    target_repos: ["<repo-slug>"]\n` +
    `    depends_on: []\n` +
    `    acceptance_criteria:\n` +
    `      - "Concrete criterion"`
  );
}

/**
 * Per-Change structural validator for `plan.yaml` artifacts (PR 0 P1 #13).
 * Supports JSON/flow-style YAML and standard block-style YAML (regardless of key ordering such as
 * `- title:` before `id:`), validates EVERY Change entry individually, and rejects empty
 * `target_repos: []` or missing required fields so the agent self-corrects in-turn.
 */
function validatePlanYamlStructure(raw: string): string | null {
  if (Buffer.byteLength(raw, "utf8") > MAX_PLAN_YAML_BYTES) {
    return `plan.yaml exceeds maximum allowed size (${MAX_PLAN_YAML_BYTES} bytes)`;
  }
  const trimmed = raw.trim();
  if (!trimmed) {
    return "plan.yaml is empty";
  }
  // 1. JSON OR unquoted flow-style YAML root object (`{ plan_version: 1, ... }`)
  if (trimmed.startsWith("{")) {
    try {
      return validateParsedPlanObject(JSON.parse(trimmed));
    } catch {
      const flowRoot = parseYamlFlowValue(trimmed, 0);
      if (!flowRoot || trimmed.slice(flowRoot.next).trim().length > 0) {
        return formatPlanSchemaError(["flow-style root YAML mapping could not be parsed completely"]);
      }
      return validateParsedPlanObject(flowRoot.value);
    }
  }

  const lines = raw.replace(/\r\n/g, "\n").split("\n");
  const errors: string[] = [];

  // Parse top-level `plan_version`, `summary`, and locate `changes:` block.
  let planVersion: number | null = null;
  let hasSummary = false;
  let summaryNonEmpty = false;
  let changesLineIdx = -1;
  let changesInlineValue = "";

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (/^\s*(#.*)?$/.test(line) || line === "---" || line === "...") continue;
    // Only inspect top-level (0-indent) keys
    if (/^\s/.test(line)) continue;
    const m = line.match(/^([A-Za-z0-9_-]+)\s*:\s*(.*)$/);
    if (!m) continue;
    const key = m[1];
    const val = m[2].replace(/\s+#.*$/, "").trim();
    if (key === "plan_version") {
      if (/^\d+$/.test(val)) {
        planVersion = Number.parseInt(val, 10);
      } else {
        planVersion = 0;
      }
    } else if (key === "summary") {
      hasSummary = true;
      if (val.startsWith("|") || val.startsWith(">")) {
        for (let k = i + 1; k < lines.length; k++) {
          const next = lines[k];
          if (/^\s*$/.test(next)) continue;
          if (!/^\s+/.test(next)) break;
          if (next.trim().length > 0) {
            summaryNonEmpty = true;
            break;
          }
        }
      } else if (stripYamlScalarQuotes(val).length > 0) {
        summaryNonEmpty = true;
      }
    } else if (key === "changes") {
      changesLineIdx = i;
      changesInlineValue = val;
    }
  }

  if (planVersion === null || planVersion < 1) {
    errors.push("top-level `plan_version` must be an integer >= 1");
  }
  if (!hasSummary || !summaryNonEmpty) {
    errors.push("top-level `summary` must be a non-empty string");
  }
function parseYamlFlowValue(src: string, start: number): { value: unknown; next: number } | null {
  let i = start;
  const skipWs = () => {
    while (i < src.length && /\s/.test(src[i])) i++;
  };
  skipWs();
  if (i >= src.length) return null;
  const ch = src[i];
  if (ch === "[") {
    i++;
    const arr: unknown[] = [];
    skipWs();
    if (src[i] === "]") return { value: arr, next: i + 1 };
    while (i < src.length) {
      const item = parseYamlFlowValue(src, i);
      if (!item) return null;
      arr.push(item.value);
      i = item.next;
      skipWs();
      if (src[i] === ",") {
        i++;
        skipWs();
        if (src[i] === "]") return { value: arr, next: i + 1 };
      } else if (src[i] === "]") {
        return { value: arr, next: i + 1 };
      } else {
        return null;
      }
    }
    return null;
  }
  if (ch === "{") {
    i++;
    const obj: Record<string, unknown> = {};
    skipWs();
    if (src[i] === "}") return { value: obj, next: i + 1 };
    while (i < src.length) {
      skipWs();
      const keyRes = parseYamlFlowValue(src, i);
      if (!keyRes || typeof keyRes.value !== "string") return null;
      i = keyRes.next;
      skipWs();
      if (src[i] !== ":") return null;
      i++;
      const valRes = parseYamlFlowValue(src, i);
      if (!valRes) return null;
      obj[keyRes.value] = valRes.value;
      i = valRes.next;
      skipWs();
      if (src[i] === ",") {
        i++;
        skipWs();
        if (src[i] === "}") return { value: obj, next: i + 1 };
      } else if (src[i] === "}") {
        return { value: obj, next: i + 1 };
      } else {
        return null;
      }
    }
    return null;
  }
  if (ch === '"' || ch === "'") {
    const quote = ch;
    i++;
    let out = "";
    while (i < src.length) {
      if (quote === '"' && src[i] === "\\" && i + 1 < src.length) {
        out += src[i + 1];
        i += 2;
        continue;
      }
      if (src[i] === quote) {
        return { value: out, next: i + 1 };
      }
      out += src[i++];
    }
    return null;
  }
  // Unquoted scalar up to flow delimiter `,`, `]`, `}`, or `:`
  let raw = "";
  while (i < src.length && ![",", "]", "}", ":"].includes(src[i])) {
    raw += src[i++];
  }
  const t = raw.trim();
  if (!t) return null;
  if (/^-?\d+$/.test(t)) return { value: Number.parseInt(t, 10), next: i };
  if (t === "true") return { value: true, next: i };
  if (t === "false") return { value: false, next: i };
  if (t === "null" || t === "~") return { value: null, next: i };
  return { value: t, next: i };
}

  if (changesLineIdx === -1) {
    errors.push("top-level `changes:` list is required");
    return formatPlanSchemaError(errors);
  }

  // Handle inline flow `changes: [...]` (supporting both strict JSON and unquoted YAML flow syntax!)
  if (changesInlineValue.startsWith("[")) {
    const parsedFlow = parseYamlFlowValue(changesInlineValue, 0);
    if (!parsedFlow || !Array.isArray(parsedFlow.value)) {
      errors.push("top-level `changes` flow list could not be parsed");
      return formatPlanSchemaError(errors);
    }
    return validateParsedPlanObject({
      plan_version: planVersion ?? 0,
      summary: summaryNonEmpty ? "ok" : "",
      changes: parsedFlow.value,
    });
  }

  // Split block `changes:` into individual Change item line slices based on the first `- ` indent
  // (supporting both indented `  - id:` and indentless `- id:` YAML sequences!).
  const changeBlocks: string[][] = [];
  let itemIndent: number | null = null;
  let currentBlock: string[] | null = null;

  for (let i = changesLineIdx + 1; i < lines.length; i++) {
    const line = lines[i];
    if (/^\s*(#.*)?$/.test(line)) continue;
    if (!/^\s/.test(line) && !line.startsWith("-")) {
      // Next top-level key ends `changes:`
      break;
    }
    const dashMatch = line.match(/^(\s*)-\s*(.*)$/);
    if (dashMatch) {
      const indent = dashMatch[1].length;
      if (itemIndent === null) {
        itemIndent = indent;
      }
      if (indent === itemIndent) {
        if (currentBlock) changeBlocks.push(currentBlock);
        currentBlock = [line];
        continue;
      }
    }
    if (currentBlock) {
      currentBlock.push(line);
    }
  }
  if (currentBlock) changeBlocks.push(currentBlock);

  if (changeBlocks.length === 0) {
    errors.push("top-level `changes` must declare at least one Change entry");
    return formatPlanSchemaError(errors);
  }

  // Validate EVERY individual Change block strictly at its direct-property indentation (so nested
  // sub-object fields NEVER masquerade as Change `id`/`title`/`target_repos`!).
  changeBlocks.forEach((block, idx) => {
    const firstDash = block[0].match(/^(\s*)-\s*(.*)$/);
    // Handle flow-mapping Change entry `- {id: c1, title: T, target_repos: [r]}`
    if (firstDash && firstDash[2].trim().startsWith("{")) {
      const flowRes = parseYamlFlowValue(firstDash[2].trim(), 0);
      const subErr = validateParsedPlanObject({
        plan_version: 1,
        summary: "ok",
        changes: flowRes ? [flowRes.value] : [],
      });
      if (subErr) {
        errors.push(`changes[${idx}] invalid flow mapping`);
      }
      return;
    }

    let hasId = false;
    let hasTitle = false;
    let targetRepos: string[] | null = null;
    let entryPropIndent: number | null = null;

    for (let li = 0; li < block.length; li++) {
      let line = block[li];
      if (li === 0) {
        const dm = line.match(/^(\s*-\s+)(.*)$/);
        if (dm && dm[2].trim().length > 0) {
          line = `${" ".repeat(dm[1].length)}${dm[2]}`;
        } else {
          continue;
        }
      }
      const keyMatch = line.match(/^(\s+)([A-Za-z0-9_-]+)\s*:\s*(.*)$/);
      if (!keyMatch) continue;
      const keyIndent = keyMatch[1].length;
      if (entryPropIndent === null) {
        entryPropIndent = keyIndent;
      }
      // Strictly match ONLY direct properties of THIS Change mapping (ignore deeper nested objects!)
      if (keyIndent !== entryPropIndent) continue;
      const k = keyMatch[2];
      const v = keyMatch[3].replace(/\s+#.*$/, "").trim();
      if (k === "id" && stripYamlScalarQuotes(v).length > 0) {
        hasId = true;
      } else if (k === "title") {
        if (v.startsWith("|") || v.startsWith(">") || stripYamlScalarQuotes(v).length > 0) {
          hasTitle = true;
        }
      } else if (k === "target_repos") {
        const flow = parseFlowStringList(v);
        if (flow !== null) {
          targetRepos = flow;
        } else {
          const collected: string[] = [];
          for (let j = li + 1; j < block.length; j++) {
            const sub = block[j];
            if (/^\s*(#.*)?$/.test(sub)) continue;
            const subIndent = sub.match(/^(\s*)/)?.[1].length ?? 0;
            const itemMatch = sub.match(/^(\s*)-\s+(.+)$/);
            // Support both indented (`    - repo`) AND indentless (`  - repo`) sequences under `target_repos:`!
            if (itemMatch && subIndent >= keyIndent) {
              const cleaned = stripYamlScalarQuotes(itemMatch[2].replace(/\s+#.*$/, ""));
              if (cleaned.length > 0) collected.push(cleaned);
            } else if (subIndent <= keyIndent) {
              break;
            }
          }
          targetRepos = collected;
        }
      }
    }

    if (!hasId) errors.push(`changes[${idx}].id is required`);
    if (!hasTitle) errors.push(`changes[${idx}].title is required`);
    if (!targetRepos || targetRepos.length === 0) {
      errors.push(`changes[${idx}].target_repos must be a non-empty list of repo slugs`);
    }
  });

  return errors.length > 0 ? formatPlanSchemaError(errors) : null;
}

const MAX_JSON_ARTIFACT_BYTES = 256 * 1024;
const ARCH_CHECK_VERDICTS = new Set(["pass", "warn", "fail"]);
const ARCH_SEVERITIES = new Set(["hard_blocker", "advisory"]);
const ARCH_ORIGINS = new Set(["declared_rule", "llm_inferred"]);
const DURABLE_MEMORY_LAYERS = new Set([
  "global",
  "project",
  "repository",
  "repo",
  "workflow_type",
  "persona",
]);

function validateArchCheckJsonStructure(raw: string): string | null {
  if (Buffer.byteLength(raw, "utf8") > MAX_JSON_ARTIFACT_BYTES) {
    return `arch-check.json exceeds maximum allowed size (${MAX_JSON_ARTIFACT_BYTES} bytes)`;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    return `arch-check.json is not valid JSON: ${String(err)}`;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return `arch-check.json must be a JSON object: {"verdict": "pass"|"warn"|"fail", "violations": [...]}`;
  }
  const obj = parsed as Record<string, unknown>;
  const errors: string[] = [];
  if (typeof obj.verdict !== "string" || !ARCH_CHECK_VERDICTS.has(obj.verdict)) {
    const hint =
      typeof obj.status === "string" ? ` (found "status": ${JSON.stringify(obj.status)} — use "verdict" instead)` : "";
    errors.push(`missing or invalid "verdict" (expected "pass", "warn", or "fail")${hint}`);
  }
  if (!Array.isArray(obj.violations)) {
    errors.push(`missing or invalid "violations" (expected JSON array, e.g. [])`);
  } else {
    obj.violations.forEach((entry, idx) => {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        errors.push(`violations[${idx}] must be a JSON object`);
        return;
      }
      const v = entry as Record<string, unknown>;
      if (typeof v.severity !== "string" || !ARCH_SEVERITIES.has(v.severity)) {
        errors.push(`violations[${idx}].severity must be "hard_blocker" or "advisory"`);
      }
      if (typeof v.origin !== "string" || !ARCH_ORIGINS.has(v.origin)) {
        errors.push(`violations[${idx}].origin must be "declared_rule" or "llm_inferred"`);
      }
      for (const field of ["rule_ref", "repo", "file", "summary", "suggested_fix"]) {
        if (typeof v[field] !== "string") {
          errors.push(`violations[${idx}].${field} must be a string`);
        }
      }
    });
  }
  if (errors.length === 0) return null;
  return (
    `Invalid arch-check.json schema: ${errors.join("; ")}. ` +
    `Expected exact ArchCheckReport JSON: {"verdict":"pass","violations":[]} ` +
    `(each violation requires string fields severity, origin, rule_ref, repo, file, summary, suggested_fix).`
  );
}

function validatePrResultJsonStructure(raw: string): string | null {
  if (Buffer.byteLength(raw, "utf8") > MAX_JSON_ARTIFACT_BYTES) {
    return `pr-result.json exceeds maximum allowed size (${MAX_JSON_ARTIFACT_BYTES} bytes)`;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    return `pr-result.json is not valid JSON: ${String(err)}`;
  }
  let entries: unknown[];
  if (Array.isArray(parsed)) {
    entries = parsed;
  } else if (
    parsed &&
    typeof parsed === "object" &&
    Array.isArray((parsed as Record<string, unknown>).prs)
  ) {
    entries = (parsed as Record<string, unknown>).prs as unknown[];
  } else {
    return `pr-result.json must be a JSON array (or {"prs": [...]}) of PR entries`;
  }
  const errors: string[] = [];
  entries.forEach((entry, idx) => {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      errors.push(`entries[${idx}] must be a JSON object`);
      return;
    }
    const e = entry as Record<string, unknown>;
    for (const field of ["repo_id", "branch", "base_branch", "head_sha"]) {
      if (typeof e[field] !== "string" || (e[field] as string).trim().length === 0) {
        errors.push(`entries[${idx}].${field} must be a non-empty string`);
      }
    }
    if (
      typeof e.pr_number !== "number" ||
      !Number.isInteger(e.pr_number) ||
      e.pr_number < 0 ||
      e.pr_number > 0xffffffff
    ) {
      errors.push(`entries[${idx}].pr_number must be an unsigned 32-bit integer`);
    }
    if (e.pr_url !== undefined && e.pr_url !== null && typeof e.pr_url !== "string") {
      errors.push(`entries[${idx}].pr_url must be a string or null when provided`);
    }
    if (
      e.parent_change_id !== undefined &&
      e.parent_change_id !== null &&
      typeof e.parent_change_id !== "string"
    ) {
      errors.push(`entries[${idx}].parent_change_id must be a string or null when provided`);
    }
    if (
      e.branch_point_sha !== undefined &&
      e.branch_point_sha !== null &&
      typeof e.branch_point_sha !== "string"
    ) {
      errors.push(`entries[${idx}].branch_point_sha must be a string or null when provided`);
    }
    if (
      e.merge_order !== undefined &&
      (typeof e.merge_order !== "number" ||
        !Number.isInteger(e.merge_order) ||
        e.merge_order < 0 ||
        e.merge_order > 0xffffffff)
    ) {
      errors.push(`entries[${idx}].merge_order must be an unsigned 32-bit integer when provided`);
    }
  });
  if (errors.length === 0) return null;
  return (
    `Invalid pr-result.json schema: ${errors.join("; ")}. ` +
    `Expected JSON array (or {"prs":[...]}) with required fields: repo_id, branch, base_branch, pr_number, head_sha (and optional pr_url).`
  );
}

function validateMemoryProposalsJsonStructure(raw: string): string | null {
  if (Buffer.byteLength(raw, "utf8") > MAX_JSON_ARTIFACT_BYTES) {
    return `memory-proposals.json exceeds maximum allowed size (${MAX_JSON_ARTIFACT_BYTES} bytes)`;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    return `memory-proposals.json is not valid JSON: ${String(err)}`;
  }
  if (!Array.isArray(parsed)) {
    return `memory-proposals.json must be a JSON array (use [] when no durable memory updates are needed)`;
  }
  const errors: string[] = [];
  parsed.forEach((entry, idx) => {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      errors.push(`proposals[${idx}] must be a JSON object`);
      return;
    }
    const p = entry as Record<string, unknown>;
    if (typeof p.target_layer !== "string" || !DURABLE_MEMORY_LAYERS.has(p.target_layer)) {
      errors.push(
        `proposals[${idx}].target_layer must be one of global|project|repository|workflow_type|persona`
      );
    }
    if (typeof p.scope_id !== "string") {
      errors.push(`proposals[${idx}].scope_id must be a string`);
    }
    if (typeof p.rationale !== "string") {
      errors.push(`proposals[${idx}].rationale must be a string`);
    }
    for (const field of ["target_path", "diff_markdown"]) {
      if (typeof p[field] !== "string" || (p[field] as string).trim().length === 0) {
        errors.push(`proposals[${idx}].${field} must be a non-empty string`);
      }
    }
  });
  if (errors.length === 0) return null;
  return (
    `Invalid memory-proposals.json schema: ${errors.join("; ")}. ` +
    `Expected JSON array of {target_layer, scope_id, target_path, rationale, diff_markdown}.`
  );
}

const VALIDATED_STAGE_ARTIFACTS: ReadonlyArray<{
  filename: string;
  maxBytes: number;
  validate: (raw: string) => string | null;
}> = [
  { filename: "plan.yaml", maxBytes: MAX_PLAN_YAML_BYTES, validate: validatePlanYamlStructure },
  {
    filename: "arch-check.json",
    maxBytes: MAX_JSON_ARTIFACT_BYTES,
    validate: validateArchCheckJsonStructure,
  },
  {
    filename: "pr-result.json",
    maxBytes: MAX_JSON_ARTIFACT_BYTES,
    validate: validatePrResultJsonStructure,
  },
  {
    filename: "memory-proposals.json",
    maxBytes: MAX_JSON_ARTIFACT_BYTES,
    validate: validateMemoryProposalsJsonStructure,
  },
];

function validateKnownArtifactByBasename(basename: string, raw: string): string | null {
  const entry = VALIDATED_STAGE_ARTIFACTS.find((a) => a.filename === basename);
  return entry ? entry.validate(raw) : null;
}

function readContainedRegularArtifact(
  artifactsDir: string,
  filename: string,
  maxBytes: number
): { present: boolean; content?: string; error?: string } {
  // Reject symlinked artifacts root BEFORE resolving or opening any file inside it!
  let dirStat: fs.Stats;
  try {
    dirStat = fs.lstatSync(artifactsDir);
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === "ENOENT") {
      return { present: false };
    }
    return { present: true, error: `Failed inspecting artifacts directory: ${String(err)}` };
  }
  if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) {
    return { present: true, error: "stage artifacts directory must be a real non-symlink directory" };
  }

  const targetPath = path.join(artifactsDir, filename);
  let lstat: fs.Stats;
  try {
    lstat = fs.lstatSync(targetPath);
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === "ENOENT") {
      return { present: false };
    }
    return { present: true, error: `Failed inspecting artifacts/${filename}: ${String(err)}` };
  }
  if (lstat.isSymbolicLink() || !lstat.isFile()) {
    return { present: true, error: `artifacts/${filename} must be a regular non-symlink file` };
  }

  const flags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0);
  let fd: number;
  try {
    fd = fs.openSync(targetPath, flags);
  } catch (err) {
    return { present: true, error: `Failed opening artifacts/${filename} safely: ${String(err)}` };
  }
  try {
    const fstat = fs.fstatSync(fd);
    if (!fstat.isFile()) {
      return { present: true, error: `artifacts/${filename} is not a regular file` };
    }
    if (fstat.size > maxBytes) {
      return {
        present: true,
        error: `artifacts/${filename} exceeds maximum size (${maxBytes} bytes)`,
      };
    }
    const buf = Buffer.allocUnsafe(maxBytes + 1);
    let total = 0;
    while (total < buf.length) {
      const n = fs.readSync(fd, buf, total, buf.length - total, total);
      if (n === 0) break;
      total += n;
    }
    if (total > maxBytes) {
      return {
        present: true,
        error: `artifacts/${filename} exceeded maximum size (${maxBytes} bytes) while reading`,
      };
    }
    // Fatal UTF-8 decoding (P2): reject malformed byte sequences instead of silently replacing!
    let content: string;
    try {
      content = new TextDecoder("utf-8", { fatal: true }).decode(buf.subarray(0, total));
    } catch (err) {
      return {
        present: true,
        error: `artifacts/${filename} contains invalid UTF-8 bytes: ${String(err)}`,
      };
    }
    return { present: true, content };
  } catch (err) {
    return { present: true, error: `Failed reading artifacts/${filename}: ${String(err)}` };
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore close error
    }
  }
}

/**
 * Phase D4 #14: Transport-agnostic read-only Worker Context Provider seam.
 *
 * In Phase D4, `BundleContextProvider` serves 100% zero-inbound reads strictly from
 * coordinator-pushed `<stage_dir>/inputs/stage-context.json` and `<stage_dir>/inputs/prior-artifacts/`
 * (M2 SSH safe with zero inbound network calls). In Phase D5 / Track 4, an optional
 * coordinator-initiated outbound `ssh -R` reverse-tunnel provider can implement the exact same
 * interface for live two-way daemon queries without needing a public IP on the operator's laptop.
 */
interface WorkerContextBundle {
  schema_version?: number;
  run?: Record<string, unknown>;
  plan?: Record<string, unknown> | null;
  artifacts?: Array<{
    name: string;
    staged_file: string;
    attempt_id: string;
    stage_id: string;
    attempt_no: number;
    size_bytes: number;
    sha256: string;
  }>;
  feedback?: {
    gate_decisions?: unknown[];
    operator_comments?: unknown[];
    pr_comments?: unknown[];
  };
}

interface WorkerContextProvider {
  getRunContext(): Record<string, unknown> | null;
  getPlan(): Record<string, unknown> | null;
  listArtifacts(): NonNullable<WorkerContextBundle["artifacts"]>;
  readArtifact(
    name: string,
    maxBytes?: number
  ):
    | { ok: true; name: string; content: string; truncated: boolean; bytes_read: number; size_bytes: number }
    | { ok: false; error: string };
  getFeedback(): NonNullable<WorkerContextBundle["feedback"]>;
}

const MAX_STAGE_CONTEXT_BYTES = 128 * 1024;
const DEFAULT_READ_ARTIFACT_BYTES = 32 * 1024;
const MAX_READ_ARTIFACT_BYTES = 128 * 1024;

class BundleContextProvider implements WorkerContextProvider {
  private readonly stageDir: string;
  private readonly inputsDir: string;
  private readonly priorArtifactsDir: string;

  constructor(stageDir: string) {
    this.stageDir = stageDir;
    this.inputsDir = path.join(stageDir, "inputs");
    this.priorArtifactsDir = path.join(this.inputsDir, "prior-artifacts");
  }

  /**
   * Verify that every directory component beneath `stageDir` is a non-symlink real directory
   * physically contained inside canonicalized `stageDir` (Phase D4 P0-2).
   */
  private resolveContainedSubdir(segments: string[]): string | null {
    let realStageRoot: string;
    try {
      realStageRoot = fs.realpathSync(this.stageDir);
    } catch {
      return null;
    }
    let cur = realStageRoot;
    for (const seg of segments) {
      const next = path.join(cur, seg);
      let st: fs.Stats;
      try {
        st = fs.lstatSync(next);
      } catch {
        return null;
      }
      if (st.isSymbolicLink() || !st.isDirectory()) {
        return null;
      }
      let realNext: string;
      try {
        realNext = fs.realpathSync(next);
      } catch {
        return null;
      }
      if (path.dirname(realNext) !== cur || !realNext.startsWith(`${realStageRoot}${path.sep}`)) {
        return null;
      }
      cur = realNext;
    }
    return cur;
  }

  private openBoundedContainedFile(
    realDir: string,
    filename: string,
    maxBytes: number
  ): { ok: true; content: string; truncated: boolean; bytesRead: number; sizeBytes: number } | { ok: false; error: string } {
    const candidate = path.resolve(realDir, filename);
    if (path.dirname(candidate) !== realDir) {
      return { ok: false, error: `Path '${filename}' escapes trusted stage inputs directory.` };
    }
    let fd: number | null = null;
    try {
      const flags =
        fs.constants.O_RDONLY |
        (fs.constants.O_NOFOLLOW ?? 0) |
        (fs.constants.O_NONBLOCK ?? 0);
      fd = fs.openSync(candidate, flags);
      const st = fs.fstatSync(fd);
      if (!st.isFile()) {
        return { ok: false, error: `Refusing non-regular file '${filename}'.` };
      }
      const limit = Math.max(1, Math.min(MAX_READ_ARTIFACT_BYTES, Math.floor(maxBytes)));
      const buf = Buffer.alloc(limit + 1);
      let totalRead = 0;
      while (totalRead < buf.length) {
        const n = fs.readSync(fd, buf, totalRead, buf.length - totalRead, totalRead);
        if (n <= 0) break;
        totalRead += n;
      }
      const truncated = totalRead > limit;
      let validLen = Math.min(totalRead, limit);
      // Trim trailing incomplete multibyte UTF-8 sequence when truncated mid-codepoint!
      if (truncated && validLen > 0) {
        let back = 0;
        while (back < 3 && validLen - back > 0 && (buf[validLen - 1 - back] & 0xc0) === 0x80) {
          back += 1;
        }
        if (validLen - back > 0) {
          const lead = buf[validLen - 1 - back];
          const expected =
            (lead & 0x80) === 0 ? 1 : (lead & 0xe0) === 0xc0 ? 2 : (lead & 0xf0) === 0xe0 ? 3 : 4;
          if (back + 1 < expected) {
            validLen -= back + 1;
          }
        }
      }
      const slice = buf.subarray(0, validLen);
      return {
        ok: true,
        content: slice.toString("utf8"),
        truncated,
        bytesRead: validLen,
        sizeBytes: st.size,
      };
    } catch (err) {
      const code = (err as { code?: string })?.code;
      if (code === "ENOENT") {
        return {
          ok: false,
          error: `Prior artifact '${filename}' not found. Call factory_read_artifact without 'name' to list available artifacts.`,
        };
      }
      if (code === "ELOOP") {
        return { ok: false, error: `Refusing symlinked artifact '${filename}'.` };
      }
      return { ok: false, error: `Failed reading '${filename}': ${String(err)}` };
    } finally {
      if (fd !== null) {
        try {
          fs.closeSync(fd);
        } catch {
          // ignore
        }
      }
    }
  }

  private loadBundle(): WorkerContextBundle | null {
    const realInputs = this.resolveContainedSubdir(["inputs"]);
    if (!realInputs) return null;
    const read = this.openBoundedContainedFile(
      realInputs,
      "stage-context.json",
      MAX_STAGE_CONTEXT_BYTES
    );
    if (!read.ok || read.truncated) return null;
    try {
      const parsed = JSON.parse(read.content) as unknown;
      return typeof parsed === "object" && parsed !== null
        ? (parsed as WorkerContextBundle)
        : null;
    } catch {
      return null;
    }
  }

  getRunContext(): Record<string, unknown> | null {
    return this.loadBundle()?.run ?? null;
  }

  getPlan(): Record<string, unknown> | null {
    return this.loadBundle()?.plan ?? null;
  }

  listArtifacts(): NonNullable<WorkerContextBundle["artifacts"]> {
    return this.loadBundle()?.artifacts ?? [];
  }

  readArtifact(
    rawName: string,
    maxBytes?: number
  ):
    | { ok: true; name: string; content: string; truncated: boolean; bytes_read: number; size_bytes: number }
    | { ok: false; error: string } {
    const trimmed = typeof rawName === "string" ? rawName.trim() : "";
    const cleanName = trimmed.startsWith("artifacts/") ? trimmed.slice("artifacts/".length) : trimmed;
    if (
      !cleanName ||
      cleanName.includes("/") ||
      cleanName.includes("\\") ||
      cleanName.includes("..") ||
      /[\x00-\x1f\x7f]/.test(cleanName)
    ) {
      return {
        ok: false,
        error: "Invalid artifact name: must be a plain filename without path separators or '..'",
      };
    }
    const realPrior = this.resolveContainedSubdir(["inputs", "prior-artifacts"]);
    if (!realPrior) {
      return {
        ok: false,
        error: `Prior artifacts directory is missing or failed stage containment check for '${cleanName}'.`,
      };
    }
    const limit =
      typeof maxBytes === "number" && Number.isFinite(maxBytes) && maxBytes >= 1
        ? Math.min(MAX_READ_ARTIFACT_BYTES, Math.floor(maxBytes))
        : DEFAULT_READ_ARTIFACT_BYTES;
    const read = this.openBoundedContainedFile(realPrior, cleanName, limit);
    if (!read.ok) return read;
    return {
      ok: true,
      name: cleanName,
      content: read.content,
      truncated: read.truncated,
      bytes_read: read.bytesRead,
      size_bytes: read.sizeBytes,
    };
  }

  getFeedback(): NonNullable<WorkerContextBundle["feedback"]> {
    const fb = this.loadBundle()?.feedback;
    return {
      gate_decisions: fb?.gate_decisions ?? [],
      operator_comments: fb?.operator_comments ?? [],
      pr_comments: fb?.pr_comments ?? [],
    };
  }
}

  const contextProvider: WorkerContextProvider = new BundleContextProvider(state.stageDir);

  pi.registerTool({
    name: "factory_get_run_context",
    label: "Factory Get Run Context",
    description:
      "Read-only zero-network tool returning Run/Requirement/Project metadata, pinned workflow_params & delivery_modes, current stage/attempt/review_cycle_count, allowed transitions, and budget cap from the coordinator-staged stage-context bundle.",
    parameters: {
      type: "object",
      properties: {},
    } as never,
    async execute() {
      const ctx = contextProvider.getRunContext();
      if (!ctx) {
        return {
          content: [{ type: "text", text: "No stage-context.json bundle was staged for this attempt." }],
          details: { present: false },
        };
      }
      return {
        content: [{ type: "text", text: JSON.stringify(ctx, null, 2) }],
        details: { present: true },
      };
    },
  });

  pi.registerTool({
    name: "factory_get_plan",
    label: "Factory Get Plan",
    description:
      "Read-only zero-network tool returning the active Plan YAML, Change DAG (depends_on, statuses, current stages, review_cycle_count), and sibling PR numbers/states.",
    parameters: {
      type: "object",
      properties: {},
    } as never,
    async execute() {
      const plan = contextProvider.getPlan();
      if (!plan) {
        return {
          content: [{ type: "text", text: "No active Plan has been drafted or activated for this Run yet." }],
          details: { present: false },
        };
      }
      return {
        content: [{ type: "text", text: JSON.stringify(plan, null, 2) }],
        details: { present: true },
      };
    },
  });

  pi.registerTool({
    name: "factory_read_artifact",
    label: "Factory Read Prior Artifact",
    description:
      "Read-only zero-network tool for inspecting prior verified stage artifacts (e.g. discovery.md, plan.yaml, prior verification-report.md, engine-arch-check.json). Omit 'name' to list all available staged prior artifacts.",
    parameters: {
      type: "object",
      properties: {
        name: {
          type: "string",
          description: "Optional artifact filename (omit to list all staged prior artifacts).",
        },
        max_bytes: {
          type: "number",
          description: "Optional byte limit (default 32768, max 131072).",
        },
      },
    } as never,
    async execute(_callId, rawParams) {
      const params = (rawParams ?? {}) as { name?: string; max_bytes?: number };
      if (!params.name || !params.name.trim()) {
        const list = contextProvider.listArtifacts();
        return {
          content: [{ type: "text", text: JSON.stringify({ artifacts: list }, null, 2) }],
          details: { count: list.length },
        };
      }
      const res = contextProvider.readArtifact(params.name, params.max_bytes);
      if (!res.ok) {
        return {
          content: [{ type: "text", text: res.error }],
          isError: true,
          details: { error: res.error },
        };
      }
      const header = res.truncated
        ? `[${res.name} — truncated to ${res.bytes_read} of ${res.size_bytes} bytes]\n\n`
        : "";
      return {
        content: [{ type: "text", text: `${header}${res.content}` }],
        details: {
          name: res.name,
          truncated: res.truncated,
          bytes_read: res.bytes_read,
          size_bytes: res.size_bytes,
        },
      };
    },
  });

  pi.registerTool({
    name: "factory_get_feedback",
    label: "Factory Get Feedback",
    description:
      "Read-only zero-network tool returning prior human gate decisions/Q&A, operator comments/steerings, and coalesced PR review comments (with author, path, line, and comment_url).",
    parameters: {
      type: "object",
      properties: {},
    } as never,
    async execute() {
      const fb = contextProvider.getFeedback();
      return {
        content: [{ type: "text", text: JSON.stringify(fb, null, 2) }],
        details: {
          gate_count: fb.gate_decisions?.length ?? 0,
          pr_comment_count: fb.pr_comments?.length ?? 0,
        },
      };
    },
  });

  pi.registerTool({
    name: "factory_emit_artifact",
    label: "Factory Emit Artifact",
    description:
      "Write and register a structured stage artifact (e.g. discovery.md, plan.md, plan.yaml, arch-check.json, docs-diff.md).",
    parameters: {
      type: "object",
      properties: {
        name: { type: "string" },
        content: { type: "string" },
      },
      required: ["name", "content"],
    } as never,
    async execute(_callId, rawParams) {
      const params = rawParams as { name: string; content: string };
      const absTarget = safeRelativeArtifactPath(state.artifactsDir, params.name);
      const schemaErr = validateKnownArtifactByBasename(path.basename(absTarget), params.content);
      if (schemaErr) {
        return {
          content: [{ type: "text", text: `Artifact rejected: ${schemaErr}` }],
          isError: true,
          details: { validation_error: schemaErr },
        };
      }
      writeFileAtomic(absTarget, params.content);
      const sha256 = createHash("sha256").update(params.content, "utf8").digest("hex");
      // Derive rel_path against canonicalized artifacts root (never mixing /tmp vs /private/tmp).
      const realArtifactsRoot = fs.realpathSync(state.artifactsDir);
      const relWithinArtifacts = path
        .relative(realArtifactsRoot, absTarget)
        .replaceAll("\\", "/");
      const relPath = `artifacts/${relWithinArtifacts}`;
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
      "Finish the current workflow stage with an explicit verdict (pass, backtrack_implement, backtrack_plan, or needs_human) and optional named Workflow v2 transition key (e.g. re_discover, needs_replan).",
    parameters: {
      type: "object",
      properties: {
        verdict: {
          type: "string",
          enum: ["pass", "backtrack_implement", "backtrack_plan", "needs_human"],
        },
        transition: {
          type: "string",
          description: "Optional non-empty Workflow v2 named transition key declared on this stage.",
        },
        summary: { type: "string" },
      },
      required: ["verdict", "summary"],
    } as never,
    async execute(_callId, rawParams, _signal, _onUpdate, ctx) {
      const params = rawParams as { verdict: string; transition?: string; summary: string };
      let normalizedTransition: string | undefined;
      if (params.transition !== undefined) {
        const trimmed = params.transition.trim();
        if (trimmed.length === 0) {
          throw new Error("transition key must be a non-empty string when provided");
        }
        const allowed = state.config.allowed_transitions;
        if (Array.isArray(allowed) && allowed.length > 0 && !allowed.includes(trimmed)) {
          return {
            content: [
              {
                type: "text",
                text: `Invalid transition "${trimmed}" for this stage. Allowed transition keys: ${allowed.map((k) => `"${k}"`).join(", ")} (or omit \`transition\` to use the default verdict routing). Never pass an incoming trigger like "human:approve" or "sensor:..." as \`transition\`. Please call factory_complete_stage again with a valid transition key.`,
              },
            ],
            isError: true,
            details: { invalid_transition: trimmed, allowed_transitions: allowed },
          };
        }
        normalizedTransition = trimmed;
      }
      // P0-2: Block terminal completion while Human Takeover Lease is held.
      if (state.takeoverActive) {
        return {
          content: [
            {
              type: "text",
              text: "Stage is paused for Human Takeover; release takeover via `/factory-resume` before calling `factory_complete_stage`.",
            },
          ],
          details: { blocked_by_takeover: true },
        };
      }
      // P1-9: Enforce budget latch consistently on terminal completion.
      if (state.budgetExhausted) {
        return {
          content: [
            {
              type: "text",
              text: "Stage budget cap was reached; cannot complete stage until human intervention.",
            },
          ],
          details: { blocked_by_budget: true },
        };
      }
      // P1-8: Enforce single durable terminal verdict with crash-recoverable pending publication.
      if (state.stageCompleted) {
        throw new Error(
          `Stage already completed with verdict=${state.completedVerdict}; duplicate completion rejected.`
        );
      }
      // PR 0 / artifact schema guard: Strictly validate any known structured stage artifact
      // (`plan.yaml`, `arch-check.json`, `pr-result.json`, `memory-proposals.json`) present on
      // disk (bounded, non-symlink regular file) BEFORE accepting verdict="pass"!
      if (params.verdict === "pass") {
        for (const spec of VALIDATED_STAGE_ARTIFACTS) {
          const inspected = readContainedRegularArtifact(
            state.artifactsDir,
            spec.filename,
            spec.maxBytes
          );
          if (inspected.present) {
            const schemaErr = inspected.error ?? spec.validate(inspected.content ?? "");
            if (schemaErr) {
              return {
                content: [
                  {
                    type: "text",
                    text: `Cannot complete stage with verdict=pass: ${schemaErr}\nFix artifacts/${spec.filename} (prefer factory_emit_artifact) and call factory_complete_stage again.`,
                  },
                ],
                isError: true,
                details: { validation_error: schemaErr },
              };
            }
          }
        }
      }
      const ts = nowMs();
      state.pendingCompletion = {
        verdict: params.verdict,
        ...(normalizedTransition ? { transition: normalizedTransition } : {}),
        summary: params.summary,
        ts_ms: ts,
      };
      persistCursor();

      emit({
        kind: "stage_completed",
        verdict: params.verdict,
        ...(normalizedTransition ? { transition: normalizedTransition } : {}),
        summary: params.summary,
        ts_ms: ts,
      });

      state.stageCompleted = true;
      state.completedVerdict = params.verdict;
      state.completedStatusText = `STAGE COMPLETE (${params.verdict}${normalizedTransition ? ` -> ${normalizedTransition}` : ""}) — HANDING OFF`;
      state.pendingCompletion = null;
      persistCursor();
      updateStatusBanner(ctx);
      ctx.abort();
      return {
        content: [
          {
            type: "text",
            text: normalizedTransition
              ? `Stage marked completed with verdict=${params.verdict}, transition=${normalizedTransition}.`
              : `Stage marked completed with verdict=${params.verdict}.`,
          },
        ],
        details: { verdict: params.verdict, transition: normalizedTransition ?? null },
      };
    },
  });
}

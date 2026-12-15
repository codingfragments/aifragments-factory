# Core Concepts

**aifragments-factory** orchestrates parallel AI coding work across multiple projects, repositories, and machines as structured, inspectable engineering pipelines rather than ad-hoc terminal chats.

---

## 1. Work Hierarchy & Isolation

```text
Project (1..N Repositories)
 └── Requirement (1..N running concurrently)
      └── Run (instance of a Workflow DAG)
           └── Stage Execution (isolated git worktree per repo + dedicated multiplexer session/pane)
```

- **Project:** A logical product or system that may span one or many **Repositories** (for example: backend API, SDK, and web frontend).
- **Requirement:** A concrete unit of work (feature, bugfix, migration, refactor) tracked independently. Multiple requirements can execute concurrently on the same repository without colliding.
- **Worktree Isolation:** Every requirement gets its own git worktree and branch per affected repository, paired with a dedicated multiplexer session/window so agents and humans never clobber each other's files or terminal state.

---

## 2. The Agentic SDLC Loop (Configurable State-Machine DAG)

The factory ships with a default 6-stage engineering pipeline implemented over a configurable state-machine DAG. Projects can customize stage order, attach different Personas, run checks in parallel, or define backtrack rules.

```mermaid
flowchart LR
    Req([Requirement]) --> D[1. Discover]
    D --> P[2. Plan]
    P --> G1{Human Gate:\nDiscover & Plan}
    G1 -- Revise / Grill --> P
    G1 -- Approved --> I[3. Implement]
    I --> T[4. Test]
    T -- Fail --> I
    T -- Pass --> R[5. Review\n+ Cross-Arch Check\n+ Living-Docs Sync]
    R -- Quality / Arch Issue --> I
    R -- Plan Flaw --> P
    R -- Pass --> G2{Human Gate:\nPR & Deploy}
    G2 -- Changes Requested --> I
    G2 -- Approved --> PR[6. PR / Deploy]
    PR --> Mem[(Propose Memory\nPromotions)]
```

### Structured Artifact Handoffs
Stages do not pass raw terminal scrollback forward. Every stage consumes and produces typed, inspectable artifacts:
- **Discover:** `discovery.md` (affected files, system constraints, relevant ADRs, open questions)
- **Plan:** `plan.md` (architecture approach, file-level changes, test plan, documentation impact)
- **Implement:** worktree diff, commit trail, structured execution log
- **Test:** test verdict, failing specs, logs
- **Review / Arch / Docs:** code review findings, Cross-Architecture report, proposed documentation diff
- **PR / Deploy:** pull request metadata, deployment check status, proposed memory promotions

### Bounded Backtracking
Failed tests, review blockers, or Cross-Architecture violations route back to **Implement** (or **Plan** when assumptions break) automatically within explicit retry and budget caps.

---

## 3. Human-in-the-Loop Interactive Gates

By default, the factory pauses for human review at two high-leverage boundaries — **after Plan** and **before PR/Deploy** — while letting **Implement -> Test -> Review/Arch/Docs** iterate autonomously inside bounded caps.

Rather than forcing reviewers through walls of raw chat output, Discovery and Planning gates embed structured interactive workflows directly in the Browser UI:
- **Structured Decisions (`ask`):** Targeted 2–4 option choice cards with recommendations and trade-offs when an agent hits genuine ambiguity.
- **Paced Briefings (`brief`):** Multi-section review briefings with diagrams, inline comments, and per-section questions.
- **Adversarial Stress-Testing (`grill`):** Pointed pre-mortem interrogation of a plan or architecture change before a single line of production code is written.

At any moment during any stage, the operator can inspect live output, send steering instructions from the UI, or **switch their active Rex pane/session straight to the running agent** for direct terminal takeover.

---

## 4. Differentiating Quality Gates

### Cross-Architecture Check
Validates a requirement's changes against system-wide invariants before a PR reaches human reviewers:
- Checks ADRs, service boundaries, API/schema contracts (OpenAPI, Protobuf, GraphQL, shared types), and dependency rules.
- Operates across **multiple repositories** within a Project so cross-cutting changes (e.g., API + SDK + UI) are verified as one coherent system change.

### Living Documentation Engine
Treats documentation as a first-class build artifact alongside code and tests:
- Identifies READMEs, ADRs, API references, and runbooks invalidated by the current diff.
- Drafts targeted documentation updates in the same PR, or flags when an architectural change requires a new or amended ADR.

---

## 5. Personas & Model Fallback Policies

A **Persona** is a centralized, versioned execution profile that defines *how* a stage operates — decoupled from any single coding-agent harness:
- **Role & Operating Rules:** System prompt, review rigor, required artifact contract.
- **Model Policy:** Default model plus an ordered fallback chain (for example: primary frontier model -> secondary provider -> tertiary model), thinking level, and per-stage/per-run budget cap.
- **Automatic Failover:** On transient errors (`429`, `5xx`, timeouts), the orchestrator advances along the ordered fallback chain, logs every switch visibly in the task history graph, and halts cleanly if a budget cap is reached.
- **Tooling Bundle:** Required skills, extensions, and MCP/tool bindings synced centrally to the worker node prior to execution.

---

## 6. Four-Layer Hybrid Memory

Institutional engineering knowledge is organized into four explicit layers so context compounds across runs without silently rotting:

| Layer | Scope | Primary Store | Curation Policy |
|---|---|---|---|
| **Layer 0: Global / Org** | Engineering standards, security policies, preferred libraries | Git-backed Markdown/YAML + SQLite FTS5 index | Human-edited / PR-reviewed |
| **Layer 1: Project / Architecture** | Cross-repo topology, ADRs, service contracts, domain glossary | Git-backed Markdown/YAML + SQLite FTS5 index | Agent-proposed, promotion-gated |
| **Layer 2: Repository** | Build/test quirks, conventions, hot spots, known flaky tests | Git-backed Markdown/YAML + SQLite FTS5 index | Agent-proposed, promotion-gated |
| **Layer 3: Requirement / Run** | Discovery notes, approved plan, review feedback, diffs, telemetry | Coordinator SQLite (WAL) + local artifact store | Automatic per run |

At the end of a requirement, the factory distills candidate learnings and presents lightweight **promotion proposals** at the PR gate. Only accepted updates enter Git-backed Layers 0–2, keeping memory human-auditable, diffable, and shareable across teams.

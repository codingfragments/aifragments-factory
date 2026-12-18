# Workflow: `research-spike-v2`

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `research-spike-v2` |
| **Workflow Family** | `research-spike` |
| **Branch Strategy** | Read-only (zero PRs, zero `change_loop`) |
| **Human Gates** | 1 (`brief_signoff`) |
| **External Wait Sensors** | 0 |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Read-only exploration, interactive briefing/grill, and ADR/memory distillation with zero PRs.

## Best Use
Technical spikes, feasibility studies, RFC prep, and architecture investigations before committing to code changes.

## Detailed Overview
Time-bounded technical investigation playbook that explores repositories, synthesizes trade-offs via interactive `ask`/`brief`/`grill` gates, seeks human sign-off on recorded decisions, and distills findings into durable ADRs and Factory Memory proposals without creating branches or pull requests.

---

## Stage Pipeline

```mermaid
flowchart LR
    Disc["discover\n(staff-explorer)"] --> Dsc["discuss\n(staff-architect: ask/brief/grill)"]
    Dsc -- re_discover --> Disc
    Dsc --> Gate{"brief_signoff\n(human)"}
    Gate -- revise --> Dsc
    Gate -- approve --> Doc["doc\n(docs-curator -> ADR & memory)"]
```

---

## Stage Reference

| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `discover` | `harness` | `discover` | `staff-explorer` | `discovery.md` | `pass -> discuss` |
| `discuss` | `harness` | `discover` | `staff-architect` | `decisions.md`, `ask`/`brief`/`grill` | `pass -> brief_signoff`, `re_discover -> discover` |
| `brief_signoff` | `human` | `plan` | — | Reviews `discovery.md`, `decisions.md` | `approve -> doc`, `revise -> discuss`, `cancel -> $cancelled` |
| `doc` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow research-spike-v2 \
  --title "Evaluate SQLite vs. DuckDB for telemetry rollups" \
  --description "Benchmark read/write patterns and summarize trade-offs into an ADR."
```

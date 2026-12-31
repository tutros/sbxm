# sbxm state diagrams

Drawn from the code on `main` (a8ee1f1), 2026-11-02. Sources: `src/cli.rs`, `src/commands/*.rs`. The diagrams of the
software factory (tasks and comparison runs) are in [`tutros/lathe`](https://github.com/tutros/lathe).

## 1. Invocations

```mermaid
flowchart LR
  sbxm([sbxm]) --> L[Sandbox lifecycle<br/>new · open · list · stop · rm]
  sbxm --> C[config init · show · profiles-dir]
  sbxm --> D[doctor]
  sbxm --> T[template build · ls · rm]
```

Read-only (no state change): `list`, `config show`, `config profiles-dir`, `doctor`, `template ls`.

## 2. Sandbox lifecycle (`new`, `open`, `stop`, `rm`)

```mermaid
stateDiagram-v2
  [*] --> Checks: new / open (no sandbox)
  Checks --> Refused: bad name, exists, low disk,<br/>missing secret, strict template refusal
  Checks --> KitBuilt: template::choose → tag or install kit
  KitBuilt --> Refused: validate_kit fails
  KitBuilt --> Running: sbx create, state.json written
  Running --> Attached: open (hash matches)
  Attached --> Running: detach
  Running --> Drifted: config hash changed
  Drifted --> Refused: open without --rebuild
  Drifted --> KitBuilt: open --rebuild (old removed only after new kit validates)
  Running --> Stopped: stop
  Stopped --> Attached: open
  Running --> Removed: rm
  Stopped --> Removed: rm
  Removed --> Purged: rm --purge + confirm (workspace deleted)
  Refused --> [*]
  Removed --> [*]
  Purged --> [*]
```

## 3. Templates (`template build`)

```mermaid
stateDiagram-v2
  [*] --> Checks: template build (claude, codex, pi; sbx >= 0.46.0)
  Checks --> Refused: unsupported harness, old sbx, build lock held
  Checks --> Building: baked kit, optional --warm
  Building --> Recorded: tag saved, record JSON written
  Recorded --> Recorded: previous tag cleaned up
  Recorded --> Used: new/open/task/run choose the tag
  Recorded --> Removed: template rm (refused while users record it)
  Refused --> [*]
  Removed --> [*]
```

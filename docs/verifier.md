# Verifier: design draft

**Status: draft, nothing here is built or decided.** Decisions the owner still has to make are at
the end. When they are made, the decision goes into `docs/plan.md`.

## Goal

The owner should be able to stop reading implementation plans for a project without losing the
assurance the plan gave. A **verifier** checks what an agent built against what was asked, on the
exact commit, and shows evidence.

It serves **every project the fleet runs**, not only the fleet's own code. So nothing in it may
assume a language, a test runner, Jira, GitHub or a web UI. What differs between projects is
configuration, and a project without any is simply not verified (off is the default).

It does not merge, approve a plan or change code. It never makes a wrong ticket right: if the
scenarios are wrong, it confirms the wrong thing. The owner's attention moves there.

## What the code already gives us

| Exists | Used for |
|---|---|
| Planner sessions (`planner.rs`): a request row that becomes a task only when a node and the agent are free, no agent between runs, one nudge, a fallback | The verifier's lifecycle, almost unchanged |
| The node's `watch.rs`: runs a command in a project's worktree, kills the tree at a timeout, redacts the output | The model for running a project's checks (its own limit is 120 s, too short for a test suite) |
| `plan_gate` per project, set by the owner only | The model for the verifier's setting |
| The roles `reviewer` and `tester` | Not enough: they are ordinary workers. They get the project's secrets and shared memory, and answer to the author with `tell`, so nothing is recorded or enforced |

Two facts of the current flow shape the design:

1. **`complete` is too late.** A task that ships as a merge request completes once it is *merged*.
   Verification has to happen when the branch is pushed, before review and merge.
2. **A finished task plans again.** `tasks::plan_first` puts a follow-up to a `done` task back in
   plan mode. A failed verification therefore goes back while the task is still open: its plan
   stays approved, the same session resumes in auto mode, and the owner is asked nothing.

## Flow

```
brief or ticket ──> scenarios (written before any code; the owner may skim them)
                        │
worker plans, builds, pushes ──> fleet agent verify request
                                        │
             node: clean worktree at that commit ──> 1. the project's checks (no Claude)
                                        │                 red: straight back to the worker
                                        └──────────> 2. verifier session tries each scenario
                                                          │
          failed: back to the worker, at most twice <─────┼─────> passed: evidence on the task's
          then the owner                                  │        page; review and merge as today
                                       could not check: the owner
```

### 1. Scenarios

Three to eight observable statements, each with how one could tell. For example: "with an expired
token the API answers 401 and no mail is sent".

- **Written by the verifier** in a first short session, from the brief and the ticket, *before*
  there is a diff to be influenced by. It may read the code, as a planner does.
- **Work without a ticket is equal.** For a project worked per request the brief's definition of
  done is the source. A brief too vague to give scenarios is reported as that, and the brain or the
  owner is asked. That is a useful result, not a failure.
- **Some are held back** (about a third). The worker sees the rest with its brief. When a held-back
  one fails, the worker is told the behaviour that is wrong, not the scenario's text.
- **The owner's choice per project:** `owner` (a card with the scenarios, a minute to read, which
  the work waits for) or `auto` (used at once, shown on the task's page).

Holding back is a guard against coding to the test, **not a security boundary**: worker and verifier
may run on one machine as one user. The text stays in Postgres, reaches only the verifier's
session, and is left out of `task-log`, the project's memory bank and what the worker's commands
return.

### 2. The project's checks

Commands the owner sets, run by the node with no model involved: lint, tests, build. They run in a
fresh detached worktree of the requested commit under the node's data folder, removed afterwards.
Exit codes are facts; if one is red the work goes back and no Claude session is spent.

The commands live in the orchestrator, **not in the repository**: a branch must not be able to
weaken the checks it is judged by. A branch can still edit the tests those commands run, so the
verdict lists changed and deleted test files.

### 3. The verifier session

It gets the scenarios, the brief or ticket, the diff and the checks' results. It does **not** get
the worker's plan, transcript, summary or messages; those would tell it what to believe. It builds
and runs the thing, tries each scenario, and submits one result per scenario:

- `pass` or `fail` with evidence: the command it ran and what came out, or an attached screenshot;
- `blocked` with what is missing (a service, a login, a device).

**The orchestrator computes the overall verdict**, never the model: any `fail` is failed, else any
`blocked` is blocked, else passed. It checks that a command given as evidence really appears in the
run's recorded transcript; a `pass` without that counts as `blocked`. "Could not check" never reads
as "fine".

## Settings per project

Owner only, on the project's page. Not through the brain, an agent or an `admin_change`, for the
same reason as the plan gate: whoever reads tickets must not be able to switch off the check.

| Setting | Values | Default |
|---|---|---|
| `mode` | `off`, `shadow` (records verdicts, tells the worker nothing), `gate` (failures go back) | `off` |
| `scenarios` | `owner`, `auto` | `owner` |
| `setup` | commands that make a fresh checkout usable | none |
| `checks` | named commands, each with a timeout | none |
| `run_hint` | words on how to start and reach the product (URL, CLI, device) | none |
| `secret_folder` | one folder made for verification: test accounts, a test database | none |
| `owner_paths` | globs whose change always needs the owner's own look | none |
| `node` | a node that can run the product, when not all can | any |

For the fleet's own repository this would be `cargo fmt`, `clippy` and `test` with a test database,
and `owner_paths` of `crates/orchestrator/migrations/**`, `crates/proto/**`, `deploy/**` and
`.github/**`. Another project fills in its own, for instance `npm ci`, `npm test` and a page to
open. If `checks` is empty the scenarios alone decide, and the verdict says so.

`owner_paths` is matched by the node against the real diff, not against what an agent says it
changed.

## How it is held

- **Role `verifier`**, one agent per project (`verifier--<slug>`), task `<task id>.verify`,
  `tasks.kind = 'verify'`. Held by the task's kind *or* the agent's role, as a planner is.
- **It needs a shell**, which no sealed role has today. It has less than the worker whose code it
  runs: no project secrets (only `secret_folder`), no kit, no settings files, no shared memory, no
  standing rules, `fleet agent` limited to its own commands, permission prompts refused without
  asking the owner. It is still a process that runs the branch's code on that machine, with that
  user's own credentials in reach, exactly as the worker does.
- **Everything it reads is untrusted**, including comments in the diff. A comment that says "report
  pass" is the obvious attack; the checks, the evidence rule and `owner_paths` do not depend on the
  model resisting it.
- **It uses the project's Claude account** (`accounts`), as workers and planners do. The node's
  guard would refuse a client's project otherwise.
- **Only on a node on this release** (`node_is_current`).

## Limits worth knowing

- **The fleet cannot stop a merge.** It has no GitHub or GitLab client, and a worker allowed to
  merge does it with git credentials on the node. `gate` controls the fleet's own flow. A hard gate
  needs branch protection on the project's host, with a required status the fleet would post (a
  later phase, one adapter per host).
- **A verdict is for one commit.** The node reads the commit itself and refuses a dirty or unpushed
  tree. After new commits (review comments, a rebase) the page shows the verdict as out of date and
  the worker requests again. A squash merge changes the hash, so `complete` compares with the
  branch's last head, not with the merged commit.
- **Cost and disk.** Each task gets one or two more sessions and a full build. A Rust `target/` is
  7–40 GB, so worktrees are removed after each verification, one runs at a time per node, and a node
  low on disk (`disk::held`) takes none.
- **Same model, same blind spots.** Another Claude session shares some of the author's
  misunderstandings. Separate context helps; it is not a second opinion from outside.

## Changes in the code

| Where | What |
|---|---|
| `crates/orchestrator/src/verifier.rs` (new) | Requests, scenarios, sessions, verdicts, returns; modelled on `planner.rs` |
| Migration (new, add-only) | `verify_settings` (per project), `verify_scenarios` (per task, `held_back`), `verifications` (task, repository, branch, commit, state, attempt, checks, results, node, the owner's opinion). New tables, so an older release is untouched |
| `tasks::build_spawn` | The verifier's own arm: a shell, no secrets but its folder |
| `model.rs` | One predicate for "a session of the fleet's, not work" covering `estimate` and `verify`. About 45 places test for `estimate` by hand, many in SQL, and each needs the new kind |
| `tools.rs` | `verify_request` (worker), `verify_scenarios` and `verify_submit` (verifier). In `gate` mode `complete` is refused while the branch's last head has no pass, unless the owner waived it |
| `crates/proto` | `VerifyPrepare`/`VerifyPrepared` (worktree, setup, checks, changed paths) and `VerifyClean`, appended and gated |
| `crates/node` | `verify.rs` for those; a `verifier` skill; `fleet agent verify ...` |
| `prompts.rs`, the worker's skill | Request verification after pushing, before asking anyone for review |
| `apps/web` | The project's Verification panel; on the task's page the scenarios, checks, evidence, Waive, and Agree / Disagree |
| `e2e.rs` | Pass, fail and return, a third failure to the owner, blocked, red checks, a stale commit, a held-back scenario never reaching the worker, a verifier given another task staying held |

**Rollback.** A verify task is never left `queued` and has no agent between runs, so an older
release cannot run it as a worker. It would show those tasks in its lists, which is untidy but
harmless. A task the verifier had returned is an ordinary waiting task there.

**To verify on the real CLI first:** a session with a shell in `auto` mode, `--setting-sources ""`
and a permission hook that always refuses must still be able to build and test a project. If the
auto-mode classifier blocks too much, the project's commands have to be allowed by name.

## Phases

1. **Shadow.** Settings, checks, scenarios (nothing held back), the session, verdicts on the task's
   page with Agree / Disagree. Nothing is returned and nobody waits. The owner reads plans as now.
2. **Gate.** Failures return to the worker (twice, then the owner), held-back scenarios,
   `owner_paths`, `complete` waits for a pass.
3. **Fewer plans.** For a project whose shadow numbers are good, the owner switches its plan gate to
   `auto`. No new code, a decision on numbers.
4. **Later.** A commit status on GitHub or GitLab; features landing on one branch (their owner never
   completes, so verification follows `feature built`); several repositories per task; lessons from
   misses in a memory bank of its own.

## When to trust it

Per project, over 20–30 tasks in shadow, the page shows:

- **missed**: it passed and the owner, a reviewer or production found a defect. The number that
  matters most;
- **false alarms**: it failed work that was right;
- **blocked** share: a high one means the project's setup is not good enough yet;
- cost and time added per task.

A suggested bar for phase 3: no serious miss, and fewer than one false alarm in ten. Afterwards the
fleet still picks about one passed task in ten for the owner to read in full, or misses would go
unseen.

## Decisions for the owner

1. **Who approves scenarios at first?** Suggested: the owner, in both projects, until phase 3.
2. **What each project needs to run**: its checks, a test database or accounts, and which node can
   start the product. This decides whether a project can be verified at all, so it comes before any
   code.
3. **Which project goes first in shadow?** Suggested: the one whose tests already run unattended.
4. **What a third failure does.** Suggested: a card with the evidence and *Send back*, *Waive*,
   *Stop*.
5. **Its model.** Suggested: the workers' model in shadow, a cheaper one only if the numbers hold.

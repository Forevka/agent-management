# Changelog

Every merge to `main` is a release (CI tags it with the next patch version and publishes it; the
VPS rolls it out), except one that changes only docs, which waits for the next. Each section
below is one release. How to add to this file is in `CLAUDE.md`
(*Conventions*). Newest first.

## Unreleased

- **A list of people says when it is cut.** `fleet agent people` stopped at 20 records and called
  that all of them, so agents took colleagues they know for strangers. It now says "20 of 54", and
  `--all` lists every one (`--from` continues a long list).
- **The retrospective sees what it overwrites.** Updating a person's record answers with the old
  brief, projects and other values it replaced, so a mistake can be put back.
- **Fewer doubled people.** When someone wrote whose record lacks their user id, the retrospective's
  digest names the record with the same name instead of saying there is none.

## v0.2.67 — 2026-12-24

- **The orchestrator can read an agent's whole message.** A long message, closing report or line of a
  task's page reached it cut, with no way to read the rest. A cut text now names the command that
  prints all of it (`fleet agent task-log F-n --full ...`).
- **Posts and closing reports are kept whole,** up to 20,000 characters (a post was cut at 1,500, a
  report at 4,000). A longer one is refused, and the agent is told to attach it as a file.

## v0.2.66 — 2026-12-22

- **Triage can put a card to you.** It was told to give the card as JSON, which Claude Code refuses
  in a session that may not ask, as it did the secretary's decisions. `fleet agent card` takes plain
  lines now. Nothing changes while triage is off.

## v0.2.65 — 2026-12-22

- **The secretary can record its decisions again.** In v0.2.64 it was told to give a batch's decisions
  as JSON, which Claude Code refuses in a session that may not ask, so nothing of a batch was kept.
  `fleet agent decide` takes plain lines now.
- **Fresh session** (Inbox → Settings, `/secretary_reset`) hands the new session again what the old
  one was given in the last 48 hours and recorded nothing about.
- **Google Chat knows your messages as yours after a restart too.** With a token that does not name
  its account, the fleet forgot who you are at each start and took your own messages for someone
  else's. It now looks through your latest direct messages at every start.
- **To do once:** press Fresh session when the node that runs the secretary has updated.

## v0.2.64 — 2026-12-22

- **The secretary sees what you dealt with yourself.** Your own messages never reached it, so a
  todo you had settled in Slack or Google Chat stayed at the top of every digest.
  - Each batch now carries the last messages of its conversations, yours marked as yours, and a
    message you already answered comes with your answer: a todo only if you still owe something.
  - It is shown the open todos with what happened since: what you wrote where they came from, the
    replies the fleet sent for you, the state of the Jira tickets they name. When you write
    something about one, that alone has it checked, once. It closes what is settled and says why, on
    the card and on the Inbox page, with **Reopen** on both; one you reopened stays open unless
    something newer settles it.
  - News about something already on the list updates that todo instead of adding another.
  - The daily digest checks the list first, then shows what still needs you, what was closed and
    why, and only what is new since the last one.
- **It reads in larger, calmer batches.** A message to you waits until its conversation has been
  quiet for 5 minutes, 10 at most, even when another conversation's batch goes out earlier; one you
  answered meanwhile hurries nothing. Channels wait 30 minutes or 50 messages. Set the waits on the web, Inbox → **Settings**; a change applies at once.
  - `FLEET_SECRETARY_DEBOUNCE_SECS` (now 300, was 30) and `FLEET_SECRETARY_BATCH_SECS` (now 1800,
    was 600) are the defaults, with the new `FLEET_SECRETARY_MAX_WAIT_SECS` (600). Values set in
    `.env` still count until you set the waits on the web.
  - It records a whole batch's decisions in one command (`fleet agent decide`).
- **Its session is compacted** at `FLEET_SECRETARY_COMPACT_AT_TOKENS` (150000; 0 turns it off), as
  the brain's is at its own size. It was never compacted before.
- **Fresh session** for the secretary on the web too (Inbox → Settings), the same as
  `/secretary_reset`.
- `FLEET_MODEL` defaults to `claude-opus-5-6` (was `claude-opus-5-5`); a value set in `.env` stays.
  Each node needs a Claude Code that knows the model: run `claude update` there.
- The capture check no longer flags a day on which you answered your messages yourself, or old todos
  took the new ones in.
- Migration `0056_secretary_context.sql`: four nullable columns on `todos`, one on `feed_messages`
  and an index there; no existing row is changed.
- **To do once:** when the node that runs the secretary has updated, send `/secretary_reset` (or press
  Fresh session), so it starts without its old history. Until that node has updated, the secretary gets its batches
  without the open todos.

## v0.2.63 — 2026-12-18

- **Your Google Calendar in the web UI** (Calendar, in the sidebar): your calendars by day, week,
  month or year, on affectUI's Calendar. Add an event, change or delete one (one occurrence or a
  whole series' title, place and notes), and answer an invitation. Every change goes to Google
  first; an event someone changed since you opened it is refused and shown as it is now; and when
  an event has guests you are asked each time whether they are emailed. Choose which calendars are
  shown with the Calendars filter. An edit sends only what you changed, so an invitation's
  formatted notes and links stay as they are unless you rewrite them. Edit is offered on events
  you organise, and invitations are answered on your own calendar.
  - **Set up:** Integrations → Google Calendar: `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` and
    `GOOGLE_REFRESH_TOKEN` of an OAuth credential with the `calendar` scope (or `calendar.events`
    and `calendar.calendarlist.readonly`), in a secret folder of its own, `gcal`. Test names the
    account.
  - The fleet keeps a copy, read every `FLEET_GCAL_SYNC_MINUTES` (5) and in full every
    `FLEET_GCAL_FULL_SYNC_HOURS` (24), from `FLEET_GCAL_PAST_DAYS` (90) back to
    `FLEET_GCAL_FUTURE_DAYS` (365) ahead, at most `FLEET_GCAL_MAX_EVENTS` (5000) per calendar.
  - No agent reads it: the brain's database reads are denied both new tables, and the audit records
    which event changed, never its words.
  - Migration `0055_calendar.sql`: two new tables, nothing existing touched.
- Google Chat and the calendar share one piece of code for Google's sign-in; nothing changes for
  Google Chat.

## v0.2.62 — 2026-12-17

- **An answer the orchestrator's brain forgets to send reaches you anyway.** When its turn on your
  message ends without `fleet agent reply`, what it wrote last is posted where you wrote: General,
  or the project's "needs you". Nothing extra is posted when it did reply.
- **The brain's session is compacted** before its next turn once its context reaches
  `FLEET_BRAIN_COMPACT_AT_TOKENS` (new, 300000 by default; at least 100000, `0` turns it off). Its
  summary keeps your open requests and decisions, and what it follows. It was one session growing
  for weeks; past 500k tokens it began to leave its answers unsent. The first turn after this
  release compacts it, so that answer takes a little longer.
- The web UI's frame takes affectUI's newer App Shell: its icon buttons have tooltips.

## v0.2.61 — 2026-12-16

- The feature cards on the board and the roadmap have their width again: since v0.2.60 a card
  with Refine under it was squeezed to a narrow strip.

## v0.2.60 — 2026-12-16

- **Refinement: work out requirements with an agent on a board, and answer its questions on one
  page.**
  - **A refinement board** for every feature (Refine on its card on the board, and on its page),
    and for any other task the owner opens one for, or whose agent asks for one
    (`fleet agent refine propose --why`, an owner-only card).
    - A free canvas with the work's tickets, files, questions and decisions already on it. The
      owner drops files (they become the task's attachments), writes notes, groups cards in areas
      and opens any card.
    - A chat with the task's agent beside it, where `@` names a card. The agent answers there
      (`fleet agent refine say`) and can add notes and areas.
    - **Start refinement** hands the agent the board as arranged, and asks for one questionnaire
      back.
  - **Questionnaires:** `fleet agent ask --form` (JSON on stdin) puts many questions in one item, in
    sections, each with its options, a recommended one, a why and room for the owner's own words.
    - Answered on one web page (and in the board's Questions tab), with a draft kept on the server
      and "Use recommended for every unanswered".
    - Its Telegram card links to the page and, when every question has a recommendation, offers
      Accept all recommended, confirmed in a message of its own.
    - Never triage's.
  - **Decisions (D-n):** every answer is recorded as one. The owner can change one on the board,
    which records a new decision and tells the agent. `fleet agent decisions` lists them; D-n
    codes link and show a card on hover.
  - **A running feature's plan can change:** `fleet agent feature plan` stores a revised plan, and
    `fleet agent feature replan --why` puts it to the owner, who approves it as the first one.
  - Agents are told to ask several questions as one questionnaire, never several `ask`s or one
    `ask` holding them all, and the orchestrator to send requirements to the board.
- **Migration 0054:** new tables `refine_boards`, `refine_cards`, `refine_messages`,
  `refine_rounds` and `decisions`, and `human_items.draft` (nullable). All add-only.
- **Rollback:** v0.2.59 ignores the new tables. It shows a questionnaire, a refinement proposal or
  a revised plan as raw text, and answers their Telegram buttons "unknown button" or "bad option".
- **Nodes:** they need this release for `ask --form`, `decisions`, `refine` and `feature replan`.
  They update themselves.
- **affectUI's App Shell changed upstream again** (its own mark for a workspace named "affectui");
  the lock takes it, and one patch moved to the new place. The fleet's sidebar looks as before.

## v0.2.59 — 2026-12-15

- **The web UI builds again from a fresh affectUI download.** affectUI added an optional
  `workspaceLogo` to its App Shell (Pro) after it was locked, and a release build refuses a Pro file
  that changed since. The lock now takes the new file; without the new property the App Shell is
  as before. This release ships everything listed under v0.2.58.

## v0.2.58 — 2026-12-15

Tagged but never released: its release build failed on the changed affectUI file above. Everything
below ships in the next release.

- **Buttons to tap instead of typing, in Telegram.**
  - **The orchestrator's own messages can carry choices.**
    - `fleet agent reply "…" --option A --option B` (2-8 options, in General or with `--project`
      in its "needs you"): one tap answers. With `--multi` the owner ticks ⬜/✅, and Submit sends
      what is ticked.
    - The pick reaches the orchestrator as the owner's message, with its own message quoted.
    - Once answered, the buttons go and the message says what was picked. Buttons answer for 7
      days; typing an answer instead works as ever.
  - **Agents can ask a pick-several question:** `fleet agent ask "…" --option … --option … --multi`
    (2-8 options).
    - Its card has boxes to tick and Submit, and the agent gets every option picked
      (`Picked "dev", "prod"`).
    - The web page shows checkboxes for it, with room for the owner's own words.
  - **A single multiple-choice question an agent's Claude asks** (`AskUserQuestion` with
    `multiSelect`) is ticked and submitted right in Telegram too. Before, it was answered only on
    the web. Several questions on one card still go to the web.
- **Migration 0053:** `human_items.picked` (nullable, the ticks before Submit) and a new
  `owner_choices` table. Both are add-only.
- **Rollback:** v0.2.57 ignores both. Its buttons for these answer "bad option" or "unknown button",
  and a typed reply or the web still answers.
- **Nodes:** they need this release for `ask --multi` and `reply --option`. They update
  themselves.

## v0.2.57 — 2026-12-14

- **The roadmap plans by days, per project, instead of in the fleet's own two-week sprints.**
  - Each project has a **Planning** setting on its page: Off, or Rolling N days (1–60). Off: none
    of its Jira tickets are suggested, and nothing of it can be planned; a feature in it still
    runs its tickets, since you started it on purpose. `FLEET_ROADMAP_DAYS` (new, default 7) is
    the number of days the setting starts at when you switch a project on.
  - Your tickets in a planning project's active and future Jira sprints show on the roadmap as
    **suggestions**. There is no approval card any more: you plan a ticket (wherever the plan puts
    it, or dragged onto a day's window within its project's days) and it starts when its window
    opens. Nothing starts unless you planned it or a feature released it. A ticket has one row on
    the roadmap, whatever Jira sprint it is in; its Jira sprint is only shown.
  - The planner shows the days from today to the longest planning project's horizon; each ticket
    is planned within its own project's days ("no room in the next N days" otherwise). A day
    outside them, or a window gone by, is refused.
  - **Features.** A ticket is released once what it waits on is done, within its wave's
    `parallel` and the project's agent cap, and not before the day you set for it, if you set one
    (**Not before…** on the feature's page, or by planning it onto a day from the roadmap);
    **Start now** still releases it at once. A wave names no sprint: a plan stored with one still
    reads, and the sprint is dropped. Tickets that were planned for a later fleet sprint keep that
    sprint's first day: ones you approved into it, unplaced, are placed from that day on, two a day
    in its first window;
    a feature's ticket its plan put there waits until that day (or until its Jira sprint's first
    day, when that is sooner; one in the active Jira sprint does not wait).
  - Old `S-n` codes still read, as over. `FLEET_ROADMAP_SPRINT_DAYS` and `FLEET_ROADMAP_START` are
    no longer used (the orchestrator says so in its log when they are set).
- **Migration 0052** adds `projects.roadmap_days`, `roadmap_items.plan_on`, `plan_session`,
  `started_on`, `started_session` and `feature_members.not_before` (all nullable), drops the
  `not null` on `roadmap_items.sprint_id`, and adds a unique index for one live row
  (`sprint_id` null) per ticket. It changes existing rows: projects with a Jira and rows on the
  roadmap plan 7 days ahead (every other project's planning is off); each ticket's row in the
  current or a later fleet sprint becomes its live row (the started one first, then one you
  approved or a feature holds, then the current sprint's, then the newest), with a placement by
  hand turned into its date and window, and those approved into a later sprint without a placement
  placed from that sprint's first day, two a day in its first window; a feature's ticket you moved into a later sprint, or its
  plan put in one, waits for that sprint's first day (counted in sprints as long as the one its
  plan was approved in, or its Jira sprint's start when sooner, and not at all when its Jira
  sprint is active or you moved it into the current sprint); and open sprint plan cards are withdrawn. "Today" is the day in
  Europe/Kyiv. Rows of past sprints stay as history. **Dry-run it against a
  copy of the live database before merging.**
- **After a rollback** the previous release does not see the live rows. Tickets you added by hand
  into an earlier fleet sprint are carried back into its sprint as approved, so they may start
  without a new approval; ones added in the latest sprint may need adding again; your own Jira
  tickets come back as suggestions, waiting for its card. A ticket that started under this release
  is not moved to In Review by it.

## v0.2.56 — 2026-12-13

- **You can put off an agent's request.** The "⏰ Still waiting on Q-n" reminder (every 2 hours,
  `FLEET_REMIND_AFTER_MINUTES`), the request's card and its web page now offer **Remind in 2h**,
  **Tomorrow 09:00** (in `FLEET_TIMEZONE`) and **Not needed**.
  - A snoozed request isn't reminded of until then, and is reminded right when it ends.
  - The agent of a snoozed question is told once that the answer waits, so it can do what doesn't
    depend on it. A plan or a permission holds its agent inside the request, so a snooze there only
    quiets the reminders.
  - Not needed asks you to confirm, then closes the question and tells its agent to go on without
    it. A permission is denied the same way. A plan has no Not needed; Revise is how you turn one
    down. Only you can close a request this way (not triage).
  - Not needed asks in a message of its own, so the card and the reminder stay as they were.
  - Only the latest reminder carries the buttons, and they go away once the request is answered.
  - Coming back from away no longer cuts a snooze short. A request on one of triage's cards is
    reminded of with the card, so it has no snooze buttons.
- **Migration 0049** adds `human_items.snoozed_until`, `snooze_told` and `reminder_msg` (nullable
  or defaulted). After a rollback, a snooze in force still holds.
- **A project's work can run under its own Claude account, with a fallback.** A client may require
  that work on its project uses its subscription.
  - Integrations → Claude accounts: add a `claude setup-token` token (a Pro, Max, Team or
    Enterprise seat) or an Anthropic API key. It is sealed by the vault and never shown again.
    **Test** signs in with it once on a node and says which login Claude used. Personal (each
    node's own login) is listed too.
  - A project's settings → Claude accounts: choose its **primary** and an optional **fallback**.
    Its workers, feature owner and planner sign in with the primary, and with nothing else: every
    other login the node or its environment has is removed for the run.
  - When the primary is out of usage, or an API key is out of credit, the work carries on under
    the fallback at once; so does a project whose primary is Personal when the node's own login
    runs out. It goes back to the primary once its limit resets (the account is chosen again at
    each run's start, and a node where the primary can be used is preferred). **None of this
    notifies you.** You hear once per limit, and only when some project's work waits for that
    account (or that node's login) with no other usable, saying for what. A cut-off session is
    closed and picked up again under the fallback; one still planning instead waits for the
    primary's reset, since closing it would end its plan.
  - An account that refuses its login (a bad or expired token) is marked refused, and you hear
    once. The work it cut off carries on by itself once you replace the token (or a Test passes).
  - Changing a project's accounts closes its sessions that run under an account it no longer
    allows (after their turn); each carries on under one it allows.
  - A run whose machine has a login in its Claude settings that beats the account's token (an
    `apiKeyHelper`, or a key in the settings' `env`) is stopped as it starts, and says so. Test reads
    the same settings as a run and fails the same way.
  - In a project with no Personal among its accounts, `fleet agent watch --when` is refused: the
    small model that judges the words runs under the node's own login.
  - Board cards, the task panel and page, and roadmap rows show which account a task runs under,
    in the account's colour, with "· fallback" while it runs on the fallback. A task that never
    ran shows the account it would start under, one whose last run came before accounts shows
    Personal, and one whose account was removed says so.
  - The orchestrator, triage, the secretary and the retrospective always use each node's own
    login. A project under an account of its own is never estimated by the orchestrator (its
    tickets would be read under your personal login): its planner does it, or you do. Such a
    ticket shows "Waits for your estimate", and is asked of a planner once one serves the project
    (or of the orchestrator once the project is back on Personal).
  - Accounts are yours alone: the orchestrator cannot add, change or read one.
- **The roadmap plans each account's projects in that account's own usage windows.** An account
  can have its own window times (Personal's are the fleet's own settings, so Integrations shows
  none for it); the planner shows one account's windows at a time, and a ticket dropped on
  another account's windows is refused with a note to show its own.
- **Migration 0050** adds `claude_accounts` (seeded with Personal), `projects.claude_account` and
  `claude_fallback`, and `runs.claude_account`.
  - After a rollback, the older release runs every project on the nodes' own login.
  - A node on this release refuses a run of a project that may run only under a client's account
    (no Personal fallback) and arrives without it, whatever the orchestrator sending it knows. It
    keeps that list in `account-guard.json` in its data directory, a file only the node writes, so
    a `fleet-tray.exe` of any age rewriting `node.json` can no longer erase it.
- **Not yet checked against a real Team seat:** that a `rate_limit_event` under a token reports that
  seat's limits, and how an API key with no credit words its error. A token is told from another
  login only by elimination: Claude reports a `setup-token` token the same way (`none`) as the
  machine's own `/login`.
- **Nodes update themselves to this release.** A project's own account needs it: an older node is
  given only runs on its own login.
- **Your own Claude Code sessions can join the fleet.** Tell a session you opened yourself to run
  `fleet session join`. It prints four letters the node made up and ends; approve it on the card in
  the fleet's "needs you" (or on the web), which shows the machine, the folder, the four letters,
  the `claude` process (pid and executable) and the chain of processes that asked. The session
  then runs `fleet session status --wait`, which waits up to 100 seconds for your answer (again
  until it comes; a join lasts 9 minutes). At most one join waits per session and two per machine.
  - **What it may do is narrow.** Directly, it reads: the database (`fleet agent db`, audited as
    `owner (via session F-n)`), logs and any task. On its own task it links merge requests, keeps
    its checklist, completes it, and comments on and moves that task's own ticket (one you or the
    orchestrator linked, or its roadmap ticket).
  - **Anything that touches other work asks you first.** Creating, stopping or messaging other
    tasks, `tell` to another agent, a comment or move of another ticket, admin proposals and
    `admin link` put a one-tap card in front of you; the command answers "asked the owner
    (Q-n)". **Do it** performs exactly the call asked, audited `owner (via session F-n)`;
    **Refuse** tells the session.
  - Why: the node tells your session apart by its process ancestry, which a process of the same
    Windows user can forge. So a joined session is treated as a capability that could be
    borrowed: a strong hint plus your approval of the join, and of each action beyond its own
    task, never an identity on its own. The orchestrator's own Telegram replies, secretary notes,
    habits, wakeup scripts and watches are never a session's.
  - It works on a task of its own, with no plan to approve. `fleet session scope --title "..."`,
    `--ticket KEY` or `--task F-n` say what it works on. Taking over a fleet task, or making a
    ticket the session's own, asks you first (a task a session of yours left waiting does not);
    the take-over completes once the task's fleet run has stopped (scope again a moment later). A
    task it moves on from is never deleted: one it took over goes back to its agent, and only the
    empty placeholder made at the join goes (kept, finished, if it holds links, a checklist or
    attachments). A project the fleet does not have is asked of you. At most three of a session's
    requests wait for you at once, and everything it sends loses every secret the vault holds.
  - Leaving (or a stop) gives a task that is over back to its agent; one still open waits for you.
  - Its work is accounted like a fleet run: the node follows its transcript from the join on (only
    a real file under your Claude config's `projects/` folder, never a link), so its messages and
    tokens show on the task's page. Every secret value the vault holds is taken out of each line
    on arrival, and long lines are cut as a fleet run's are. There is no cost, since an interactive
    transcript reports none.
  - What the fleet writes to its task comes back with its next fleet command. Only your own words
    are marked as yours; everything else (the orchestrator, agents, feeds) comes quoted as data.
    Workers cannot write to a session. Run `fleet session setup` once per machine to have it shown
    with your next message too. `fleet agent --help` in a joined session lists its own commands and
    which of them ask you first.
  - `fleet session leave` leaves the task waiting for you with no agent; a message to it starts
    nothing. Stopping the task ends the session's join the same way. `fleet session leave
    --handoff` has a worker resume the same session on that machine, in the session's folder (only
    inside the project's checkout, and only for that run), once you close the window.
  - Only your own sessions can join, from Claude Code's native build (on Windows `claude.exe`; an
    npm install runs as `node.exe` and cannot). The node refuses anything running under one of its
    own sessions or watch checks. `fleet session` talks only to the node process that wrote
    `ipc.json` (it checks who listens on that port).
- **Migration 0051** adds `owner_sessions`. After a rollback, joins stop working: the older
  release doesn't ask nodes for them. A task a session left has no agent, and your session's id is
  never written into a task until a hand-off, so the older release cannot resume your interactive
  session as a worker.
- **Nodes update themselves to this release.** Joining needs it (the new `fleet session` command
  and the node's side of it).

## v0.2.55 — 2026-12-12

- Tests only: Jira issue links are pinned to the direction Jira itself reads them. A feature owner
  had reported `fleet agent jira issue` showing links backwards; the links had been created
  backwards in Jira, and the fleet's reading was right. Nothing changes in behaviour.

## v0.2.54 — 2026-12-11

- **An agent waiting on a pipeline or a merge request is no longer woken just to look.** Agents
  followed their merge requests on 40-minute timers. Each one resumed a 400-700k-token session to
  read one pipeline status: BIOINS-6238 armed 44 in two days and used about $140 of usage doing
  little else.
  - `fleet agent watch --run "<check>" --every 5m --until-match '<regex>' --note "..."` hands the
    check to the node. The node runs the command where the agent works, with the project's
    secrets, every 5 minutes (2 at least), and wakes the agent once, when the conditions hold. It
    hands the agent what the check saw.
  - Conditions: `--until-exit <code>`, `--until-match <regex>` and `--on-change` (the output
    differs from the last check's) cost nothing. `--when "<words>"` asks a small model, once
    the others hold, whether the condition holds, and gives the agent its summary. The model is
    one sealed `claude -p` call with no tools, settings or MCP servers. It is Haiku unless you
    set **`FLEET_WATCH_MODEL`**.
  - A watch gives up after `--for` (a day by default, a week at most) and wakes the agent with
    the last result. A check that fails three times in a row wakes the agent to fix it: it cannot
    run, it times out after a minute, or its judge cannot decide. A node whose Claude command
    carries flags that would widen the judge (its own `--mcp-config`, `--settings` and so on)
    judges nothing, as it runs no sealed session.
  - Checks run only on the node the agent armed the watch on, where its worktree is. While that
    node is away, the watch waits.
    `wake list` shows each watch's checks and what the last one saw; `wake cancel W-n` stops one.
  - `watch` is the one fleet command, besides `attach`, that Claude Code still checks before it
    runs: it stores a command that runs later, unattended. It is refused while a plan waits for
    approval, and to the orchestrator.
  - A plain repeating timer now needs `--every 1h` at least. Timer replies and wake messages point
    agents to `watch`, and the skill tells them to follow merge requests with watches.
- **Migration 0048** adds `wakeups.watch` (nullable) and allows the kind `watch`. After a rollback,
  the older release leaves a watch alone until it expires, then wakes its agent as with any
  expired wakeup.
- **Nodes update themselves to this release.** Watches need it: a check goes only to a node on
  this release.

## v0.2.53 — 2026-12-10

- **A feature's progress is tracked however its work lands.** F-2240's feature owner built most of
  its tickets itself on one branch per repo. The fleet knew only tasks, so it still showed those
  tickets as waiting and would have started them again.
  - A feature owner marks each ticket it built itself with `fleet agent feature built <KEY>
    --commit <sha> [--repo] [--branch]`. The fleet then starts no task for it, and the tickets
    that wait on it go ahead.
  - A built ticket is done once its Jira ticket is. The orchestrator is told of each mark, so it
    moves the ticket in Jira as you want.
  - Only a feature that lands on a branch can mark tickets built (`single_branch` or
    `feature_branch`), and only on one of the feature's own branches.
  - A ticket whose task is still at work can't be marked built.
  - `--undo` takes a mark back.
  - The feature's page shows where each ticket landed and how far the feature is ("5 of 12
    landed · 3 built · 2 done"). The board's feature card counts built tickets as landed.
- **How a feature lands can change while it runs.**
  - `fleet agent feature branching --strategy per_ticket|feature_branch|single_branch` makes the
    change, with `--repo-branch repo=branch@base` for a feature in several repos.
  - `single_branch`: one branch per repo that the feature owner builds the tickets on itself, so
    the fleet starts no task for them unless you press Start now.
  - Each change is kept in the plan's history, noted on the feature's page, and told to the tasks
    of its tickets still at work.
  - The feature owner makes the change on your word, so tell it (or the orchestrator) when you
    change the rule. At most 5 changes a day; a new reason alone changes nothing.
- **Migration 0047** adds the built ticket's details to `feature_members` (nullable columns).
  - After a rollback, a built ticket stays where it is.
  - A `single_branch` feature, or one with branches per repo, waits instead of having its tickets
    started.
- **Nodes update themselves to this release.** It adds the two `fleet agent feature` commands, so a
  feature owner needs a node on this release, as it already did.

## v0.2.52 — 2026-12-10

- **Long sessions are compacted.** A task keeps one Claude session from start to finish, and
  every call re-reads all of it. F-2240's sessions reached 460k–629k tokens of context and were
  never compacted, so each turn cost more than the last. Now a worker's or a feature owner's
  session whose context has reached 700k tokens is compacted before its next turn. The
  orchestrator sends Claude's `/compact`, with what the summary must keep: plan, checklist,
  decisions, branch and MR, what comes next.
  - It happens when the session is resumed, and when it is idle and a message arrives. It never
    happens mid-turn.
  - The message that follows tells the agent its session was compacted and gives it its brief
    again. It also says whom to ask when something is unclear rather than guess: its feature
    owner, for a feature's ticket, and the orchestrator.
  - The task's page notes each compaction.
  - A compaction that fails is not retried for 6 hours.
  - A compaction counts toward the task's cost but not as one of the agent's turns.
  - Set the threshold with `FLEET_COMPACT_AT_TOKENS` (default `700000`, at least `100000`; `0`
    turns it off).
  - Nodes need nothing new.
- **Token counts no longer count a resumed session several times.** Claude (2.1.34x) carries a
  session's token totals over when it is resumed, and the fleet added them up per run. A task
  resumed many times therefore showed several times the tokens it used: about 4× for F-2240.
  This affected the board card, the task page, and the measured actuals a ticket's estimate is
  held against. Each run now counts only what it added, as the cost already did.

## v0.2.51 — 2026-12-09

- **A session that only waits no longer takes a node's slot.** A node's limit (`max agents`)
  now counts the sessions at work. A session that answered and waits for its next message (an
  agent waiting on a review, CI, a colleague) doesn't count once it has been quiet for 5
  minutes, until it works again. When a node needs its place for a new run, the orchestrator
  closes the session that has been idle longest. That is what the node does on its own after 30
  minutes, and the next message resumes it. A session that left a background job running, or
  is still planning, counts and isn't closed. A node that seemed full of waiting agents now
  takes new work, so a project may grow another agent (up to `FLEET_MAX_AGENTS_PER_PROJECT`)
  where its tasks used to queue.
- **A node updates without waiting for idle sessions.** Before, an agent waiting on a review
  could keep its node on the old release for half an hour. So did every session that needs a
  node on the orchestrator's release (a feature owner's, triage's, a planner's). Now, when a
  queued task (a feature owner's, triage's) waits for a node to update, the orchestrator closes
  that node's idle sessions. A planner's estimate isn't a queued task, so it still waits for
  the node. A node with a new release ready also closes them itself (from this release on, so
  from the update after it).
- **The queue note says when a task waits for a node to update.** A feature owner's task held
  for a node that hasn't updated yet said "Waiting for a node with project …: assign it". It now
  says which node it waits for, and that the task starts once that node has updated.

## v0.2.50 — 2026-12-09

- **The feature's case shows each wave's sprint and moves it.** On a feature's page, each wave
  in the case diagram is named with its sprint ("Wave 2 · S-2 · …"). It has a **Move** button
  for its tickets that haven't started. Each ticket not started yet shows its sprint under its
  name. Its card (click the ticket) shows the sprint, where it comes from (the plan, Jira) and a
  **Move** menu: this sprint, the next, later, back to the plan, Start now, or Remove.
- **A follow-up to a finished task ends with the task finished again.** A message the owner or
  the orchestrator sends to a done task reopens it. The agent now hears, with the message, to
  `complete` again once that work is done. Before, an agent that only posted its result left the
  task open on the board, as F-2516 (a code review) was after its re-review. This doesn't apply
  to workflows, planners' estimates or the fleet's own sessions. The agents' skill says the same.
- **External approval shows only a merge request that is really being followed.** A task is
  inferred to be "On CR" only when an agent following its merge request has a wakeup armed for
  the next check. A task that reviewed someone else's MR and let go no longer lands there.

## v0.2.49 — 2026-12-09

- **Move a feature's tickets between sprints.** A feature's page (`/features/<task>`) lists its
  tickets wave by wave with the sprint each is due in (this one, the next, or later), where the
  plan and Jira put it, and what it still waits on. A **Move** menu on each ticket, and **Move
  wave** on each wave, puts tickets into this sprint, the next, or a later one, back where the
  plan puts them, **Start now** (released at once, without waiting for its blockers or the wave's
  limit), or **Remove from the plan** (listed under "Off the plan", with Put back). A move made
  there outranks both the plan and Jira. A started ticket whose task failed or was stopped can
  also be removed, so the tickets that wait on it stop waiting. A ticket you took off the plan
  and then plan by hand on the roadmap becomes an ordinary roadmap ticket; the feature no longer
  holds it.
- **A feature follows Jira when Jira is sooner.** A ticket that Jira has in an earlier sprint than
  the feature's plan (for example, moved into the active sprint) moves up in the feature too. A
  later Jira sprint never holds back what the plan has scheduled. A ticket still starts only once
  what it waits on is done, unless you press Start now.
- **Planning a feature's ticket from the roadmap works.** It used to fail with "is part of a
  feature, whose feature owner places it in its plan's order". Now the ticket moves to that sprint
  on its feature's plan, and the feature still starts it in order.
- A feature releases a ticket only on the current sprint. A ticket released early on the next
  sprint took one of the feature's slots for days without running; it now waits, held, until
  that sprint starts.
- Migration `0046_feature_member_moves` adds two columns to `feature_members` (`sprint_pin`,
  `start_now`). Both are nullable or have a default, and no rows change, so the previous release
  still runs against the new schema.

## v0.2.48 — 2026-12-08

- **Answer a question in your own words, or add details to an option.** Every question on its
  page (an agent's `AskUserQuestion`, such as a feature owner's, and an `ask`) has a text box
  under its options: written alone it is your answer (Claude's "Other"); with an option picked it
  goes with it as details, and the agent reads `Option — your words`. A picked option can be
  cleared to answer in words alone. This also fixes the web form for `AskUserQuestion`, which
  sent each pick as a list where Claude expects a string.

## v0.2.47 — 2026-12-08

- **Copy a code from its card.** The card a code shows on hover (F-, Q-, A- and the other fleet
  codes, and Jira keys such as BIOINS-4052) has a copy button beside the code, which puts the code
  itself on the clipboard and shows a tick for a moment.

## v0.2.46 — 2026-12-07

- **Jira tickets are codes too.** A ticket's key written anywhere the fleet's codes are links
  (BIOINS-4052, DAP-12, in a question, its options, a session, the history) is now one: resting the
  pointer on it shows the ticket's title, status, type and assignee from the fleet's copy of Jira,
  and the fleet task working it; a click opens it in Jira in a tab of its own. A word shaped like a
  key that names no ticket (UTF-8) stays text. A question's text and its options' descriptions on
  its page now show codes as links too.
- **A feature's questions are on its page and its card.** The feature page lists what its feature
  owner waits on you for, and below it every decision it put to you, as a task's page does. A
  feature's card on the board and the roadmap says which questions wait on you, each opening from
  there.

## v0.2.45 — 2026-12-07

- **Feature owners, first part: a ticket whose work is split into tickets can be run as a
  feature.** "Run as a feature" on a ticket's sheet in the roadmap (or the orchestrator's
  proposal, `fleet agent feature start`, which you approve on a card) starts a feature owner: an
  agent of its own (role `feature`) that reads the feature's ticket, its children, the tickets
  sharing its labels and everything linked to it (`fleet agent jira issue` now shows a ticket's
  links and sub-tasks to every agent), and proposes one plan: which of your tickets belong to it,
  what waits on what and why, the waves they run in and how many at once, which sprint each wave
  is for, and how the work lands (one merge request each, or a feature branch). The plan is yours
  alone to approve (never a plan gate, a habit or triage); its page shows the waves before you
  tap. Approved, it becomes the feature's.
  Migration `0045_features` (new tables, nullable columns on `human_items` and `roadmap_items`).
  Nodes need this release to run a feature owner; a node on an older one is not given it.
- **A feature's tickets run on the roadmap in its plan's order.** Once you approve a feature's
  plan, each wave's tickets go on the roadmap as their sprint becomes this one or the next,
  **held** ("waits for its blockers", taking no usage window) until what they wait on is done: a
  fellow ticket whose task is done, or someone else's ticket done in Jira (of any project). Then
  they are released, no more at once than the wave allows and never more than the project's agent
  cap, and are placed and started like any approved ticket, told which feature they are part of,
  who its feature owner is and how their work lands. One left on a sprint that ended is carried
  on to the next; one done in Jira before it started comes off the roadmap. A feature's tickets
  are its own to place: the roadmap no longer suggests them on its sprint card, you cannot plan
  them by hand, and the orchestrator may not start one as an ordinary task (once done, a ticket is
  free again). A feature whose tickets are all done goes to sleep as the owner of its area.
  Features run with the roadmap: while it is off (`FLEET_ROADMAP`) or no project has a Jira, an
  approved feature places nothing. **Its page** (`/features/<task>`, linked from the board and the roadmap)
  draws the plan as affectUI's Case Model: a stage per wave, each ticket where it stands, what it
  waits on, the milestones, and the plan to approve while it waits for you; the board and the
  roadmap show each feature as a Project Card. **Approving their workers' plans and reviewing
  their merge requests come in the next release.**

## v0.2.44 — 2026-12-07

- **Attachments open on the page.** A file's title, on a task's page or panel, or any `A-12` in
  text, opens it in a viewer over the page (`?attachment=A-12`, so it is a link): Markdown
  rendered (or its source), JSON indented, a CSV as a table, any other text as its source with
  line numbers, images, SVG drawings and PDFs as themselves. What is not text, or too big to read
  here (over 5 MB, 50 MB for a PDF), says so. Download stays, in the viewer and beside every file.
  Nothing an agent wrote runs: the viewer reads the bytes and shows them itself (a tag in a text
  is text, a link works only when it is http(s) or mailto, a picture in Markdown is never
  fetched), the file URL stays a download, and only the viewer's own `?view` form of it serves an
  SVG to draw (sandboxed) and a PDF that really is one (framable only by this site; the UI's
  policy now allows frames from itself, `frame-src 'self'`). A hostile Markdown file cannot hang
  or blank the page: parsing is linear, and long lines, deep nesting and big tables are capped.
- **An agent's question no longer reaches you twice.** A new question used to withdraw every
  question its task still had open, so an unrelated one asked a minute later took the first away,
  and the agent asked it again once you had answered the second (F-2096: "where should the eval
  run?" came as Q-159 and again as Q-161). Now a new question withdraws only one that asks the same
  thing (the same choices, or mostly the same words); another stays open, and the agent is told it
  still waits for its own answer and how to close it if it no longer matters.
- **A refused command no longer makes the secretary give up.** Twice it took one refused command
  for "the shell is off" and answered every batch after with "I can't triage, Bash is denied":
  from 2026-11-27 for five days (the daily digest's feed was too big to read, and the secretary
  reached for `grep` and `python3`, which it may not run) and on 2026-12-07 for half an hour (a
  `fleet agent triage` command whose quotes did not pair up). Its instructions, and those of the
  retrospective, triage and the planner, now say a refusal is that one command, to be fixed and
  run again. (Since v0.2.43 a secretary stuck this way is also started afresh within the hour.)
- **Waiting on the owner counts once** in a task's history and its ticket's actuals: time when two
  of its questions were open together is no longer added twice. A run gone silent is now noticed
  while an `ask` about something else waits (only a prompt that holds the turn, a plan, question
  or permission, means the task is waiting).
- **The roadmap's planner shows when each usage window starts.** Under each day the windows' start
  times (07 · 12 · 17), a line where every window begins (firmer where a day does), every other day
  shaded, and the window under the pointer marked down the whole planner, chart and tickets alike,
  and named above it (while a ticket is dragged, the window it would start in). On a wide screen
  the line between the tickets and the planner can be dragged (or moved with the arrow keys) to
  give the planner more room, and it is remembered per browser; the planner starts with the larger
  share. It is affectUI's Resizable, now in `components/ui`.

## v0.2.43 — 2026-12-03

- **A stuck secretary is started afresh on its own.** When three batches handed to it bring no
  decision, todo or reply draft for half an hour, its session is replaced, it is given your notes
  again (they lived only in the old session; its rules are kept anyway), and the messages of the
  last two days it dropped are handed to it again. You are told in the Inbox, with a sound, at most
  once every six hours. The secretary had been stuck this way since 2026-11-27 (P-11): this
  release revives it.
- **A message from one agent to another no longer wakes a task that is over** (P-12). When the
  agent's latest task is done, stopped or failed, the message is kept on that task's page, not
  delivered, and the sender is told; only you, or the orchestrator's `send-to-task`, start it
  again.
- **The orchestrator and triage read a task's page** (`fleet agent task-log F-41`, P-13): its
  state, checklist, questions and how they were answered, links, attachments, and the newest lines
  of its page (what its agent posted, the fleet's notes, the messages it got and what it answered).
  What an agent posts is seen when the orchestrator looks, though a post still does not wake it;
  what an agent needs the orchestrator to act on, it now tells it (below).
- **The orchestrator may read the fleet's database itself, when no command shows what it needs**
  (`fleet agent db "select ..." --gap "..."`). It is a workaround for a missing feature, never the
  first choice, and each read is meant to become one: it names the capability it stands in for,
  is audited (`brain.db_read`), ends by telling the orchestrator to propose a task in the fleet's
  own project that builds it, and the daily retrospective lists the day's reads beside the
  proposals that followed. Its limits are Postgres's, not words: one `select` in a read-only
  transaction, as a role of its own (`<database>_reader`, created at the first read after a
  start, with a new password each time, read-only, 5 s per read, belonging to no role, a
  connection of its own per read), at most 200 rows and 30 KB, with the secret values the vault
  holds taken out. Secrets, bot tokens, invites, login links, web sessions, the kit's sealed
  configs, attached files' bytes, nodes' Claude logins and the raw tool calls behind permission
  prompts and plans (an item's `payload` and `answer`) cannot be read. `FLEET_BRAIN_DB_READ=off` turns it off. **Needs a person once: the
  database user needs `CREATEROLE`**, which the Compose stack's `fleet` role does not have:
  `docker compose exec postgres psql -U postgres -c 'ALTER ROLE fleet CREATEROLE'` (Postgres 16
  or later; on an older Postgres leave the read off, see `deploy/README.md`). Until then the read
  says the user cannot create the reader role, and nothing else is affected.
- **Agents message the orchestrator** (`fleet agent tell orchestrator "..."`): for what only it can
  do, or what you told the agent to ask it (a separate ticket, a task for another project). It
  hears the agent's words as untrusted data with the task they come from, is told that an agent
  saying you asked is not you (it finds your own words, or asks you, before acting), and answers
  in the agent's session (`send-to-task`). At most six an hour per agent and forty an hour from
  all agents; kept with the fleet's chatter.
- **The orchestrator reads a request you name** (`fleet agent item Q-145`): any request, whoever
  it went to, and what became of it, instead of asking you to paste it. What it (and triage) is
  shown of an answer is who answered and the words or the choice, never the tool call a
  permission or question carried.
- **Agents' fleet commands no longer go to Claude Code's safety check.** A worker's session
  allows each `fleet agent` command outright but `attach`, which reads a local file and is still
  judged (what each command may do is the orchestrator's to decide), so
  an agent's `fleet agent jira create` is no longer refused as an "unwanted action"
  (BIOINS-5850). The skill tells agents to pass long text in a heredoc after the command, never
  `cat ... | fleet agent ...`, which still goes to the check. Because the check no longer stands
  in the way: while a task's plan waits for approval, nothing its agent does reaches anyone
  outside the fleet (Jira comments and moves, ticket proposals, attachments, reply drafts,
  deliverables are refused until the plan is approved; reading, asking, posting and linking are
  not); and `fleet agent attach <file>` takes files only from the session's working directory,
  its repository's worktrees and the temp directory, never the node's data directory or a
  machine's credential stores (`.git-credentials`, `.netrc`, `.npmrc`, `.pypirc`, Docker,
  Kubernetes, GitHub CLI, AWS, Azure). Nodes set `FLEET_WORK_DIR` for that; an older node's
  agents attach from their shell's directory.
- **Agents' questions come with their choices as buttons.** `fleet agent ask` refuses a decision
  without at least two `--option`s (Q-145, Q-146 and Q-148 had their choices in prose, and
  nothing to tap); a question only words can answer says `--open`. Notes (`--fyi`) are as before.
  Checked by the node's CLI: agents on a node not yet updated ask as before.
- **Agents move their own ticket in Jira** (`fleet agent jira transition BIOINS-6049 --to "Need
  Code Review"`): only the ticket their task was given (linked by you or the orchestrator, never
  one they linked themselves), in their project's Jira, audited as the agent. A roadmap ticket
  stays the roadmap's and triage's to move (it moves when the agent links its MR); any other
  ticket is still the orchestrator's.
- **A merge request linked to a task with a ticket tells the orchestrator**, once, with where the
  ticket stands in the fleet's copy of Jira, so it moves the ticket if the agent did not
  (BIOINS-6049 stayed behind its MR). Not for roadmap tickets, which the fleet moves itself. And
  when a task `complete`s with no merge or pull request linked and its summary gives the address
  of exactly one, that one is linked ("orchestrator (from its summary)") and told the same way,
  moving no roadmap ticket; several addresses are only shown to the orchestrator as candidates. A
  bare `!N` in a summary is never read as one, as it often names someone else's.
- **Kit MCP servers whose tools agents call without asking.** A "No prompts" switch per MCP
  server on the Kit page: a worker's session then starts with that server's tools allowed
  (`--allowedTools mcp__<name>`), so they never become a permission prompt. Only for a server
  whose tools cannot write or spend, such as a code index; owner-only and audited
  (`kit.allow`/`kit.disallow`); sessions started after the change get it. Its name must be
  letters, digits, `-` and `_`, without `__`. **Migration 0044** adds `kit_items.allowed`
  (default off; the previous release ignores it).
- The orchestrator can link a merge request to any task (`fleet agent link !N --task F-n`).

## v0.2.41 — 2026-12-02

- **Telegram is three places now: General, each project's “needs you”, and the 📋 Inbox.** Tasks
  have no topics any more: a task's work is on its page.
  - What an agent posts (`fleet agent post`), and the fleet's own notes about a task (started,
    handed over, done, session ended, a plan approved automatically, an attachment, a Jira
    move), are kept on its page, in its History and its session. Nothing of a task is posted in
    Telegram, and no checklist either: milestones are on its page and board card.
  - You write to a task's agent from its page, or tell the orchestrator. Anything you write in a
    project's “needs you” goes to the orchestrator, with what is open there, and it answers there.
    A reply to a card or a question still answers it.
  - Gone with the topics: the “fyi” topics (a request that does not block goes to “needs you”,
    silently), the Slack mirror topics (channels are read on the web and by agents),
    agent-communication (agents' messages to each other are kept, not posted), Rules (the
    secretary's rule changes post in the Inbox, with Undo; habits are on the web), Retro (its
    verdict is on the Retro page, its proposals in the fleet project's “needs you”) and Roadmap
    (the sprint card goes to “needs you”).
  - A workflow is controlled on its task's page: its schedule, Pause and Resume, who approves its
    plans, **Run now**, Delete.
  - `/stop` names the task (`/stop F-41`); `/queue` also shows triage's cards and what it still
    holds.
  - **Once, after the update**, the old topics are deleted (what is still open in one is posted
    again where it now belongs first), and you are told in General. **Give the orchestrator bot
    the Delete messages admin right before updating**; without it, it asks once a day and waits.
    **Do not roll back past this release** unless you must: the data is safe, but the previous
    release posts tasks' progress into General and makes topics again (`deploy/README.md` §8).
- **Only the orchestrator's bot posts.** Agents' own Telegram bots are retired: no bot pool on
  the Agents page, no button asking you to create one, no agent bot is read. Their records and
  tokens are kept, unused (a rollback finds them); remove the bots from the group by hand when you
  like. A proposal still waiting to unbind or remove a bot is refused when approved.
- **Agents' requests go to triage first.** A fourth standing session, beside the brain, the
  secretary and the retrospective, reads every plan, question, permission prompt, `ask` and
  reply draft an agent makes, and settles what your standing orders cover (the answer says it was
  triage's, and why, on the web), sends back what misses the brief, or brings it to you, several
  related ones on one card with its own buttons (“Approve both”). A reply to a card of one request
  answers it. It brings a waiting card up again at most once a day, never while you are away.
  - What only you may answer is enforced in code, whatever the orders say: a reply in your name,
    a change to the fleet's setup, starting work, changing the orders, a result handed to you, a
    permission that touches credentials, and a plan with a stopper phrase.
  - Anything it has not decided in 10 minutes (2 hours for what does not block) comes to you
    anyway, and everything does while it is off or cannot run.
  - **Standing orders** are your words for what it may settle: one text for every project and
    one per project, edited on the new **Triage** page, every change kept. Until you write the
    fleet-wide ones, a narrow default stands: it settles questions it can answer from the task
    and your earlier answers, sends back drafts that miss the brief, and passes every plan and
    permission to you. It may propose a line from what you keep deciding; you add it or not.
  - Where a roadmap ticket goes in Jira is its call now: it is told when the work starts and when
    its merge request is out, and moves the ticket to the status the project's workflow uses. With
    triage off, the fixed moves stay.
  - The Triage page also has its switch, what it holds, its cards and what it settled lately, and
    a fresh session (`/triage_reset` in Telegram).
  - Settings: `FLEET_TRIAGE` (on; `off` turns it off, and the page's switch wins),
    `FLEET_TRIAGE_MODEL` (sonnet), `FLEET_TRIAGE_EFFORT` (medium),
    `FLEET_TRIAGE_DEADLINE_MINUTES` (10), `FLEET_TRIAGE_DEADLINE_FYI_MINUTES` (120),
    `FLEET_TRIAGE_TURNS_PER_HOUR` (30), `FLEET_TRIAGE_DEBOUNCE_SECS` (20).
  - Migrations `0041_triage` and `0043_triage_event_data` (new columns and tables only).
- **Agents act on merge requests and Jira themselves.** They comment, reply and approve on their
  merge requests and comment on their project's tickets without asking; a follow-up ticket they
  propose waits for your approval, and its key comes back to them. Only a reply on Slack or
  Google Chat in your name, and anything about access or money, still needs your press.
  - `fleet agent deliver`: an agent hands you a result (a text, ready to copy, or one of its
    task's files), which you mark Done or Not needed.
  - The orchestrator can read a task's attachments (`read-attachment`).
- **Standing rules for agents.** Say how you want the work done (“always resolve MR threads once
  the fix is pushed”) for one project or every one, and every agent session gets it in its
  instructions. Said to the orchestrator in your own message, it is recorded at once and posted
  with Undo; otherwise it proposes it. Edit them on the new **Rules** page. Habits are only for
  scheduled work now. Migration `0042_agent_rules`.

## v0.2.40 — 2026-12-02

- **Every task has a History, the first tab on its page.** It is the task's own story, whichever
  agents and sessions it went through: made (and from what), taken into work, the plan and its
  approval, your questions and answers, the checklist's steps, the merge request linked, whom it
  waited on, every check its agent set with its own words on where things stood, what each of
  its turns ended with, sessions that failed or were cut off by the usage limit, and how it ended.
  - The ticket's status changes are read from Jira as the tab opens, with who moved it and when,
    so the time a merge request sat in Need Code Review shows beside the agent's checks. Nothing
    is stored for this; a Jira that cannot be read is said so above the list.
  - On top, its stages as one bar: waiting for an agent, planning, implementing, on review (with
    how many times its agent checked), done, each as long as it took. Beneath: sessions, the
    agents' working time, the time it waited on you, and the ticket's status.
  - A run of checks folds into one line ("checked 7 times over 1d 2h", with the latest word).
  - Each message shows what the agent answered at the end of its own turn, or that its session
    ended before it answered. A follow-up that needed a new plan shows as planning and
    implementing again; the time it waited on you counts as its ticket's actuals do.
  - Built from what the fleet already records: no migration, no new setting. The fleet's own
    standing sessions (the brain, the secretary, the retrospective) have none.
- **The fleet's codes explain themselves on the web.** Wherever a code is written (an agent's
  words in a session, a task's History, the Inbox's todos and rules, an item's question) it is a
  link: rest the pointer on it and a card says what it is and where it stands, a click opens it,
  Ctrl+click opens it in a new tab. A code that names nothing stays plain text.
  - F-1064: the task, its project and agent, and whether its agent is working on it right now. It
    opens beside the page.
  - Q-87: what was asked, whether it is still waiting for you, and your answer once given. It
    opens its page to answer.
  - W-38: a check an agent set, in its own words, and when it is due or whether it fired. Its task
    opens beside the page.
  - Also A- (attachments), H- (habits), P- (retrospective proposals), T- (todos), R- (secretary
    rules) and S- (the fleet's sprints).

## v0.2.39 — 2026-12-02

- **An agent that has finished its turn no longer shows as working.** Claude keeps a session open
  for a while after it answers, until the node closes it, and the board, the task pages and
  Telegram's `/tasks` counted that open session as an agent at work: a spinning dot counting up
  from the run's start, a pulsing "live" badge, ▶ in `/tasks`. Now only a session in the middle of
  a turn counts as working: from a message in, or from Claude starting a turn of its own (a message
  that came while it worked is taken after its answer), until the turn's answer.
  - An open session that has answered reads as idle, counted from its answer. The count no longer
    starts again when the node closes the session.
  - Its task goes to the column it would be in with the session closed: Waiting with its next
    check when its agent armed a wakeup, External approval when it has a merge request out (the
    inferred "On CR" also counts from the answer).
  - A card at work counts from the turn its agent is working on, not from the run's start.
  - The Projects page counts agents at work ("2 working"), not open sessions.
  - The silent-run check (`FLEET_RUN_SILENT_*`) now also watches such a turn: one that went quiet
    after taking a message that came mid-turn used to count as idle and was never flagged.
  - The web API's task shapes carry `working` beside `running`.

## v0.2.38 — 2026-12-02

- **`fleet agent help` shows each session its own commands.** In an agent session it lists only
  what that role may use, and `fleet agent help <command>` explains one. A worker no longer sees
  the orchestrator's commands, the brain no longer sees a task's own, and the secretary, the
  retrospective and a planner see theirs. Hidden commands still parse; the orchestrator still
  decides what it accepts.
  - `fleet --help` in a session points at `fleet agent help` and leaves out the node's own
    commands and options.
  - A bare group (`fleet agent`, `fleet agent feed`) or a mistyped command answers with the
    session's own help. clap's error would list every command and suggest hidden ones.
  - The orchestrator is no longer shown `ask` (it answers you with `reply`). The retrospective
    is no longer shown the proposal-only `--note`.
  - Every role's skill says to look there before guessing a command.
  - Run from a shell with no `FLEET_ROLE`, the help lists everything, as before.
  - Nodes take it with their automatic update.

## v0.2.37 — 2026-12-02

- **An agent's question answered another way leaves your board.** When you answer an agent's
  question by telling the orchestrator, or by writing in the task's topic instead of answering
  its card, the agent gets the answer, but until now the question stayed open. The task sat in
  "needs you" until it finished, as F-10 did after the orchestrator passed your SOCKS-tunnel
  answer on twice.
  - Your own messages to a task, and the orchestrator's follow-ups, now say when the agent's
    question is still open. Nobody else's words do: another agent, a wakeup or a feed event
    never invites it to close your question.
  - The agent closes it with the new `fleet agent close-question Q-12 --note "..."`. The card
    then says it was closed by the agent, and the task stops waiting on you.
  - If you answer the card after that anyway, your answer still reaches the agent, as a late
    answer.
  - Only the agent's own `ask` questions can be closed this way. A plan, a question Claude asked
    or a permission still needs your answer.
  - The orchestrator's `send-to-task` says when the task still has a question open.
  - A message you write in a task's topic while its agent has a question open now shows
    "typing…" and gets the fallback reply like any other. Before, it was treated as if the
    session were blocked.
  - Nodes take the command with their automatic update. **`/brain_reset`** after the deploy
    teaches the brain to say which question a follow-up answers.

## v0.2.36 — 2026-12-01

- **An agent whose bot is not in the group still reaches you.** A bot created with the 🤖 button
  is in no group until you add it, and Telegram refuses everything it sends there ("chat not
  found"). Until now that was lost: questions, plan cards and permission prompts never reached
  Telegram (you only saw them on the web), and posts and milestones vanished, though the agent
  was told "posted". This happened to every task of **bioins-dev 2** since 20 November, and to
  **bioins-dev 4**'s new bot today.
  - Such a message now goes out as the orchestrator instead. So does one from a bot whose
    token was revoked.
  - You get one silent note per bot (at most once a day) naming it and saying what fixes it:
    add it to the group as an admin, or give it a new token. The bot is tried again every 30
    minutes, or at once when you add it again on the Agents page.
  - Adopting a new bot now says to add it to the group instead of "it will speak for itself
    from its next run".
  - **To do:** add bioins-dev 2's and bioins-dev 4's bots to the group as admins.
- **`fleet agent post` says when the post did not go out,** instead of "posted".
- **A plan waiting on you no longer drops after 30 minutes.** Claude Code 2.1.268 aborts an MCP
  call that is silent for 30 minutes (`CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT`), separately from the
  week `MCP_TOOL_TIMEOUT` already allowed. A plan waits silently on you, so plans were dropped:
  F-1064's this morning (you approved them after its session had given up), F-1182's twice, and
  fleet-src-11's on 30 November. Agent sessions now get a week for both. This needs the nodes'
  automatic update.
- **A question shows what it asks.** Its one-line summary on the board, the task panel and in
  the orchestrator's view used to be the tool's name, "AskUserQuestion". It is now the question
  itself, a plan's title, or "Wants to use Bash".
- **An agent can read a Slack conversation shared with its task, and propose a reply there.**
  An agent reads only its project's channels, and no project has any mapped, so no agent ever
  read a Slack message, least of all a direct message.
  - The orchestrator now shares a conversation with a task: `create-task --feed <conversation>`,
    or `fleet agent feed share <conversation> --task F-7` for an existing one. The conversation
    is named by id, name (the person, for a direct message) or a message ref.
  - The task's agent then reads it, and `fleet agent propose-reply` puts a reply there on a
    card for you. Only into a conversation it can read, and nothing is sent until you tap Send.
  - The task's topic says what was shared with it, so you see what an agent was given to read.
  - The card names the conversation, the agent and the task. It belongs to no task, so the agent
    finishing leaves it for you. A newer proposal of the same task to the same conversation and
    thread replaces it.
  - An agent asking about a conversation it may not read is told only that, never whether the
    conversation exists or whose it is.
  - The orchestrator's own `propose-reply` now also takes a conversation's name.
  - Migration `0040_task_feeds.sql` adds one empty table.
- **Agents are told what is not theirs, instead of "unknown tool".**
  - An agent can list its own project's tasks (`fleet agent tasks --search`), and another
    task's attachments in its project (`attachments --task F-7`, which used to answer about its
    own task).
  - An agent naming another task when it links, attaches or sets a wait is refused. It used to
    act on its own task without a word.
  - The orchestrator's tools (projects, agents, proposing tasks) are refused by name.
  - `tell orchestrator` explains that the orchestrator reads posts, attachments and the summary.
- **A message from the orchestrator no longer asks for a reply it cannot take.** The orchestrator's
  `tell` ended with "Reply with ask_agent to Orchestrator", and an agent cannot message it. On 1
  December seven tasks spent turns trying, after the orchestrator passed on your no-Docker rule.
  Its messages now say that no reply is needed, and that what the agent has to say goes in its
  topic or summary. A message from another agent names the real command (`fleet agent tell`).
- The orchestrator's prompt and skill say what a worker can and cannot do, so its briefs stop
  sending agents to commands they don't have. **Use `/brain_reset`** once the VPS node has
  updated (`fleet agent create-task --feed` and `feed share` are node commands), for the brain to
  know it.

## v0.2.35 — 2026-12-01

- **The board shows each task's estimate.** A task working on a ticket shows that ticket's story
  points on its card, beside the sessions and the cost. Hover over them for the whole estimate
  (complexity, effort, the forecast of tokens and agent time, who gave it and why), followed by
  what the work has taken so far against that forecast ("So far: 412k of ~500k tokens · 1 h 35
  of ~2 h of agent time", or "Used" once the task is finished). While the ticket is being
  estimated the card shows a spinner with how long since it was asked, and "–" when it has no
  estimate. The board's list view has the same in a **Size** column.

  The task panel and the task page show it too, in an **Estimate** row, with the **Estimate**
  button when there is none. The button asks the planner or the orchestrator, as on the roadmap.

  A task's ticket is the one the roadmap started it for. Failing that, it is a Jira link on the
  task to a ticket of its own project the fleet knows. No migration.
- **A new board column, External approval, for work waiting on someone other than you.** A task
  goes there while it waits on a teammate's code review, a business analyst, a tester, someone to
  merge, a reply, or access. Its card carries a short label instead of "Idle": **On CR**, **BA
  needed**, **On QA**, **To merge**, **Awaiting reply**, **Access needed** or **Blocked**, with
  how long it has waited. Hover the label for whom and what for ("!940, Alice reviews"). The list
  view shows the same label.

  - **Who says so.** The task's agent (`fleet agent external cr --note "..."`, taught to do it
    when it opens a merge request), the orchestrator for any task, or you, from the new **Waiting
    on** row in the task panel and on the task page (**Set**, **Change**, **Clear**).
  - **Without anyone saying so,** a task with a merge or pull request linked that no agent is
    working on shows as **On CR**. That covers agents already following their MRs.
  - **When it ends.** The column holds a task only between sessions: while an agent works on it,
    it is under Running. A wait ends when the task finishes, so a task resumed later starts with
    none.

  Migration `0039_task_waits.sql` adds one empty table. Nodes take the new `fleet agent
  external` command with their automatic update.

## v0.2.34 — 2026-12-01

- **When people's messages to you go unanswered, you hear of it the same day.** If three or more
  messages from people to you (a direct or group message, or a mention) have waited two hours
  with nothing come of them, the orchestrator posts one alert in the 📋 Inbox, with a sound
  (silent while you are away). Nothing came of a message if no todo, escalation or reply draft
  came out of it and you haven't answered in that conversation or thread. The alert names
  who wrote and how many each, says how many never reached the secretary, and shows the
  secretary's reason where it set one aside. Reply to the alert and the secretary takes those
  messages up. It goes out at most once a day, not before 07:00 your time, and never twice for
  the same messages. `/status` lists the same people meanwhile.
- **Apps are counted apart from people.** A direct message from an app (Jira, GitLab, Sentry, a
  webhook, Slackbot, a Google Chat bot) is a notification, not someone writing to you. The
  capture check now reads "27 to the owner personally (+25 from apps)", apps' messages no longer
  count toward flagging a day, and the alert names people only. Migration `0038` adds
  `feed_messages.from_bot` (nullable: messages stored before it count as people, as they always
  did) and an index on `feed_messages.created_at` for messages meant for the secretary.
- **The retrospective can see why capture stopped.** On a flagged day its digest now traces the
  cause:
  - whether away was on that day;
  - the secretary's decisions by kind, the active rules and the notes it was told;
  - each message from people that nothing came of, with the secretary's decision and reason, or
    "never reached the secretary".

  It (and the brain) can look closer with three new read-only views:
  - `admin show capture [day]`: the messages to you that day (the latest 200), with what came of each;
  - `admin show triage [day]`: the day's triage log;
  - `admin show secretary`: away and its changes, active rules, notes, open todo titles.

## v0.2.33 — 2026-11-30

- **Every ticket on the roadmap gets an estimate, and you can ask for one.** A ticket on the
  roadmap with no estimate of its own is asked about within five minutes, including tickets
  that only had a share of a window guessed for them before estimates were kept (so the ones
  showing no points today are estimated after this release; one you sized yourself as a share
  of a window keeps it, with the button to ask for points). An ask nobody answers is asked
  again after 45 minutes (longer for a planner; not while the orchestrator is still working
  through earlier asks), up to three asks in all, then left for you; one for a ticket that has
  left the roadmap is dropped. The roadmap's
  list now shows the **Size** right after the ticket, in one of three states: the story points
  (the whole estimate on hover); a spinner with how long since it was asked, while it is being
  estimated (the list then refreshes every ten seconds); or "–" with an **Estimate** button
  (**Ask again** after asks with no answer). The same is in the ticket panel. The button asks
  the project's planner where one serves it, else the orchestrator. Migration `0037` adds the
  `estimate_requests` table.

## v0.2.32 — 2026-11-30

- **Planner sessions, off by default (`FLEET_PLANNER`).** When turned on, a new roadmap ticket
  of a project that a node on this release runs is estimated by that project's planner (`<slug>
  planner` on the Agents page) instead of by the orchestrator: a short read-only session per
  ticket in the project's checkout, which reads the ticket and the code (Read, Grep and Glob,
  only `fleet agent` in its shell, no secrets, no kit, no settings files) and submits
  complexity, effort, a forecast and why. It has no Telegram topic and shows up nowhere but the
  ticket's panel on the Roadmap page; the sprint card waits for it up to
  `FLEET_PLANNER_WAIT_MINUTES`. Once the ticket's work is over, the same session is resumed with
  what happened (the approved plan, the checklist, the summary, the merge request) and what the
  orchestrator measured, and says why its estimate held or did not; the panel shows that beside
  planned and used. Those reviews are kept in a memory bank of their own per project and go into
  the next estimate. A ticket the planner cannot take (no node on this release, the daily cap, a
  session that twice ends without an estimate) is estimated by the orchestrator as before.
  Settings: `FLEET_PLANNER`, `FLEET_PLANNER_MODEL` (default `FLEET_MODEL`),
  `FLEET_PLANNER_EFFORT` (medium), `FLEET_PLANNER_DAILY_CAP` (20),
  `FLEET_PLANNER_WAIT_MINUTES` (90), `FLEET_PLANNER_REVIEW_GRACE_MINUTES` (60),
  `FLEET_PLANNER_REVIEW_PIN_HOURS` (24). **Nodes need this release** for planner sessions (an
  older node is never given one, and gets `fleet agent estimate submit`/`review` with the
  update). Turn it on only after one real run has been checked (`deploy/README.md`, *Planner
  sessions*). Migrations `0035` (`tasks.kind`, `estimate_sessions`) and `0036`
  (`estimate_reviews`) add a nullable column and two tables, with no backfill. Stopping a
  planner's session (on the web, `/stop`, a stuck run) ends it for good: the orchestrator
  estimates the ticket and the planner does not review it. **Before rolling back past this
  release with `FLEET_PLANNER=1`, set it to `0` and wait until no estimate task is running**
  (`select id from tasks where kind = 'estimate' and running` returns nothing): the previous
  release does not know a planner's session is sealed, and would report one that ends while it
  runs as an ordinary task, in General, which the brain could then resume as a worker. Otherwise a rollback leaves the previous release nothing to run:
  requests wait in `estimate_sessions` rather than as queued tasks, and between runs an estimate
  task has no agent, so nothing can resume it as a worker.

## v0.2.31 — 2026-11-30

- **What a ticket's work actually took, beside its estimate.** The roadmap's ticket panel now
  holds a ticket's first estimate against what its task used: fresh tokens (cache reads
  apart), Claude's working time (the turns' own time, less what a turn spent waiting for your
  tap), the time spent waiting on you, start to finish, the cost at API prices, and roughly
  how much of a five-hour window it took (only from runs that had their node to themselves).
  Every estimate the ticket was given is listed with who gave it and why. Migration `0034`
  adds `runs.active_ms`, the run's window readings, `tasks.finished_at` and
  `milestones.done_at`, all nullable.
- **Token counts are no longer inflated.** Claude reports a session's tokens as a running total
  on each turn (`modelUsage`), and the fleet added those totals up, so a task of many turns
  showed several times the tokens it used. A run now keeps the latest total, as it already did
  for cost. Tasks counted before this release keep their old, too high numbers.

## v0.2.30 — 2026-11-30

- **Estimates in story points.** A ticket is now sized on two measures, kept apart:
  **complexity** (how hard it is to understand, design and untangle) and **effort** (how long
  an agent works on it, not a person), each 1 to 5. Together they make its story points (the
  Fibonacci number of their sum; 21 means split it), with a forecast of tokens and agent
  minutes. The roadmap's list has a **Size** column whose hover shows both measures and the
  forecast; the ticket panel and the planner's details have an editor for your own estimate.
  Every estimate is kept with its ticket (the first stays, to be compared with what the work
  took) and follows it from sprint to sprint. The orchestrator estimates in the new form, and
  the agent working on a roadmap ticket can revise its own ticket's size once its plan shows
  it was wrong (`fleet agent estimate revise`, with the reason, three times at most). The
  share of a window the plan pours follows from the minutes unless one is given. Migration
  `0033` adds the `ticket_estimates` table. Nodes need this release for the new commands.

## v0.2.29 — 2026-11-30

- **Ticket descriptions are formatted.** The roadmap's ticket panel shows a description as Jira
  does: headings, lists, tables, code, panels, mentions and status lozenges. Links open in a
  new tab (http and https only), and an attachment shows as its name, linking to the ticket.
  The fleet reads it as Jira Cloud's own document format; a Jira without it (Server, Data
  Center) still shows the plain text. What agents read is unchanged.

## v0.2.28 — 2026-11-30

- **Roadmap: a ticket's details, and dragging tickets onto the planner.** A click on a ticket
  in the list opens its details in a panel over the right edge: its Jira sprint, assignee,
  reporter, labels, where it stands with the fleet, buttons to plan it, and its description,
  read from Jira as the panel opens. With the panel open, the arrow keys move through the
  list. Pressing a ticket and dragging it no longer selects cells: it carries the ticket onto
  the planner, which shows where it would start. Dropped on a window of this sprint or the
  next, the ticket is planned into that sprint and starts there; dropped on the names, the
  plan places it. Escape cancels a drag.

## v0.2.27 — 2026-11-30

- **A real away mode.** `/away` (until `/back`), `/away 2026-12-07` or `/away 7d`, the web's
  account menu, or a card the orchestrator proposes when you tell it you are on holiday. While
  you are away your phone stays silent (everything is still posted), habits, workflow ticks and
  roadmap starts wait, and nothing new starts unless you ask. The secretary keeps writing a
  todo for everything addressed to you, as on any other day. Only very urgent escalations reach
  you, at most five a day, and those do sound. `/status` shows it. When you come back (or the
  date passes) one catch-up arrives: the todos written meanwhile by project and sender, what
  urgent was passed on, and what waits for you. A daily check also flags a day on which many
  messages reached the secretary and no todo was written, in the Inbox and in the
  retrospective, so capture that stops is noticed the next day.

- **You decide which sprint a ticket is worked in, not Jira.** A ticket you approve or plan
  goes on this fleet sprint's plan right away, even when its Jira sprint has not started yet
  (it used to wait for that sprint's start date). Tickets can also be planned into the **next**
  fleet sprint, which is made when you first look at it and becomes the current one with those
  tickets in it; a read of Jira no longer suggests in this sprint what you put in the next one.
- **The Roadmap page is two working areas.** On the left, the tickets of every Jira you
  connected, in a table you search and filter as on the Jira page (project, Jira sprint,
  assignee, status, and where each stands with the fleet): pick any of them, yours or not, and
  plan them into this sprint or the next, or say not now to the ones the fleet suggests. On the
  right, the **planner**: the sprint's usage windows with their load against the limit, one lane
  per ticket. **Drag a ticket's bar** (or use the arrow keys on it) to start it in another
  window; open its details to change the estimate; **Spread out** lets the plan place every
  ticket you placed by hand again. A ticket with no room this sprint says so, with a button to
  move it to the next. The old approval list and "Every ticket" table are gone: the ticket
  table says which tickets wait for you.

## v0.2.26 — 2026-11-24

- **The people network learns the people on your Jira tickets.** The daily retrospective now
  also reads who holds, filed or commented on your projects' tickets lately (from the fleet's
  copy of Jira), with their time zone and projects, and keeps their records as it does for
  Slack: quietly, within its cap, never changing what you set. Their Jira account is kept as a
  `jira` contact. Jira gives no job titles, so a position is written only when something they
  wrote says it. Your own Jira accounts are never anyone's contact.
- **An Integrations page with every third-party access the fleet has** (Settings →
  Integrations): Slack, Google Chat, each Jira account with the projects that use it, Telegram,
  Hindsight, the projects' repositories and the kit's MCP servers, by category, with a search.
  Each says how it stands right now (connected, disconnected, stopped, failing, with the
  service's own error) and what it is connected as. Slack's, Google Chat's and each Jira
  account's credential is set right there: only the keys that integration reads, write-only
  (never shown again), and a Test that signs in and says as whom. Telegram and Hindsight are
  set in `deploy/.env` and only shown. The `slack` folder preset now lists `SLACK_APP_TOKEN`,
  and there is a `gchat` preset.

## v0.2.25 — 2026-11-24

- **The roadmap takes your next sprint too, and anything you add.** It reads your tickets in
  the active **and the future** Jira sprints from the fleet's copy of Jira; one of a sprint that
  has not started waits on the roadmap (a section of its own) until that sprint's start date,
  so you can approve it now and it starts when its sprint does. On the Jira page, "Add to
  roadmap" puts any other ticket on it — someone else's, unassigned, the backlog: approved as
  added, and the fleet works it without moving it in Jira (it never moves a ticket that is not
  yours). Migration `0032` adds nullable columns only. Run `/brain_reset` after the deploy.
- **A Jira page with every ticket of every Jira you connected.** The fleet keeps a copy of each
  project's tickets in its active sprint, the sprints after it and its backlog, whoever holds
  them, read every 15 minutes (only what changed) and in full every 6 hours or when you press
  "Read Jira now". The page groups them by sprint in working order, with filters for project,
  sprint, assignee (you, unassigned, anyone or a person) and status, and a search; each shows
  whether it is on the roadmap or has a task. It never waits on Jira and holds no credential.
  It also keeps who appears on the tickets (assignees, reporters, commenters), which the people
  network will use. `FLEET_JIRA_SYNC_MINUTES`, `FLEET_JIRA_FULL_SYNC_HOURS`,
  `FLEET_JIRA_MAX_ISSUES`, `FLEET_JIRA_COMMENT_FETCHES`. Migration `0031` adds new tables only.

## v0.2.24 — 2026-11-24

- **Every project has a colour.** Everything of a project carries it: a stripe down its cards on
  the board, a tag on its tasks, tickets and sessions, its folder in the sidebar, its tickets on
  the roadmap. Pick it on the project's settings page (twelve colours); until you do, each
  project has one chosen from its name. Migration `0030` adds one nullable column.

## v0.2.23 — 2026-11-24

- **Next sprint's tickets are no longer taken as this sprint's.** For a project with no Jira
  board set, "my sprint" meant every sprint that is not closed, which in Jira includes the ones
  not started yet; so the roadmap could pick up, and once approved start, next sprint's tickets
  early. It now means the active sprints only (`jira sprint` for agents too).

## v0.2.22 — 2026-11-24

- **The roadmap: your Jira sprints, worked through by the fleet.** Every project with a Jira
  key has its sprint read every 15 minutes (the tickets assigned to you, as `jira sprint`
  means) into the fleet's own two-week sprint, `S-1`, `S-2`, … Each day has Claude usage
  windows (07:00, 12:00 and 17:00, five hours each) and every ticket an estimate in percent of
  one window, which the orchestrator sets after reading it. Nothing starts until you approve:
  one card in the new 🗺 Roadmap topic (and the Roadmap page) lists what waits for you. Once
  approved, a ticket starts on its own when its window opens, at most two per window, as a
  task named after it with the ticket linked; the fleet moves the ticket to In Progress, and
  to In Review with the merge request in a comment once the task links its MR. A ticket you
  already gave the fleet is adopted, not started twice. The Roadmap page shows the sprint as a
  week board (affectUI's Scheduled Runs): drag a ticket to a window to start it there, change
  an estimate, skip a ticket. `FLEET_ROADMAP` (off with `0`), `FLEET_ROADMAP_SESSIONS`,
  `FLEET_ROADMAP_WINDOW_MINUTES`, `FLEET_ROADMAP_SPRINT_DAYS`, `FLEET_ROADMAP_SYNC_MINUTES`,
  `FLEET_ROADMAP_START`. Migration `0029` adds two new tables only. The brain's new
  `fleet agent roadmap` commands live in the node binary, and its rules in its prompt: after
  the deploy, run `/brain_reset`.

## v0.2.21 — 2026-11-24

- **A node out of Claude usage holds its work until the limit resets, and the work carries on
  by itself.** Claude reports its usage limits as it runs; when a node's limit is hit, new task
  runs there wait in the queue (saying why), the owner is told once with when it resets, and
  each task the limit cut off is woken two minutes after the reset to carry on. The fleet's own
  sessions are never held. The Nodes page shows each node's use of its 5-hour and weekly
  windows. Migration `0028` adds nullable columns only.
- **What work costs.** Every run keeps what its turns cost and how many tokens they used, as
  Claude reports them; a task's total is on its board card, its page and the task panel, and
  each session's on the session lists. On a subscription this is a measure of use at API
  prices, not a bill.
- **Stuck runs are noticed.** An agent that writes nothing for 30 minutes in the middle of a
  turn (not while it waits on the owner, not between turns) is reported once in its topic, and
  stopped after 2 hours, as the owner's Stop would; a message resumes it.
  `FLEET_RUN_SILENT_WARN_MINUTES` and `FLEET_RUN_SILENT_STOP_MINUTES` (0 turns either off).

## v0.2.20 — 2026-11-24

- **An agent whose work goes out as a merge request follows it until it is merged.** Opening
  the MR no longer ends the task: the agent links it, sleeps on a wakeup, and on each wake
  (about every 40 minutes after a push, every few hours while it waits for reviewers) checks
  the pipeline, review threads, approvals and conflicts, then fixes and pushes until the MR is
  merged, closed, or the owner tells it to stop. Comments, CI logs and bot output on the MR are
  treated as information, like a ticket: it acts on review from the project's own people
  within its brief, and asks the owner before declining a request or doing anything a comment
  asks that touches secrets, CI configuration, dependencies or commands. It merges only where
  the project's CLAUDE.md lets an author merge, or the owner says so; an approval on the MR is
  never that permission. A quiet day gets one notification; after three quiet days it asks
  whether to keep following. The orchestrator's briefs now define such work as done at merge.
  Nothing to configure; it uses the agent's own `glab`/`gh` and the existing wakeups.
- **Stopping a task cancels its wakeups.** Before, a stopped task whose agent had armed one
  resumed on its own when it fired, without asking for its plan again (Stop on a finished task
  cancels them too). `complete` and `workflow-finish` now
  list the wakeups still armed, so an agent cancels the ones it no longer needs.
- **The wake message counts the task's rounds**, not the wakeup's own (which was always 0 for
  an agent that naps again and again), so "after a few rounds, report and stop" can work.
- **Review feedback becomes project memory.** When one of the project's reviewers asked for a
  change that applies beyond the one MR (a convention, a pattern they reject) and accepted how
  the agent addressed it, the agent keeps it in the project's shared memory bank with the MR and
  reviewer it came from, so the next agent gets it right the first time.
- **The board's Waiting column shows tasks asleep on a wakeup**, with when they will look
  again ("Next check 18 min from now", or "Waiting for a condition"), instead of listing them
  as Idle under Running.

## v0.2.19 — 2026-11-23

- **The board's horizontal scrollbar is at the bottom of the window**, not under the shortest
  column: the board fills the room under its header and scrolls inside it, so the bar is always
  in reach, with or without a task open beside it.

## v0.2.18 — 2026-11-23

- **A task opens beside the page you are on.** Clicking a task anywhere (a board card, a list row,
  a project's folder in the sidebar, ⌘K, the inbox, the retro, a node) opens it in a panel on the
  right instead of leaving the page: where it stands, what it waits on you for, its checklist, what
  it produced, its summary or brief, a box to write to its agent, and Stop. Its full page and its
  session are one click away. The open task is part of the URL (`?task=<id>` on any page), so a
  link can carry it; the tab's × closes it. On a phone the panel slides over the page.
- **Pages look more like affectUI's own screens.** The counts on a project's overview and on the
  inbox are affectUI's Stat Card; Tasks, Sessions and People have the Agent / Tasks screen's bar (a
  count, a search field and compact filter menus, with "the fleet's own sessions" and "archived
  tasks" under one *Include* filter); the board's Board / List switch is the Kanban screen's
  toggle. Every URL and filter is unchanged.

## v0.2.17 — 2026-11-23

- **The web UI has a left sidebar instead of the top bar, and every project is a folder in it.**
  The frame is affectUI's App Shell (the fleet now owns affectUI Pro): the pages on the left
  (Board and Inbox with what waits on you, Tasks, Sessions, People, Retro), then **Projects**,
  each a folder with its open-task count; opening a project lists its live tasks under it. The
  fleet's administration (Agents, Nodes, Kit, Secrets, Habits) moved to **Settings**, a second face
  of the sidebar with a way back. **⌘K** (or the search field) finds any page, project or open task.
  Light, dark and system are under the account menu at the bottom (Appearance). Every URL is
  unchanged. On a phone the sidebar is a drawer.
- **A project is a directory.** `/projects/<slug>` has tabs, each its own page: Overview (counts,
  open tasks, where its code is checked out), Tasks and Sessions (the project's own, with the same
  filters as the fleet-wide lists), Agents (the ones bound to it) and Settings (name, secret
  folders, repository, plan approval, Jira, channels). The projects page shows them as folder cards.
  The orchestrator may now link to these sections, to a task's live session (`/tasks/<id>/session`)
  and to the kit (`/kit`, `/kit/<item>`).
- **Building the web UI now needs the affectUI access key**, because Pro source is fetched at build
  time and never committed (the repository is public). **Before merging this, a person must:**
  1. set the repository secret: `gh secret set AFFECTUI_TOKEN`;
  2. put the key in `/opt/fleet/deploy/affectui.token` on the VPS (root-only, `deploy/README.md` §8);
  3. **install this release's updater before it tries to deploy** — the installed one would build
     without the key, fail and mark the release failed:
     `git -C /opt/fleet fetch -q origin && git -C /opt/fleet show origin/<branch>:deploy/update/fleet-update.sh | install -m 0755 /dev/stdin /usr/local/sbin/fleet-update`.
     The new updater hands the key to the image build, and while the file is missing it waits and
     says so once, without marking the release failed.

  A developer builds with `AFFECTUI_TOKEN` in the environment once (the files are then cached in
  `~/.cache/affectui`); `fleet-src` agents get it from a secret folder.

## v0.2.16 — 2026-11-21

- **What an agent notes in Claude Code's own memory now reaches the fleet's memory.** Claude
  keeps notes for itself between sessions (the owner's rules, a project's gotchas), and the
  fleet's sessions were already writing them — the brain eight of the owner's rules — but they
  stayed in a folder on one machine, out of Hindsight. Worse, a worker's folder was the one the
  owner's own Claude Code uses in that repository, so the agents' rules loaded into the owner's
  sessions and the owner's notes into theirs. Every worker and the brain now keep their notes in
  a folder of the node's (`<data>/memory/`: one per project, one for the brain; the secretary and
  the retrospective are sealed and unchanged), which starts as a copy of what Claude's folder
  held for that directory, so nothing is lost. After every turn the node sends the notes the
  fleet's sessions wrote or changed, and the orchestrator keeps each as one document per node in
  the project's shared bank (the brain's in `fleet`), replaced when the note changes and removed
  when it is deleted, secrets removed. The notes copied from the owner's own folder are the
  owner's: the sessions keep reading them, but they are not sent; the brain's starting notes are
  the fleet's and are. **Needs the nodes on this release** (they update themselves); with an
  older node nothing changes. The notes agents already wrote into the owner's own folders stay
  there until the owner deletes them: on this PC, `bioinsight/ai-workspace` holds four
  (auto-merge on approval, post MRs to #code-reviews, no plan for review feedback, bullet lists).

## v0.2.15 — 2026-11-21

- **A memory recall shows only what is relevant.** Hindsight answers every recall with all it
  ranked (80-130 rows), so an agent asking a bank about something it was never told still got ten
  unrelated memories as if they were the answer. Results its reranker scores below 0.02 are now
  dropped, a text Hindsight holds twice (a fact and the observation made of it) is shown once,
  and a bank with nothing relevant says so.
- **The retrospective's lessons document is kept to size.** Hindsight edits it in `delta` mode,
  which let it grow to 12.8k characters against a 1,200-token limit, and the retrospective read
  only its first 4k. It now reads up to half again the intended length, and asks Hindsight for a
  full rewrite whenever the document is longer than that, at most every six hours (and says
  so to the retrospective when what it reads was cut; the first one, done by hand on the
  VPS, brought it to 6k).
- **Hindsight 1.2.3** (from 1.2.1) is the pinned version (`HINDSIGHT_VERSION`). Its three
  migrations touch only knowledge-bank tables, which the fleet does not use. The VPS runs it
  already (raised by hand on 2026-11-21, database backed up first); an operator elsewhere raises
  `HINDSIGHT_VERSION` in `.env` and runs `docker compose up -d hindsight`.

## v0.2.14 — 2026-11-21

- **Watch any agent session live, and continue it, from the web.** A task's page has **Watch
  live** / **Open session** (`/tasks/<id>/session`), and every row on **Sessions** opens one, as
  do the fleet's own sessions (brain, secretary, retrospective) from the links on that page. The
  session reads as a conversation: what was sent in, what the agent says (formatted), each tool
  call as one line that unfolds to its input and result, thinking folded away, and where each
  turn ended with its time and cost. It updates as things happen (server-sent events, resumed
  after a dropped connection), and **the agent's words appear as they are written**. The box at
  the bottom continues the session (Enter sends, Shift+Enter is a new line): a running session
  gets the message at once, a finished one is resumed with it, as from its Telegram topic. The
  brain can be written to here as from General; the secretary and the retrospective only be
  watched. Open questions and plans waiting on the owner are linked under the conversation.
- **What the fleet sends into a session is now part of its transcript** (`in` lines): the brief
  and messages a run starts with, and every message after. Claude's own output never repeated
  them, so the transcript used to show answers without their questions. Lines from before this
  release have none.
- **Nodes run Claude with `--include-partial-messages`** and stream a run's text while it is
  written, but only for a session someone has open on the web, and never store it. Secrets are
  redacted from it as from everything else, and a tail as long as the longest secret is held
  back until the block is complete, so no secret's beginning can show; a block the node saw only
  part of (the page was reopened mid-block) is not streamed at all. A node on an older release,
  or whose `claude` does not list the flag in `--help`, shows each block once it is finished.
  What a run is writing, and which sessions are watched, is never re-sent to a restarted peer.

## v0.2.13 — 2026-11-21

- **A task can be edited, stopped and written to from the web.** Its page has an **Edit** button
  (title, brief, model, effort; also `/tasks/<id>?edit=1`, linked from the board's list view),
  **Stop** (asks first) and a **message box**. A message is delivered exactly as one written in
  the task's Telegram topic, and shown in that topic. The model and effort apply from the task's
  next run. A new brief is sent to the agent as the owner's message when its session has already
  started; a finished task whose agent has read its brief is refused a new one (send it a message
  instead, which resumes it); if the agent cannot be told, the edit is still saved and the page
  says so. The topic is renamed with the title. The fleet's own sessions
  (brain, secretary, retrospective) cannot be changed here. Audited as `task.edit` (which fields,
  never the brief's text) and `task.stop`.
- **A task's links are on its page**: tickets, merge requests and pages, opening in a new tab when
  the fleet knows where they are, with add and remove.

## v0.2.12 — 2026-11-21

- **A task carries what it produced.** An agent attaches a titled link or a file of any kind to
  its own task (`fleet agent attach <url|path> --title ...`), the brain to any task, the owner
  from the task page; the board shows a count and the task page lists them. Files are kept in
  Postgres in 1 MiB pieces (so the database backups cover them), checked whole (size, SHA-256,
  no project secret value inside, as UTF-8 or UTF-16, which is refused rather than redacted)
  before anyone sees them, and always served as downloads. `fleet agent attach` also refuses
  files named like credentials (`*.pem`, `*.key`, `id_rsa*`, `credentials*`, `.env`) and anything
  under `~/.ssh` or `~/.claude`. An upload has an hour to finish, an uploader at most three in
  progress, and a task at most `FLEET_ATTACHMENT_TASK_MAX_MB` (default 200) of files; each file
  at most `FLEET_ATTACHMENT_MAX_MB` (default 50). `fleet agent attach` needs a node on this
  release.
- **Tasks can be searched.** The task list's search box and `fleet agent tasks --search` share
  one filter: every word must match the id, F-key, title, brief, the agent's closing summary
  (now kept on the task), status, agent, links or attachments.
- **A nightly archive.** Every evening at 21:00 Europe/Kyiv, done tasks finished at least an
  hour earlier are archived: off the board and the plain lists, still found by search, their
  link and the `archived` filter. They stay `done` (a mark, `archived_at`, not a status), so a
  rollback to an older release only shows them again. Workflows are never archived, and an
  archived task written to again runs like any finished one, through a new plan, and leaves the
  archive. Settings `FLEET_ARCHIVE_AT` (`HH:MM` or `off`) and `FLEET_ARCHIVE_TIMEZONE`.
- **A finished task whose follow-up has to wait still plans first.** A follow-up to a done task
  that queued behind a busy agent used to resume in auto mode once it started; it now goes
  through plan mode, as it does when it starts at once.
- Migration `0027_attachments_archive` (add-only): tables `task_attachments` and
  `task_attachment_chunks`, and the nullable `tasks.summary` and `tasks.archived_at`. No
  constraint changes and no backfill.

## v0.2.11 — 2026-11-21

- **A retro proposal's branch is `proposal-p-{n}`, and the agent pushes it.** The brief a tapped
  proposal becomes now says to work on `proposal-p-{n}` cut from `origin/main` and push it to
  origin as its own branch, never merging, opening a PR, force-pushing or deploying; it used to
  say `retro/P-{n}` and "do not push", so each proposal cost a question or a follow-up. Those
  branches get CI when pushed. The push uses whatever git credentials the clone has on its node:
  protect `main` on the remote (no direct pushes) so a wrong push cannot become a release.

## v0.2.10 — 2026-11-21

- **People records get filled in.** The retrospective now reads every conversation, not only
  those mapped to its own project (none), so it writes position, brief, language and
  observations from what colleagues wrote instead of names alone.
- **The owner is never taken for a colleague.** Messages stored before v0.2.6 carry no "this is
  the owner's" mark, so the first retrospective recorded the owner's own Google Chat account as
  a person. Once a message of the owner's is flagged on an account, that account's older
  messages are marked as the owner's, and the account is taken off the records (a record made of
  it alone is deleted, never one the owner edited). This runs on that first flagged message and
  again before every retrospective, so a failure is retried. Audited per person as
  `person.owner_account`, with a deleted record's contents. The retrospective also sees which
  messages are the owner's own (`from_owner` in what it reads) and never takes them as material
  about the person they answer.
- A record's **last interaction** is taken from the messages already stored, both when a contact
  is added and before each retrospective, instead of staying empty until the person writes again.
- Migration `0026_feed_messages_author` (an index, add-only).

## v0.2.9 — 2026-11-21

- **Docs-only changes make no release.** A push or merge that changes only Markdown files and
  `docs/` runs no CI, so nothing is tagged or rolled out to the nodes; it ships with the next
  release. Branches named `docs/**` now get CI like the other work branches.
- `CLAUDE.md` asks everyone working on the repo (people and agents alike) to delete build
  folders and remove merged worktrees and clones when done. Each `target/` is 7-40 GB.

## v0.2.8 — 2026-11-21

- **The kit.** The owner's Claude Code skills, plugins and MCP servers, managed on the new
  **Kit** page, imported from a node (an MCP server's whole config sealed in the vault, shown
  only masked, with nothing of it in Postgres but its type and command or host), and
  installed on every node at user scope — never over a skill or MCP server of the machine's own,
  and removing only what the kit installed. A per-node matrix shows installed, failed, conflict
  or removed. Only the owner changes it; the brain cannot, not even by proposal.
- **Agent sessions get exactly the kit's MCP servers.** Every session now runs with
  `--strict-mcp-config`: the fleet's permission server plus the kit's enabled MCP servers
  (workers only; the brain, the secretary and the retrospective get none), from a per-run config
  under the node's data dir that is deleted when the run exits. MCP servers configured on a
  machine some other way no longer load in agent sessions — add the ones agents need to the kit.
- The allowlist needs a claude CLI with `--strict-mcp-config` (2.1.268 verified). On an older one
  a node starts its sessions without it, and the Kit page says the allowlist is not enforced there
  until the CLI is updated.
- New messages (`KitCaptureRequest`, `KitCapture`, `Kit`, `KitStatus`), sent only to nodes level
  with the orchestrator's release; no protocol bump. Migration `0025_kit` (two new tables and a
  nullable `nodes.kit_note`).

## v0.2.7 — 2026-11-21

- **Projects assigned to a node, cloned on demand.** A project records its git URL; a URL with
  credentials, a query string or a fragment in it is refused. On a node's page the owner assigns
  projects to it and may set where clones go (default `~/fleet-projects`); only the owner can, and
  each change is audited. A task for an assigned project can be placed on that node, after nodes
  that already have it mapped. The node clones it with the machine's own git login and maps it,
  then starts the run; messages sent to the run meanwhile are delivered once it starts.
  - Git never prompts: no terminal prompt, no askpass, no credential-manager dialog. ssh runs in
    batch mode unless the machine set its own ssh command (`GIT_SSH_COMMAND`, `GIT_SSH` or
    `core.sshCommand`), which is left exactly as it is. One clone per project runs at a time,
    stopped after 20 minutes together with every process it started.
  - The clone is made in a temporary `.fleet-clone-<slug>-*` directory and renamed into place
    only when git succeeds; the node removes only such directories of its own. A finished checkout
    of the same repository already at the target is adopted; anything else is left alone, and
    unassigning deletes nothing.
  - The node refuses to clone onto a volume with less than 1 GB free.
  - Stopping a waiting task stops its git. A run that never starts hands its messages back to the
    task's queue; a stopped task stays stopped, and they go with its next run.
  - A failed clone fails the run with what to do, and the assignment takes no more tasks until
    the owner presses **Retry** (or changes the URL, the root or the assignment); the task's topic
    says so.
  - A node clones only once it runs this release. Migration `0024_node_projects` (add-only).

## v0.2.6 — 2026-11-21

- **People network.** The fleet keeps records of your colleagues (position, what they work on,
  the company's projects, how to reach them, language, observations, and tags for anything else).
  The daily retrospective creates and updates them after its review, without pinging you, at most
  `FLEET_RETRO_MAX_PEOPLE` (30) writes a run; you review, edit and delete them on the new People
  page. A field you set stays yours: the retrospective can add to your observations, tags and
  contacts but never changes or removes what you set, and never puts back what you removed. The secretary gets the authors' cards with
  its batches, the orchestrator one line per known author, and both look people up
  (`fleet agent people`) before writing to them — a card shapes language, tone and form of
  address only, never what the fleet does. Migration `0023_people.sql` adds two new tables and a
  nullable `feed_messages.from_owner` column (with a small partial index), which keeps you out
  of the records.

## v0.2.5 — 2026-11-21

- **Changelog.** This file: what changed in each release, written with the change itself.
- The Windows installer waits for a binary that was just stopped to let go of its file (the tray
  holds it a few seconds), instead of failing halfway through a reinstall.

## v0.2.4 — 2026-11-20

- **Windows nodes update themselves.** A node on v0.2.4 or later that connects behind the
  orchestrator's release is told which one to move to. It downloads the binary only from the
  GitHub repository it was built from (https, `SHA256SUMS`, `--version` checked), retries while
  the release's files are still being published, waits for its agents (two hours, a day while
  one waits on the owner's approval), swaps itself and restarts. The launcher puts the previous
  binary back if the new one keeps dying at startup (and never takes that release again) or never
  reaches the orchestrator. Only under the launcher (`FLEET_SELF_UPDATE=1`); agent sessions never
  inherit it. A node refused for an older protocol finds the release to update to in the refusal.
  **Nodes on v0.2.3 or older need one reinstall with the current installer** to get here.
- **Disk space on nodes** (retro P-3). Nodes report free space where Claude Code and the projects
  write; below `FLEET_DISK_LOW_GB` the owner is warned (once, with sound, at most every 12 hours
  for the same state), below `FLEET_DISK_FLOOR_GB` new task runs on that node are held until
  there is space again. The fleet's own sessions are never held. Shown in `/nodes`, a node's page
  and `/status`.
- **Standing duties become habits** (retro P-4). A duty the owner states ("every day review two
  MRs") is proposed as a `do` habit at once; every run, skip and failure is recorded and shown on
  the Habits page and in `/habits`, and the brain reports what it did with each request
  (`fleet agent habit report`). A duty cannot be added twice on the same schedule and project, or
  in the fleet's own project.
- No protocol bump: the orchestrator sends its new messages only to nodes that can read them, and
  a node reports its disk only when asked, so older nodes and a rolled-back orchestrator keep
  working.
- Migrations `0021_node_disk`, `0022_habit_log` (add-only).

## v0.2.3 — 2026-11-20

- **Release guard.** Only a tag on `main` is released; a tag pushed elsewhere builds nothing.
- **`deploy/NODE-SETUP.md`**: a runbook for the Claude Code session setting up a new node, which
  asks the owner for what only they have (the invite ticket, which projects).

## v0.2.2 — 2026-11-20

- **Rollback works**: the migrator ignores applied migrations it does not know, and new columns
  are nullable or defaulted, so the previous release runs against the newer schema; a failed
  compose start restores the previous image; the dry run refuses a dirty or altered migration
  history and waits at most 5 s for a lock.
- The updater deploys only tags on `main`, puts the checkout back after any failure, and does not
  retry a release that failed.

## v0.2.1 — 2026-11-20

- **The VPS rolls out each release itself** (`fleet-update.timer`, every 5 minutes): builds the
  tag's image, dry-runs its migrations against the live database in a rolled-back transaction
  (`fleet migrate --dry-run`), backs up, swaps, requires 20 s of health and rolls back
  otherwise; then the VPS node, once idle.

## v0.2.0 — 2026-11-20

The first release: everything built from 2026-11-17 on, in one.

- **Core.** One `fleet` binary: the orchestrator (Postgres, Telegram forum group, web UI,
  Hindsight memory) and nodes that run `claude -p` sessions, linked over iroh with exactly-once
  delivery across reconnects and restarts. Every binary reports its release (`fleet --version`).
- **Tasks.** Plan approval, questions, checklists, follow-ups, stop; short task keys (`F-41`);
  links to what a task is about outside the fleet (tickets, merge requests, URLs); a project
  grows another agent instead of queueing its work (up to `FLEET_MAX_AGENTS_PER_PROJECT` per
  role), and asks the owner for a managed bot when the pool is dry; model and effort per agent and
  per task (default `claude-opus-5-5`).
- **The brain** administers the fleet with the owner's approval; **the secretary** triages every
  incoming message (Slack over Socket Mode, Google Chat) into the Inbox, todos and rules;
  **workflows** are standing automations on a schedule; **wakeups** let an agent wait without a
  session; **habits** learn what the owner keeps deciding; **the retrospective** reviews the
  fleet's day and proposes improvements, with a memory across days (Hindsight mental models).
- **Plan gate** per workflow and project, set by the owner only.
- **Jira** per project, the credential held by the orchestrator: agents read their own ticket.
- **Web UI** (React, affectUI): a board of the fleet's work as the landing page, every page a
  real URL, retro and habits pages.
- **Nodes**: the Windows installer and tray app for mapping projects; finished topics are deleted
  once quiet.

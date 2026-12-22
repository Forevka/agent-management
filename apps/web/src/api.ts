// The one place that talks to the orchestrator. Everything here mirrors
// crates/orchestrator/src/api.rs; if a shape changes there, it changes here.

/// A 401 is not an error to show in a toast: it means the session is gone and the whole app
/// should offer to sign in again. It is thrown as its own type so callers can tell.
export class Unauthorized extends Error {}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
  }
}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    // Same-origin, so the session cookie rides along; `SameSite=Strict` is what keeps anyone
    // else from doing this.
    credentials: 'same-origin',
    headers: init?.body ? { 'content-type': 'application/json' } : {},
  })
  if (res.status === 401) throw new Unauthorized('sign in again')
  const text = await res.text()
  // Every answer of ours is JSON, but not everything between here and the handler is ours: a
  // path the router refuses, or a proxy's error page, answers in plain text. Its words are the
  // error then, not a parse failure about an unexpected token.
  let body: Record<string, unknown> = {}
  try {
    body = text ? JSON.parse(text) : {}
  } catch {
    if (!res.ok) throw new ApiError(text.slice(0, 300) || `request failed (${res.status})`, res.status)
    throw new ApiError(`the server's answer was not JSON (${res.status})`, res.status)
  }
  if (!res.ok) {
    throw new ApiError(typeof body.error === 'string' ? body.error : `request failed (${res.status})`, res.status)
  }
  return body as T
}

export const get = <T,>(path: string) => call<T>(path)

/// Every mutation is `{op, body}`, as the server expects.
export const act = <T = { done: unknown },>(path: string, op: string, body: unknown = {}) =>
  call<T>(path, { method: 'POST', body: JSON.stringify({ op, body }) })

// ---------------------------------------------------------------- shapes

/// The kinds that hold a tool call open, where the agent's process really is stopped until the
/// owner answers. An item's `blocking` is not that: it means "the owner is needed", and an `ask`
/// or a proposal blocks nobody.
export const HOLDS_THE_AGENT = ['plan', 'question', 'permission']

export type Item = {
  id: number
  kind: string
  blocking: boolean
  project: string | null
  task: string | null
  agent: string | null
  created_at: string
  summary: string
  state?: string
  /// What the owner may see of the call behind the item, secrets redacted: the question, the
  /// questions, the plan or the proposed change, depending on the kind.
  payload?: Record<string, unknown>
  task_title?: string
  related?: Item[]
  /// An agent's request the owner put off (`snooze`): no reminder before this time.
  snoozed_until?: string | null
  /// Whether it can be snoozed, and closed as not needed (a plan cannot be closed).
  snoozable?: boolean
  closable?: boolean
  /** A questionnaire's saved draft (`op: 'draft'`), one entry per question; null before any. */
  draft?: (FormAnswer | null)[] | null
  /** A questionnaire's answer once sent: {form: FormAnswer[], decisions: number[], text, by},
   *  `form` and `decisions` one entry per question in the flat order. */
  answer?: unknown
}

// ---------------------------------------------------------------- refinement

/** One option of a questionnaire's question. */
export type QuestionOption = { label: string; description: string | null }

/** One question of a questionnaire: its why, 2 to 6 options, the one the agent recommends. */
export type Question = {
  text: string
  why: string | null
  options: QuestionOption[]
  /** An index into `options`. */
  recommended: number | null
  /** Pick several. */
  multi: boolean
}

/** A questionnaire (an item of kind `questionnaire`): one request of many questions, in sections.
 *  Questions are numbered across sections, section 1's first, and answered in that flat order. */
export type QuestionnairePayload = {
  title: string
  intro: string | null
  sections: { title: string; questions: Question[] }[]
}

/** The answer to one question: the options picked, by place, and the owner's own words. */
export type FormAnswer = { picks: number[]; text: string }

export type QuestionnaireItem = {
  id: number
  state: 'open' | 'answered' | 'cancelled' | string
  created_at: string
  payload: QuestionnairePayload
  draft: (FormAnswer | null)[] | null
  answer: unknown
}

export type RefineCardKind = 'ticket' | 'attachment' | 'item' | 'decision' | 'note' | 'area'

/** A card on a refinement board, its title resolved by the server. */
export type RefineCard = {
  id: number
  kind: RefineCardKind
  /** `BIOINS-6250`, `A-27`, `Q-304`, `D-3`; null for a note or an area. */
  ref: string | null
  title: string
  /** A note's text; a decision's answer. */
  body: string | null
  /** A ticket's status, an item's state, a decision's `current`/`superseded`, an attachment's kind. */
  state: string | null
  x: number
  y: number
  w: number
  h: number
  /** The area card it sits in. */
  area: number | null
  by: 'owner' | 'agent' | 'orchestrator' | string
  /** A ticket's Jira page; a link attachment's address. */
  url: string | null
  /** A ticket's project in the fleet, which its description is read through (it may be another than the task's). */
  project?: string | null
}

export type RefineMessage = { id: number; from_owner: boolean; text: string; at: string; round: number }

/** A decision (D-n): one answer to one question, kept as data. Changing one makes a new one that
 *  supersedes it. */
export type Decision = {
  id: number
  question: string
  answer: string
  option: string | null
  recommended: boolean
  by: string
  at: string
  item: number | null
  round: number | null
  superseded_by: number | null
  note: string | null
}

export type RefineRound = { n: number; started_at: string; item: number | null; finished_at: string | null }

/** `GET /api/refine/<task>`: a task's refinement board, its chat, rounds and decisions. */
export type Refine = {
  task: {
    id: string
    key: string
    title: string
    project: string
    kind: string | null
    status: string
    agent: string | null
    working: boolean
  }
  board: null | { state: 'open' | 'closed'; round: number; opened_at: string; closed_at: string | null }
  cards: RefineCard[]
  messages: RefineMessage[]
  rounds: RefineRound[]
  /** Newest first, superseded ones included. */
  decisions: Decision[]
  questionnaire: QuestionnaireItem | null
}

/** Where a task's or a feature's refinement stands, for the pages that offer Refine. */
export type RefineSummary = { state: 'open' | 'closed'; round: number; open_questions?: number }

/** One thing a task belongs to in somebody else's tracker. */
export type TaskLink = {
  id: number
  /** `jira`, `mr`, `pr`, `url`, or something newer the UI shows plainly. */
  kind: string
  /** How a person says it: `BIOINS-5068`, `!940`, `#482`, or the URL. */
  ref: string
  /** Where it is, when the fleet could work that out. */
  url: string | null
  added_by: string
}

/** Something a task produced: a titled link, or a file the orchestrator stores and serves. */
export type Attachment = {
  id: number
  /** `A-12`, as agents and the brain name it. */
  ref: string
  kind: 'url' | 'file'
  title: string
  url: string | null
  file_name: string | null
  mime: string | null
  size: number | null
  sha256: string | null
  added_by: string
  created_at: string
  /** Where a file downloads from (always as a download, never rendered). */
  download: string | null
}

export type Task = {
  /** The fleet's own short handle (`F-41`), which the owner names this task by. */
  key: string
  /** What this task is about outside the fleet: tickets, merge requests, pages. */
  links?: TaskLink[]
  /** What it produced: links and files, with titles. */
  attachments?: Attachment[]
  /** The agent's closing summary, once it finished. */
  summary?: string | null
  id: string
  project: string
  title: string
  status: string
  /** A session is live: a Claude process is open for it. */
  running: boolean
  /**
   * Its agent is at work this moment: a live session in the middle of a turn. Claude keeps a
   * session open after it answers, idle until the node closes it, so `running` alone is not this.
   */
  working?: boolean
  agent: string | null
  node: string | null
  session: string | null
  created_at: string
  updated_at: string
  /** When the nightly archive put this done task off the board; it is still `done`. */
  archived_at?: string | null
  sessions?: number
  brief?: string
  model?: string | null
  effort?: string | null
  run_id?: string | null
  topic_id?: number | null
  /** Its trigger settings, when the task is a workflow (`workflows`). */
  workflow?: Workflow | null
  /** What its runs have cost so far, all together; `null` before the first turn ended. */
  cost?: TaskCost | null
  /** The ticket it works on, with that ticket's estimate; `null` for a task with none. */
  ticket?: TaskTicket | null
  /** Whom it waits on outside the fleet, other than the owner; `null` while it waits on nobody. */
  external?: TaskExternal | null
  /** The Claude account its newest run signed in with; `null` while no project has an account. */
  account?: TaskAccount | null
  /** Its refinement board, if one was ever opened (`refine`); absent from an older server. */
  refine?: RefineSummary | null
}

/** Which Claude account a task runs under (`accounts`): its label, in the account's hue, and
 *  whether that is its project's fallback rather than its primary. */
export type TaskAccount = {
  /** null for an account removed since the run. */
  name: string | null
  label: string
  color: string
  fallback: boolean
  /** `ran` (its newest run's account), `next` (no run yet: what it would start under), `before`
   *  (its newest run predates accounts: the node's own login) or `removed` (that account is gone).
   *  Absent from an older server. */
  run?: 'ran' | 'next' | 'before' | 'removed'
}

/** A Claude account (`accounts::list_json`): never its token, only whether one is set. */
export type ClaudeAccount = {
  id: number
  name: string
  /** `personal` (the node's own login), `token` (claude setup-token) or `api_key`. */
  kind: 'personal' | 'token' | 'api_key'
  label: string
  color: string
  has_secret: boolean
  /** `ok`, `failing` (it refused a run) or `disabled`. */
  state: 'ok' | 'failing' | 'disabled'
  /** Out of usage (or of API credit) until then. */
  limited_until: string | null
  limited_why: 'usage' | 'credit' | null
  last_error: string | null
  five_hour: number | null
  seven_day: number | null
  usage_at: string | null
  /** Its own roadmap windows ("07:00,12:00"), or null for the fleet's. */
  sessions: string | null
  window_minutes: number | null
  primary_of: string[]
  fallback_of: string[]
}

export type ClaudeAccounts = { accounts: ClaudeAccount[]; colors: string[] }

/** A workflow's settings (`workflows::info`): a schedule preset or on-demand, paused or not, and who
 * approves its plans. */
export type Workflow = {
  schedule: string | null
  enabled: boolean
  plan_gate: 'owner' | 'auto'
  last_run_at: string | null
  says: string
  schedules: { code: string; label: string }[]
}

/** What an open task waits on outside the fleet: a teammate's review, a BA, a reply. Set by its
 *  agent, the orchestrator or the owner, or `inferred` (a linked merge request nobody works on). */
export type TaskExternal = {
  kind: string
  /** Short and generic, for a card: "On CR", "BA needed". */
  label: string
  /** Whom and what for. */
  note: string
  /** `owner`, `orchestrator` or an agent's id; `null` when inferred. */
  by: string | null
  since: string
  inferred: boolean
}

/** A kind of wait the owner can choose, as the server lists it. */
export type ExternalKind = { kind: string; label: string; hint: string }

/** A task's ticket (the roadmap's, else a Jira link of its own project), its estimate and its
 *  latest ask for one, and what the task's work has taken so far, measured as `Actual` is. */
export type TaskTicket = {
  project: string
  key: string
  estimate: Estimate | null
  estimate_request: EstimateRequest | null
  progress: { tokens: number; active_minutes: number | null } | null
}

/** What a task's runs cost: dollars at API prices, every kind of token, turns. */
export type TaskCost = { usd: number; tokens: number; turns: number }

/** A node's Claude usage, from Claude's last word on it. Shares are 0..1. */
export type ClaudeUsage = {
  at: string | null
  status: string | null
  five_hour: number | null
  seven_day: number | null
  /** Until when it is out of usage: new task runs there wait. */
  limited_until: string | null
}

/// A session is one agent process the fleet started. The fleet-wide list carries the task and
/// project it belonged to; a task's own list leaves those out, because they are the page.
export type Session = {
  run_id: string
  task?: string
  project?: string
  agent?: string | null
  node: string | null
  session: string | null
  status: string
  outcome: string | null
  started_at: string
  ended_at: string | null
  title?: string | null
  /** What it cost at API prices, once a turn ended. */
  cost_usd?: number | null
  /** The Claude account it signed in with (`null`: the node's own login). */
  account?: string | null
}

export type Node = {
  id: string
  name: string
  os: string
  version: string
  online: boolean
  last_seen: string | null
  command: string[]
  auth_mode: string
  has_auth_secret: boolean
  max_agents: number
  running: string[]
  projects: { project: string; path: string }[]
  /** Free space where its sessions write; `null` before the node's first report. */
  disk: NodeDisk | null
  claude_usage?: ClaudeUsage
  /** Where it clones assigned projects; `null` for its default, `~/fleet-projects`. */
  projects_root: string | null
  known_projects?: { slug: string; name: string; repo_url: string | null }[]
  /** The projects the owner assigned to it, and how each stands there. */
  assignments?: NodeAssignment[]
  /** Whether it reads assignments: an older node clones nothing until it has updated. */
  reads_assignments?: boolean
  sessions?: { run_id: string; task: string; started_at: string; status: string }[]
}

/**
 * How an assigned project stands on its node: mapped (`path`), being cloned, failed (`detail`
 * says why), waiting for a task to need it, without a repository URL, or on a node that must
 * update before it clones anything.
 */
export type AssignmentStatus = 'mapped' | 'cloning' | 'failed' | 'waiting' | 'no_url' | 'node_behind'

export type NodeAssignment = {
  project: string
  name: string
  node_id: string
  node: string
  online: boolean
  repo_url: string | null
  status: AssignmentStatus
  path: string | null
  state: string | null
  detail: string | null
  assigned_at: string
}

/** `low` warned the owner; `full` holds new task runs on the node until space is freed. */
export type DiskState = 'ok' | 'low' | 'full'

export type NodeDisk = {
  state: DiskState
  at: string | null
  claude_dir: string
  /** Bytes free on the fullest volume the fleet writes to. */
  least_free: number | null
  volumes: { volume: string; free: number; total: number; claude_dir: boolean; projects: string[] }[]
  biggest: { name: string; bytes: number }[]
}

/** `3.2 GB`, `512 MB`, as the orchestrator writes sizes. */
export function formatBytes(n: number): string {
  const gb = 1024 ** 3
  return n >= gb ? `${(n / gb).toFixed(1)} GB` : `${Math.round(n / 1024 ** 2)} MB`
}

/** One card on the board: a task, plus what the card shows, so the page runs no query itself. */
export type BoardTask = Task & {
  brief: string
  sessions: number
  milestones: number
  milestones_done: number
  /** When the state the card shows began, for the duration it counts up. */
  since: string
  /** What this task wants from the owner, if anything. The blocking item wins. */
  needs_you: { id: number; kind: string; blocking: boolean; since: string } | null
  /** Its agent is asleep until a wakeup: the next timer, if any, and whether it also waits on a condition. */
  wakeup: { at: string | null; condition: boolean } | null
}

export type Overview = {
  items: Item[]
  tasks: Task[]
  nodes: Node[]
  /** `color` is one of the project palette's names (`--fx-hue-<color>`). */
  /** `running`: tasks with a session open; `working`: those whose agent is at work right now. */
  projects: { slug: string; name: string; open: number; running: number; working?: number; total: number; color: string }[]
  todos_open: number
  sessions_today: number
  /** This orchestrator's release (`v0.2.17`; `0.1.0-dev` for a hand build). */
  release?: string
  /** The owner's away setting while it holds: pings silent, new work held, todos still captured. */
  away?: { since: string; until: string | null } | null
}

/// A project as the detail endpoint describes it, where `jira` is the full mapping.
export type Project = {
  slug: string
  name: string
  description: string
  folders?: string[]
  jira?: { key: string | null; board: number | null; credential_folder: string | null }
  /// Who approves plans of its tasks that are not workflows (a workflow has its own, on its card).
  plan_gate?: 'owner' | 'auto'
  /// Where its code lives, for the nodes it is assigned to that clone it.
  repo_url?: string | null
  /// Its colour (a palette name), and whether the owner chose it or it is the slug's default.
  color?: string
  color_set?: boolean
  /// Its rolling planning horizon in days (1 to 60); null when roadmap planning is off for it.
  roadmap_days?: number | null
  /// The days it gets when switched on (the server's `FLEET_ROADMAP_DAYS`).
  roadmap_default_days?: number
}

/// A row of the project list, which is the brain's `admin_read` shape: here `jira` is just the
/// project key, or null. Deliberately a separate type — the two endpoints really do differ.
export type ProjectRow = {
  slug: string
  name: string
  description: string
  nodes: { node: string; online: boolean }[]
  open_tasks: number
  jira: string | null
  color: string
}

export type ProjectDetail = {
  project: Project
  folders: { id: number; name: string; bound: boolean }[]
  channels: { source: string; channel_id: string; name: string; triage: boolean }[]
  nodes: { id: string; name: string; online: boolean; path: string | null }[]
  /** The nodes it is assigned to (cloned there on demand), and how it stands on each. */
  assigned?: NodeAssignment[]
  tasks: Task[]
  /** Every open task (not done, stopped or failed), however old; `tasks` is only the latest. */
  open?: Task[]
  sessions: number
  open_tasks: number
  /** Which Claude accounts its work runs under (absent from an older server). */
  claude?: { primary: number; fallback: number | null; accounts: ClaudeAccount[] }
}

export type Todo = {
  id: number
  title: string
  detail: string
  refs: string[]
  status: string
  created_by: string
  created_at: string
  updated_at: string
  due: string | null
  workflow: string | null
  /** Who settled it (null while open), and why, when the secretary did. */
  settled_by: string | null
  settled_why: string | null
}

export type Inbox = {
  todos: Todo[]
  rules: { id: number; text: string; active: boolean; source: string; cited: string | null; created_at: string }[]
  triage: { at: string; refs: string[]; decision: string; note: string }[]
  stats: { pending: number; batches_today: number; messages_today: number }
  /// How long messages wait for the secretary: in force, and what the configuration says.
  batching: Batching
  batching_default: Batching
  batching_own: boolean
}

export type Batching = { quiet_secs: number; max_wait_secs: number; channel_secs: number; channel_size: number }

/// The daily retrospective: what the fleet concluded about its own days, and what it proposes
/// doing about it. `detail` is a session's own prose — rendered as text, never as markup.
/// One third-party access (see `integrations.rs`). Keys say whether they are set, never a value.
export type Integration = {
  id: string
  kind: 'slack' | 'gchat' | 'gcal' | 'jira' | 'telegram' | 'hindsight' | 'repo' | 'mcp' | string
  category: 'messaging' | 'trackers' | 'calendar' | 'code' | 'memory' | 'mcp' | string
  name: string
  description: string
  folder?: string
  editable: boolean
  /** A Jira folder a project hands its agents: not edited from this page. */
  bound?: boolean
  configured: boolean
  keys: { key: string; set: boolean; required: boolean }[]
  status: { state: string; detail?: string | null; since?: string | null; last_ok?: string | null; last_error?: string | null }
  meta: {
    mode?: string | null
    channels?: number
    last_message?: string | null
    site?: string | null
    account?: string | null
    last_read?: string | null
    projects?: { slug: string; name: string; key: string | null; color: string }[]
    link?: string
    nodes?: number | unknown[]
    installed?: number
    project?: string
  }
}

export type Integrations = { integrations: Integration[] }

/// One of the owner's Google calendars (see `calendar.rs`).
export type CalendarInfo = {
  id: string
  name: string
  /** Google's colour for it, `#rrggbb`. */
  color: string | null
  role: 'owner' | 'writer' | 'reader' | 'freeBusyReader' | string
  primary: boolean
  /** Shown here and read from Google. */
  chosen: boolean
  writable: boolean
  error: string | null
}

export type CalendarGuest = {
  email: string
  name: string | null
  response: 'needsAction' | 'accepted' | 'tentative' | 'declined' | string
  self: boolean
  organizer: boolean
}

/// An event of the copy. Its words are whoever wrote the invitation's: shown as text. A timed
/// event's `start`/`end` are wall times `YYYY-MM-DDTHH:MM` in `timezone`; an all-day one's are
/// its first and last day, `YYYY-MM-DD`.
export type CalendarEventInfo = {
  calendar: string
  id: string
  etag: string | null
  status: string
  title: string
  location: string | null
  description: string | null
  /** The notes shown are a text copy that lost Google's formatting or links: never sent back unchanged. */
  description_lossy: boolean
  all_day: boolean
  start: string
  end: string
  /** The series an occurrence belongs to. */
  series: string | null
  attendees: CalendarGuest[]
  organizer: string | null
  organizer_self: boolean
  my_response: string | null
  html_link: string | null
  meet_link: string | null
}

export type CalendarPage = {
  configured: boolean
  /** The address the credential signs in as (the primary calendar's id). Guests' `self` is this
   *  address, and `my_response` is set only on this calendar. */
  account: string | null
  timezone: string
  today: string
  /** The hour now in `timezone`. */
  hour: number
  syncing: boolean
  sync: { at: string | null; ok_at: string | null; error: string | null }
  calendars: CalendarInfo[]
  events: CalendarEventInfo[]
}

/// A sprint as Jira names it (not the fleet's own roadmap sprints).
export type JiraSprint = {
  id: number
  name: string | null
  state: string | null
  starts_at: string | null
  ends_at: string | null
}

/// A ticket of the local copy of Jira. `summary` and the names are Jira's text: shown, never acted on.
export type JiraIssue = {
  project: string
  key: string
  url: string
  summary: string
  status: string | null
  /** new, indeterminate or done */
  status_category: string | null
  type: string | null
  priority: string | null
  labels: string[]
  parent: string | null
  assignee: { account_id: string; name: string | null } | null
  /** Assigned to the account the fleet reads this Jira as: the owner. */
  me: boolean
  reporter: string | null
  sprint: JiraSprint | null
  updated: string | null
  /** Its own estimate, on the roadmap or not. */
  estimate: Estimate | null
  /** Its latest ask for an estimate. */
  estimate_request: EstimateRequest | null
  /** Its live roadmap item (one per ticket). */
  roadmap: {
    item: number
    state: string
    usage: number | null
    task: { id: string; key: string; status: string | null } | null
  } | null
}

export type JiraPage = {
  projects: { slug: string; name: string; color: string; key: string; folder: string; site: string | null }[]
  sprints: (JiraSprint & { count: number })[]
  assignees: { account_id: string | null; name: string | null; count: number; me: boolean }[]
  statuses: { name: string | null; category: string | null; count: number }[]
  issues: JiraIssue[]
  /** More matched than were sent: narrow the filters. */
  more: boolean
  /** Each credential folder's last read. */
  sync: Record<
    string,
    { site: string | null; account: string | null; at: string | null; full_at: string | null; ok: boolean; error: string | null; truncated: boolean }
  >
}

/// A ticket's estimate (`estimates.rs`): complexity and effort (1 to 5 each) make its story
/// points; a forecast of fresh tokens and agent minutes; the share of a five-hour window the plan
/// pours. The rationale is the estimator's words.
export type Estimate = {
  id: number
  /** planner, brain, owner or worker */
  source: string
  actor: string
  complexity: number | null
  effort: number | null
  points: number | null
  tokens: number | null
  minutes: number | null
  usage: number
  confidence: string | null
  rationale: string | null
  at: string
}

/// A ticket's latest ask for an estimate (`estimates::ask`).
export type EstimateRequest = {
  /** asked (being estimated), done, or failed (asked a few times, no answer) */
  state: string
  /** planner or brain */
  asked_of: string
  /** owner, roadmap or retry */
  requested_by: string
  attempts: number
  asked_at: string
  answered_at: string | null
}

/// What a ticket's work took (`estimates::actuals`), measured by the orchestrator.
export type Actual = {
  runs: number
  turns: number
  /** Fresh tokens: input, output, cache writes. */
  tokens: number
  cache_read: number
  cost_usd: number
  /** Null when a run predates the measure. */
  active_minutes: number | null
  owner_wait_minutes: number
  wall_minutes: number | null
  /** Percent of a five-hour window, from runs alone on their node; null when none could tell. */
  window_pct: number | null
  /** How many runs the window share is from, of `reported_runs`. */
  window_runs: number
  reported_runs: number
  /** Done, stopped or failed: the numbers are final. */
  finished: boolean
  finished_at: string | null
}

/// The planner's review of its own estimate (`planner.rs`), once the ticket's work was over. The
/// numbers in `actual` are the orchestrator's; `reason` and `lesson` are the planner's words.
export type EstimateReview = {
  id: number
  /** pending, sent, done or failed */
  state: string
  /** on, under (it took more), over (it took less) or mixed; null when nothing to compare */
  verdict: string | null
  reason: string | null
  lesson: string | null
  /** scope, codebase, tooling, unclear_ticket, owner_waits, estimate_off or other */
  cause: string | null
  /** The size in hindsight, 1 to 5. */
  complexity: number | null
  effort: number | null
  /** The planner's estimate session, and the implementation task it reviewed. */
  planner_task: string | null
  task: string
  actual: Actual
  at: string | null
}

/// `/api/roadmap/ticket`: a ticket's estimates, oldest first, its task, and what that task took;
/// its planner session and the planner's review, when it had one.
export type TicketEstimates = {
  estimates: Estimate[]
  task: { id: string; key: string; status: string } | null
  actual: Actual | null
  /** pending, running, done, failed, or brain (the orchestrator estimated it instead) */
  estimate_session: { state: string; task: string | null; attempts: number; at: string } | null
  review: EstimateReview | null
}

/// One ticket of the roadmap. `title` and `jira_status` are Jira's text: shown, never acted on.
export type RoadmapItem = {
  id: number
  key: string
  project: string
  title: string
  url: string | null
  jira_status: string | null
  jira_done: boolean
  type: string | null
  priority: string | null
  /** Percent of one usage window. */
  usage: number
  usage_note: string | null
  estimated_by: string | null
  /** The ticket's own estimate now (`estimates.rs`): points from complexity and effort. */
  estimate: Estimate | null
  /** Its latest ask for an estimate. */
  estimate_request: EstimateRequest | null
  /** new, approved, declined, skipped, started, left */
  state: string
  approved: boolean
  pinned: boolean
  /** `YYYY-MM-DD` of the owner's hand placement; with `at` null it was placed past its project's horizon. */
  pinned_on: string | null
  /** The window it is settled in (placed by hand, or where it started). */
  at: { day: number; session: number } | null
  /** Where the plan puts it, piece by piece; empty when there is no room in the horizon. */
  planned: { day: number; session: number; usage: number }[]
  task: { id: string; key: string; status: string; title: string } | null
  /** Whether the server's plan takes it, and how much of it: the board must agree with both. */
  on_board: boolean
  plan_usage: number
  /** Why its last start failed, while it keeps failing. */
  start_error: string | null
  /** Its Jira sprint, shown beside it (information only). */
  jira_sprint: { id: number; name: string | null; state: string | null } | null
  /** Its project's planning horizon in days: the planner's grid may be longer than this. */
  horizon: number
  /** `owner`: planned by hand (the roadmap's ticket list or the Jira page). */
  origin: string | null
  /** The feature whose plan put it on the roadmap (its feature owner's task). */
  feature?: string | null
  /** The lane it is planned in: an index into `Roadmap.lanes` (its project's Claude account). */
  lane?: number
}

/** One Claude account's usage windows on the roadmap (`roadmap::Lane`). The first is Personal's. */
export type RoadmapLane = {
  account: number | null
  name: string
  label: string
  color: string
  sessions: string[]
  window_minutes: number
  now: { day: number; session: number; open: boolean }
}

export type Roadmap = {
  enabled: boolean
  /** Day 0 is today; as many days as the longest horizon among the projects that plan. */
  days: { name: string; date: string }[]
  /** That longest horizon, in days. */
  horizon: number
  /** Each project's planning: `days` is its horizon, null when planning is off for it. */
  projects: { slug: string; name: string; days: number | null }[]
  sessions: string[]
  window_minutes: number
  limit: number
  now: { day: number; session: number; open: boolean }
  /** Each Claude account's windows (absent from an older server, which has one: `sessions`). */
  lanes?: RoadmapLane[]
  /** The lane each project's tickets plan in, for projects not in lane 0 (absent from an older
   *  server). */
  project_lanes?: Record<string, number>
  items: RoadmapItem[]
  sync: {
    at: string
    projects: Record<string, { ok: boolean; tickets?: number; error?: string }>
  } | null
}

export type Retro = {
  proposals: {
    id: number
    area: string
    title: string
    detail: string
    state: string
    task: string | null
    run: number | null
  }[]
  runs: { id: number; day: string; verdict: string | null; proposals: number }[]
}

/// A request triage holds or settled (`triage`), as its page lists it.
export type TriageItem = {
  id: number
  kind: string
  project: string | null
  task: string | null
  summary: string
  created_at: string
  carded_at: string | null
  state: string
  reason: string | null
}

export type Triage = {
  enabled: boolean
  runnable: boolean
  orders: { scope: string; text: string; updated_at: string; updated_by: string }[]
  default_orders: string
  max_orders: number
  projects: string[]
  held: TriageItem[]
  settled: TriageItem[]
  cards: {
    id: number
    project: string
    items: number[]
    text: string
    state: string
    created_by: string
    created_at: string
    closed_at: string | null
    chose: string | null
  }[]
  log: { scope: string; before: string; after: string; by: string; item: number | null; at: string }[]
}

/// One of the owner's standing rules for agents (`agent_rules`): for a project, or (null) every
/// project. `source` is the owner's own words when the orchestrator recorded it from them.
export type Rule = {
  id: number
  project: string | null
  text: string
  source: string | null
  added_by: string
  created_at: string
  removed_at: string | null
  removed_by: string | null
}

export type Rules = {
  rules: Rule[]
  projects: string[]
  max_text: number
}

/// A habit: something the owner kept doing that the fleet now does for them. `what` is the
/// server's own one-line rendering of it, so the page and Telegram say the same thing.
export type Habits = {
  habits: {
    id: number
    kind: string
    what: string
    project: string | null
    schedule: string | null
    brief: string | null
    why: string
    active: boolean
    paused_why: string | null
    cap: number
    created_at: string
    /// One line on where it stands ("fired …; no report from the brain yet"), the same line
    /// `/habits` shows in Telegram.
    status: string
    last_checked_at: string | null
    last_fired_at: string | null
    last_report_at: string | null
    /// Newest first: what it did, what it looked at and left, and what the brain reported.
    log: {
      at: string
      kind: 'fired' | 'skipped' | 'failed' | 'report'
      source: 'orchestrator' | 'brain'
      task: string | null
      candidate: string | null
      what: string
    }[]
  }[]
}

/// One of the owner's colleagues, as the people records know them. Written by the daily
/// retrospective from what it read (untrusted text: rendered as text, never markup), and edited
/// by the owner, which makes `updated_by` "owner".
export type Person = {
  id: number
  name: string
  position: string | null
  brief: string | null
  /** The company's projects they work on: free text, not necessarily fleet projects. */
  projects: string[]
  /** `en`, `uk`, or not known. */
  language: 'en' | 'uk' | null
  observations: string[]
  tags: string[]
  last_interaction: string | null
  created_at: string
  updated_at: string
  updated_by: 'retro' | 'owner'
  /** The fields the owner set themselves: the retrospective may not change them (it may still
   * add to observations, tags and contacts). */
  owner_fields: string[]
  /** When the owner last edited the record; null if they never have. */
  owner_edited_at: string | null
  /** What the owner removed, which the retrospective may not put back (`obs:…`, `tag:…`,
   * `contact:<source>|<user id or handle>`). */
  owner_removed: string[]
  contacts: { id: number; source: string; handle: string; native_id: string | null }[]
}

export type People = {
  people: Person[]
  /** Every record, whatever the filters. */
  total: number
  /** Tags and projects in use, most frequent first: the recurring tags are the ones worth a field. */
  tags: { tag: string; count: number }[]
  projects: { project: string; count: number }[]
  sources: string[]
}

export type PersonDetail = {
  person: Person
  /** What was done to the record lately, and by whom (`retro` or `owner`). */
  history: { at: string; actor: string; action: string; changed: string[] | null }[]
  sources: string[]
}

export type Agents = {
  agents: {
    id: string
    name: string
    role: string
    project: string | null
    preferred_node: string | null
    model: string | null
    effort: string | null
  }[]
  efforts: string[]
  default_model: string
  suggested_models: string[]
}

export type Secrets = {
  folders: { id: number; name: string; preset: string | null; keys: number; projects: string[] }[]
  presets: { name: string; keys: string[] }[]
}

export type SecretFolder = {
  id: number
  name: string
  preset: string | null
  expected: string[]
  keys: { key: string }[]
  projects: string[]
}

export type TaskDetail = {
  task: Task
  milestones: { idx: number; title: string; done: boolean }[]
  sessions: Session[]
  items: Item[]
  /** The kinds of outside wait the owner can set; absent from an older server. */
  external_kinds?: ExternalKind[]
}

export type Events = {
  events: { id: number; at: string; kind: string; data: string }[]
  more: boolean
}


// ---------------------------------------------------------------- the kit

export type KitKind = 'skill' | 'plugin' | 'mcp'

/** `pending` until the node reports; `removed` once it took the kit's own copy away. */
export type KitState = 'pending' | 'installed' | 'failed' | 'conflict' | 'removed'

export type KitItem = {
  id: number
  kind: KitKind
  /** A skill's directory, `plugin@marketplace`, or the MCP server's name. */
  name: string
  enabled: boolean
  /** An MCP server whose tools agents call without asking (never a permission prompt). */
  allowed: boolean
  /** A plugin's `{plugin, marketplace, marketplace_source}`; an MCP server's summary only,
   *  `{type, command?, endpoint?}`: its config is sealed in the vault and never sent here. */
  spec: Record<string, unknown>
  /** A skill's files, path and size; the item endpoint has their text. */
  files: { path: string; bytes: number }[] | null
  updated_at: string
}

export type Kit = {
  items: KitItem[]
  nodes: {
    id: string
    name: string
    online: boolean
    version: string
    current: boolean
    /** Why the node cannot hold agent sessions to the kit's MCP servers (an old claude CLI). */
    note: string | null
  }[]
  status: { node: string; item: number; state: KitState; detail: string; at: string }[]
}

export type KitItemDetail = Omit<KitItem, 'files'> & {
  files: Record<string, string> | null
  /** An MCP server's config, masked: every secret it could find reads `[masked]`. */
  config: Record<string, unknown> | null
}

/** What a node reported having, to choose from. Secrets show as the placeholders they would get. */
export type KitCapture = {
  capture: string
  node: string
  skills: { name: string; in_kit: boolean; files: { path: string; bytes: number }[] }[]
  plugins: { name: string; in_kit: boolean; marketplace_source: string }[]
  mcp: {
    name: string
    in_kit: boolean
    summary: Record<string, unknown>
    /** The config masked; the real one is sealed in the vault on import. */
    config: Record<string, unknown>
    /** How many values were masked. */
    masked: number
  }[]
  skipped: { kind: string; name: string; reason: string }[]
}
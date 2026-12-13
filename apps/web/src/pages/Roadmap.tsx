import { useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode, type RefObject } from 'react'
import { useSearchParams } from 'react-router-dom'
import { MenuButton, SearchField, SectionHead } from '@/components/ui/app-shell'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { DataTable, type DataColumn, type DataRow, type TagTone } from '@/components/ui/data-table'
import { Page, PageHeader, Row, Split, Stack, Text } from '@/components/fx/layout'
import { Planner, PlannerChip, type PlannerDropTarget, type PlannerIncoming, type PlannerItem } from '@/components/fx/planner'
import { ProjectDot, useProjectColors } from '@/components/fx/project'
import { AccountTag } from '@/components/fx/account'
import { Sheet } from '@/components/fx/sheet'
import { Facts } from '@/components/fx/table'
import { JiraDoc, type DocNode } from '@/components/fx/jira-doc'
import * as api from '../api'
import type { JiraIssue, JiraPage, Roadmap as RoadmapT, RoadmapItem, TicketEstimates } from '../api'
import { EstimateEditor, EstimateStatus, byWhom, estimateHint, estimating, minutesText, tokensText } from '@/components/fx/estimate'
import { ActionButton, ErrorNote, Loaded, When, useApi } from '../ui'
import { TaskLink } from '../peek'
import { FeatureCards } from './Feature'

/*
 * The roadmap: what the fleet works through, sprint by sprint (see `roadmap.rs`). Two working
 * areas side by side.
 *
 * On the left, the tickets: every connected Jira, from the fleet's own copy (`/api/jira`), searched
 * and filtered as in Jira, in affectUI's Data Table. The owner picks any of them, theirs or not, in
 * any Jira sprint or the backlog, and plans them into this fleet sprint or the next; the tickets
 * the fleet suggests (the owner's own, in their Jira sprints) say they wait for that.
 *
 * On the right, the planner: the chosen fleet sprint's Claude usage windows and the tickets that
 * fill them, in the look of affectUI's Rate Limit Planner. It shows the orchestrator's plan as it
 * is; dragging a ticket asks it to start that ticket in another window, and the plan follows.
 *
 * A click on a ticket opens its details in a sheet over the right edge (the description is read
 * from Jira then, the rest is the copy); a ticket dragged from the list onto a window of the
 * planner is planned into that sprint and starts there, and onto the names, wherever it fits.
 * Ticket titles and descriptions are Jira's text, shown as text.
 */

const PATH = '/api/roadmap'
const JIRA = '/api/jira'

const STATUS_TONE: Record<string, TagTone> = { new: 'gray', indeterminate: 'blue', done: 'green' }
const FLEET_TONE: Record<string, TagTone> = {
  'Waits for you': 'amber',
  'This sprint': 'violet',
  'Next sprint': 'blue',
  Started: 'green',
  Done: 'green',
  'Not now': 'gray',
  Skipped: 'gray',
}

/** Where a ticket stands with the fleet, as the list's tag says it. */
function fleetOf(i: JiraIssue): string {
  const r = i.roadmap
  if (!r) return ''
  if (r.task) return r.task.status === 'done' ? 'Done' : 'Started'
  switch (r.state) {
    case 'new':
      return 'Waits for you'
    case 'approved':
      return r.current ? 'This sprint' : 'Next sprint'
    case 'declined':
      return 'Not now'
    case 'skipped':
      return 'Skipped'
    default:
      return ''
  }
}

/**
 * One lane of the roadmap (a Claude account's windows, `roadmap::Lane`): its sessions, its window
 * length and its clock. An older server has one lane, the board's own.
 */
function laneView(d: RoadmapT, lane: number) {
  const l = d.lanes?.[lane]
  const sessions = l?.sessions ?? d.sessions
  return {
    sessions,
    window_minutes: l?.window_minutes ?? d.window_minutes,
    now: l?.now ?? d.now,
    per: Math.max(1, sessions.length),
  }
}

export default function Roadmap() {
  const [params, setParams] = useSearchParams()
  const sprint = params.get('sprint')
  // Which account's windows the planner shows (`?lane=`), when projects have accounts.
  const lane = Number(params.get('lane') ?? 0) || 0
  const board = useApi<RoadmapT>(sprint ? `${PATH}?sprint=${encodeURIComponent(sprint)}` : PATH, 60_000)
  const [error, setError] = useState<string | null>(null)
  const [said, setSaid] = useState<string | null>(null)

  const set = (key: string, value: string, fallback: string) => {
    const next = new URLSearchParams(params)
    if (value && value !== fallback) next.set(key, value)
    else next.delete(key)
    if (key === 'project') next.delete('jira')
    setParams(next, { replace: true })
  }

  const filters = {
    project: params.get('project') ?? '',
    jira: params.get('jira') ?? 'all',
    assignee: params.get('assignee') ?? 'me',
    status: params.get('status') ?? 'open',
    fleet: params.get('fleet') ?? 'any',
    q: params.get('q') ?? '',
  }
  const jiraPath = useMemo(() => {
    const u = new URLSearchParams()
    if (filters.project) u.set('project', filters.project)
    u.set('sprint', filters.jira)
    u.set('assignee', filters.assignee)
    u.set('status', filters.status)
    u.set('fleet', filters.fleet)
    if (filters.q) u.set('q', filters.q)
    return `${JIRA}?${u}`
  }, [filters.project, filters.jira, filters.assignee, filters.status, filters.fleet, filters.q])
  // Read again every minute, or every ten seconds while a ticket is being estimated, so its
  // estimate shows soon after it is given.
  const [busy, setBusy] = useState(false)
  const tickets = useApi<JiraPage>(jiraPath, busy ? 10_000 : 60_000, { keepPrevious: true })
  const anyAsked = (tickets.data?.issues ?? []).some((i) => estimating(i.estimate, i.estimate_request))
  useEffect(() => setBusy(anyAsked), [anyAsked])

  const reload = () => {
    void board.reload()
    void tickets.reload()
  }
  /** Every change the page makes goes through here: one error line, one answer line. True when
   *  it was done. */
  const act = async (path: string, op: string, body: unknown): Promise<boolean> => {
    setError(null)
    let ok = false
    try {
      const r = await api.act<{ done?: unknown }>(path, op, body)
      setSaid(typeof r.done === 'string' ? r.done : null)
      ok = true
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
    reload()
    return ok
  }

  const hue = useProjectColors()
  const issues = useMemo(() => new Map((tickets.data?.issues ?? []).map((i) => [`${i.project}:${i.key}`, i])), [tickets.data])
  // The ticket whose details are open, by its row's id; gone from the list, they close.
  const [shown, setShown] = useState<string | null>(null)
  const shownIssue = shown ? (issues.get(shown) ?? null) : null
  // Only once the list has answered: rows on their way in are not a ticket gone.
  const gone = !!shown && !shownIssue && !!tickets.data && !tickets.loading
  useEffect(() => {
    if (gone) setShown(null)
  }, [gone])

  /* A row dragged out of the list onto the planner. The table hands over the press; from there the
     window's pointer events carry it, so nothing in between has to take part. A press that never
     moves is a click, and opens the ticket's details. */
  const [drag, setDrag] = useState<{ issue: JiraIssue; x: number; y: number } | null>(null)
  const dropTarget = useRef<PlannerDropTarget>(null)
  // A drag still going when the page goes away ends with it, leaving no listener behind.
  const dragging = useRef<(() => void) | null>(null)
  useEffect(() => () => dragging.current?.(), [])
  const dropOn = (i: JiraIssue, cell: number | null) => {
    const d = board.data
    if (!d) return
    // The cell is one of the shown lane's windows (one account's grid). A ticket plans in its own
    // project's lane, so a window of another lane is another time for it: refused, not moved.
    const shownLane = Math.min(lane, Math.max(0, (d.lanes?.length ?? 1) - 1))
    const own = d.project_lanes?.[i.project] ?? d.items.find((x) => x.project === i.project)?.lane ?? 0
    if (cell !== null && own !== shownLane) {
      setError(
        `${i.key} is planned in ${d.lanes?.[own]?.label ?? 'another account'}'s windows, not ${d.lanes?.[shownLane]?.label ?? 'these'}: show its lane and drop it there.`,
      )
      return
    }
    const per = laneView(d, shownLane).per
    // On a window: placed there by hand. On the names: wherever the plan puts it, any pin gone.
    const at = cell === null ? null : { day: Math.floor(cell / per), session: cell % per }
    void act(PATH, 'plan', {
      tickets: [{ project: i.project, key: i.key }],
      sprint: d.sprint.id,
      at,
      ...(cell === null ? {} : { lane: shownLane }),
    })
  }
  const pressRow = (id: string, e: ReactPointerEvent) => {
    const issue = issues.get(id)
    if (!issue) return
    dragging.current?.()
    const from = { x: e.clientX, y: e.clientY }
    const pointer = e.pointerId
    // Started or done in Jira: nothing to plan, so a press only ever opens it.
    // A feature's ticket waiting for its blockers is the feature's to place, not the owner's.
    const plannable = !issue.roadmap?.task && issue.roadmap?.state !== 'held' && issue.status_category !== 'done'
    let started = false
    let frame = 0
    const root = document.documentElement
    const move = (ev: PointerEvent) => {
      if (ev.pointerId !== pointer) return
      // The button came up where this page did not see it (another window took the release):
      // the drag is over, and nothing is dropped.
      if ((ev.buttons & 1) === 0) return end(null)
      const at = { x: ev.clientX, y: ev.clientY }
      if (!started) {
        if (!plannable || Math.hypot(at.x - from.x, at.y - from.y) < 6) return
        started = true
        setShown(null)
        root.dataset.fxDragging = ''
      }
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(() => setDrag({ issue, ...at }))
    }
    const end = (ev: PointerEvent | null) => {
      window.removeEventListener('pointermove', move)
      window.removeEventListener('pointerup', up)
      window.removeEventListener('pointercancel', cancel)
      window.removeEventListener('keydown', esc, true)
      window.removeEventListener('blur', blur)
      dragging.current = null
      cancelAnimationFrame(frame)
      delete root.dataset.fxDragging
      if (!started) {
        if (ev) setShown(id)
        return
      }
      setDrag(null)
      // Where the pointer is now, asked of the planner itself: the last frame may not be drawn yet.
      const to = ev ? dropTarget.current?.at(ev.clientX, ev.clientY) : null
      if (to) dropOn(issue, to.cell)
    }
    const up = (ev: PointerEvent) => {
      if (ev.pointerId === pointer) end(ev)
    }
    const cancel = (ev: PointerEvent) => {
      if (ev.pointerId === pointer) end(null)
    }
    const blur = () => end(null)
    const esc = (ev: KeyboardEvent) => {
      if (ev.key !== 'Escape' || !started) return
      ev.preventDefault()
      end(null)
    }
    window.addEventListener('pointermove', move)
    window.addEventListener('pointerup', up)
    window.addEventListener('pointercancel', cancel)
    window.addEventListener('keydown', esc, true)
    window.addEventListener('blur', blur)
    // Ended from outside (the page going away, another press): nothing dropped, no click either.
    dragging.current = () => end(null)
  }
  const incoming: PlannerIncoming | null = drag
    ? {
        label: drag.issue.key,
        title: drag.issue.summary,
        hue: hue(drag.issue.project),
        usage: drag.issue.estimate?.usage ?? drag.issue.roadmap?.usage ?? 20,
        x: drag.x,
        y: drag.y,
      }
    : null
  const open = !!board.data && (board.data.sprint.current || board.data.sprint.next)

  return (
    <Page wide>
      <PageHeader
        title="Roadmap"
        description="Pick tickets from any Jira you connected and plan them into this sprint or the next; each starts on its own when its usage window opens. The fleet moves it to In Progress, and to In Review with its merge request."
        action={
          <ActionButton op="sync" path={PATH} onDone={reload}>
            Read Jira now
          </ActionButton>
        }
        meta={board.data && <SyncLine d={board.data} />}
      />
      {/* The features whose tickets the roadmap runs in their plans' order. */}
      <FeatureCards />
      {error && <ErrorNote>{error}</ErrorNote>}
      {said && !error && (
        <Text size="1" tone="muted">
          {said}
        </Text>
      )}
      <Split
        // The planner reads best wide (a window per column, two weeks of them), so it starts with
        // the larger share, and the owner can drag the line for more.
        resize={{ id: 'roadmap', start: 40, label: 'Resize the tickets and the planner' }}
        start={
          <Tickets
            state={tickets}
            board={board.data}
            filters={filters}
            set={set}
            act={act}
            onRowPress={pressRow}
            // With the details open, moving through the list (a click, the arrow keys) follows.
            onActiveRow={(id) => setShown((s) => (s && id ? id : s))}
          />
        }
        end={
          <Loaded state={board}>
            {(d) => (
              <PlannerPane
                d={d}
                act={act}
                lane={Math.min(lane, Math.max(0, (d.lanes?.length ?? 1) - 1))}
                pickLane={(l) => set('lane', String(l), '0')}
                pick={(id) => set('sprint', id === d.current ? '' : String(id), '')}
                incoming={open ? incoming : null}
                dropRef={open ? dropTarget : undefined}
              />
            )}
          </Loaded>
        }
      />
      {incoming && <PlannerChip incoming={incoming} hint={open ? undefined : 'choose this sprint or the next to plan'} />}
      {shownIssue && <TicketSheet issue={shownIssue} board={board.data} act={act} onClose={() => setShown(null)} />}
    </Page>
  )
}

function SyncLine({ d }: { d: RoadmapT }) {
  if (!d.sync) {
    return (
      <Text size="1" tone="muted">
        Not read from Jira yet
      </Text>
    )
  }
  const failed = Object.entries(d.sync.projects).filter(([, r]) => !r.ok)
  return (
    <Row gap="2">
      {!d.enabled && <Badge tone="warning">off (FLEET_ROADMAP)</Badge>}
      <Text size="1" tone="muted">
        Read from Jira <When at={d.sync.at} />
      </Text>
      {failed.map(([p, r]) => (
        <Text key={p} size="1" tone="danger" breakAll>
          {p}: {r.error}
        </Text>
      ))}
    </Row>
  )
}

type Filters = { project: string; jira: string; assignee: string; status: string; fleet: string; q: string }

function Tickets({
  state,
  board,
  filters: f,
  set,
  act,
  onRowPress,
  onActiveRow,
}: {
  state: ReturnType<typeof useApi<JiraPage>>
  board: RoadmapT | null
  filters: Filters
  set: (key: string, value: string, fallback: string) => void
  act: (path: string, op: string, body: unknown) => Promise<boolean>
  onRowPress: (id: string, e: ReactPointerEvent) => void
  onActiveRow: (id: string | null) => void
}) {
  const d = state.data
  const [checked, setChecked] = useState<string[]>([])
  // Picks belong to the rows shown: a new filter, or a table shown again after an error, starts
  // with none (the table's own checkboxes start empty then too).
  const view = `:${state.error ?? ''}`
  useEffect(() => setChecked([]), [view])
  const byId = useMemo(() => new Map((d?.issues ?? []).map((i) => [`${i.project}:${i.key}`, i])), [d])
  const picked = checked.map((id) => byId.get(id)).filter((i): i is JiraIssue => !!i)
  const waiting = picked.filter((i) => i.roadmap?.state === 'new' && !i.roadmap.task)
  const planned = picked.filter((i) => i.roadmap?.state === 'approved' && !i.roadmap.task)
  const plannable = picked.filter((i) => !i.roadmap?.task && i.roadmap?.state !== 'held' && i.status_category !== 'done')
  // The rows are kept while the data stays the same; their buttons ask through the latest `act`.
  const askRef = useRef((i: JiraIssue) => act(PATH, 'estimate_request', { project: i.project, key: i.key }))
  askRef.current = (i: JiraIssue) => act(PATH, 'estimate_request', { project: i.project, key: i.key })

  // With projects on Claude accounts of their own, the account whose windows each ticket uses
  // (its project's primary, `roadmap::Lane`): a chip in its hue, as on the board.
  const lanes = board?.lanes ?? []
  const multi = lanes.length > 1
  const laneOf = useMemo(() => {
    const m = new Map<string, number>()
    for (const x of board?.items ?? []) m.set(x.project, x.lane ?? 0)
    // Every project the server names, on the board yet or not (lane 0 is everyone else's).
    for (const [p, l] of Object.entries(board?.project_lanes ?? {})) m.set(p, l)
    return m
  }, [board])
  const columns = useMemo<DataColumn[]>(
    () => [
      // The pane is narrow beside the planner: what decides a pick comes first, the rest scrolls.
      { key: 'summary', label: 'Ticket', type: 'title', width: '300px', editable: false },
      // The estimate: story points with the whole of it on hover, a spinner and the time since the
      // ask while it is being estimated, or "–" with a button that asks for one.
      { key: 'size', label: 'Size', type: 'text', width: '124px', editable: false, node: true, sortBy: 'points' },
      ...(multi
        ? [{ key: 'account', label: 'Account', type: 'text', width: '120px', editable: false, node: true, sortBy: 'account_name' } as DataColumn]
        : []),
      { key: 'fleet', label: 'Fleet', type: 'tag', width: '128px', editable: false },
      { key: 'status', label: 'Status', type: 'tag', width: '116px', editable: false },
      { key: 'sprint', label: 'Jira sprint', type: 'text', width: '136px', editable: false },
      { key: 'who', label: 'Assignee', type: 'text', width: '124px', editable: false },
      { key: 'key', label: 'Jira', type: 'link', width: '72px', editable: false, display: () => 'Open' },
    ],
    [multi],
  )
  const rows = useMemo<DataRow[]>(
    () =>
      (d?.issues ?? []).map((i) => {
        const l = laneOf.has(i.project) ? lanes[laneOf.get(i.project) ?? 0] : undefined
        return {
        id: `${i.project}:${i.key}`,
        logo: <ProjectDot slug={i.project} />,
        account_name: l?.label ?? '',
        account: l ? <AccountTag account={{ name: l.name, label: l.label, color: l.color, fallback: false }} /> : '',
        summary: `${i.key} · ${i.summary}`,
        key: i.url,
        fleet: fleetOf(i),
        status: i.status ?? '',
        sprint: i.sprint ? (i.sprint.name ?? String(i.sprint.id)) : 'Backlog',
        who: i.me ? 'You' : i.assignee ? (i.assignee.name ?? 'Someone') : 'Unassigned',
        // What the size column sorts and copies by.
        points: i.estimate?.points ?? '',
        size: (
          <EstimateStatus
            e={i.estimate}
            request={i.estimate_request}
            onRequest={() => askRef.current(i)}
          />
        ),
        }
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [d, laneOf],
  )
  const tones = useMemo(() => {
    const t: Record<string, TagTone> = { ...FLEET_TONE }
    for (const s of d?.statuses ?? []) if (s.name) t[s.name] = STATUS_TONE[s.category ?? ''] ?? 'gray'
    return t
  }, [d])

  const toPlan = (list: JiraIssue[], sprint: number | undefined) =>
    act(PATH, 'plan', { tickets: list.map((i) => ({ project: i.project, key: i.key })), sprint })
  const current = board?.sprints.find((s) => s.id === board.current)
  const next = board?.sprints.find((s) => s.id === board.next)
  const waitingAll = (d?.issues ?? []).filter((i) => i.roadmap?.state === 'new' && !i.roadmap.task)

  return (
    <Stack gap="3">
      <SectionHead title="Tickets" count={d?.issues.length} />
      <Row gap="2">
        <SearchField placeholder="Search keys, titles, people…" width={220} value={f.q} onChange={(v) => set('q', v, '')} />
        <MenuButton
          label="Project"
          value={f.project || 'all'}
          onChange={(v) => set('project', v === 'all' ? '' : v, '')}
          options={[
            { value: 'all', label: 'Every project' },
            ...(d?.projects ?? []).map((p) => ({ value: p.slug, label: `${p.name} (${p.key})` })),
          ]}
        />
        <MenuButton
          label="Jira sprint"
          value={f.jira}
          onChange={(v) => set('jira', v, 'all')}
          options={[
            { value: 'all', label: 'Every sprint and the backlog' },
            { value: 'active', label: 'Active sprint' },
            { value: 'future', label: 'Future sprints' },
            { value: 'backlog', label: 'Backlog' },
            ...(d?.sprints ?? []).map((s) => ({ value: String(s.id), label: `${s.name ?? s.id} (${s.count})` })),
          ]}
        />
        <MenuButton
          label="Assignee"
          value={f.assignee}
          onChange={(v) => set('assignee', v, 'me')}
          options={[
            { value: 'me', label: 'Me' },
            { value: 'any', label: 'Anyone' },
            { value: 'none', label: 'Unassigned' },
            ...(d?.assignees ?? [])
              .filter((a) => a.account_id && !a.me)
              .map((a) => ({ value: a.account_id!, label: `${a.name ?? a.account_id} (${a.count})` })),
          ]}
        />
        <MenuButton
          label="Status"
          value={f.status}
          onChange={(v) => set('status', v, 'open')}
          options={[
            { value: 'open', label: 'Not done' },
            { value: 'todo', label: 'To do' },
            { value: 'progress', label: 'In progress' },
            { value: 'done', label: 'Done' },
            { value: 'any', label: 'Any status' },
            ...(d?.statuses ?? []).filter((s) => s.name).map((s) => ({ value: s.name!, label: `${s.name} (${s.count})` })),
          ]}
        />
        <MenuButton
          label="Fleet"
          value={f.fleet}
          onChange={(v) => set('fleet', v, 'any')}
          options={[
            { value: 'any', label: 'On the roadmap or not' },
            { value: 'waiting', label: 'Waiting for you' },
            { value: 'planned', label: 'Planned or started' },
            { value: 'none', label: 'Not on the roadmap' },
          ]}
        />
      </Row>

      {/* What the picked tickets can do: plan them, or for suggested ones, say not now. */}
      <Row gap="2">
        {picked.length > 0 ? (
          <>
            <Text size="1" weight="medium">
              {picked.length} picked
            </Text>
            {plannable.length > 0 && current && (
              <BulkButton primary onClick={() => toPlan(plannable, current.id)}>
                Plan in this sprint ({current.name})
              </BulkButton>
            )}
            {plannable.length > 0 && next && (
              <BulkButton onClick={() => toPlan(plannable, next.id)}>Plan in the next sprint ({next.name})</BulkButton>
            )}
            {waiting.length > 0 && (
              <BulkButton onClick={() => act(PATH, 'decline', { ids: waiting.map((i) => i.roadmap!.item) })}>
                Not now ({waiting.length})
              </BulkButton>
            )}
            {planned.length > 0 && (
              <BulkButton onClick={() => act(PATH, 'skip', { ids: planned.map((i) => i.roadmap!.item) })}>
                Take off the roadmap ({planned.length})
              </BulkButton>
            )}
          </>
        ) : waitingAll.length > 0 ? (
          <>
            <Text size="1" tone="muted">
              {waitingAll.length} of your tickets wait for you: pick them and plan them, or say not now.
            </Text>
            {current && (
              <BulkButton onClick={() => toPlan(waitingAll, current.id)}>Plan all {waitingAll.length} in this sprint</BulkButton>
            )}
          </>
        ) : (
          <Text size="1" tone="muted">
            Click a ticket for its details, drag it onto a window of the planner to start it there, or check several to
            plan them at once: anyone&apos;s, in any Jira sprint or the backlog.
          </Text>
        )}
      </Row>

      {d?.more && (
        <Text size="1" tone="muted">
          Showing the first {d.issues.length}; narrow the filters to see the rest.
        </Text>
      )}
      <Loaded state={state}>
        {() => (
          <DataTable
            key={view}
            title={f.assignee === 'me' ? 'Your Jira tickets' : 'Jira tickets'}
            columns={columns}
            rows={rows}
            tagTones={tones}
            editable={false}
            onSelectionChange={setChecked}
            onActiveRowChange={onActiveRow}
            onRowDrag={onRowPress}
          />
        )}
      </Loaded>
    </Stack>
  )
}

function BulkButton({ children, onClick, primary }: { children: ReactNode; onClick: () => Promise<unknown>; primary?: boolean }) {
  const [busy, setBusy] = useState(false)
  return (
    <Button
      size="sm"
      variant={primary ? 'primary' : 'secondary'}
      loading={busy}
      onClick={async () => {
        setBusy(true)
        try {
          await onClick()
        } finally {
          setBusy(false)
        }
      }}
    >
      {children}
    </Button>
  )
}

function PlannerPane({
  d,
  act,
  lane,
  pickLane,
  pick,
  incoming,
  dropRef,
}: {
  d: RoadmapT
  act: (path: string, op: string, body: unknown) => Promise<boolean>
  lane: number
  pickLane: (lane: number) => void
  pick: (id: number) => void
  incoming: PlannerIncoming | null
  dropRef?: RefObject<PlannerDropTarget | null>
}) {
  const hue = useProjectColors()
  const view = laneView(d, lane)
  const per = view.per
  const cells = d.days.length * per
  const lanes = d.lanes ?? []
  // The shown lane's tickets only: another account's windows are another grid.
  const onBoard = d.items.filter((i) => i.on_board && (i.lane ?? 0) === lane)
  const sig = JSON.stringify(
    onBoard.map((i) => [i.id, i.planned, i.state, i.task?.status, i.usage, i.pinned, i.title, i.start_error, i.origin, i.url, hue(i.project), i.estimate?.id]),
  )
  const items = useMemo<PlannerItem[]>(
    () =>
      onBoard.map((i) => ({
        id: String(i.id),
        label: i.key,
        title: i.title,
        hue: hue(i.project),
        usage: i.state === 'started' ? i.plan_usage : i.usage,
        pieces: i.planned.map((p) => ({ cell: p.day * per + p.session, usage: p.usage })),
        locked: i.state === 'started',
        pinned: i.pinned && i.state !== 'started',
        status: statusOf(i),
        href: i.url ?? undefined,
        size: i.estimate?.points != null ? `${i.estimate.points} pts` : undefined,
        sizeHint: i.estimate ? estimateHint(i.estimate) : undefined,
      })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [sig, per],
  )
  const byId = new Map(d.items.map((i) => [String(i.id), i]))
  // The current sprint's clock; the next one has not begun, an old one is all past.
  const now = d.sprint.current ? view.now.day * per + view.now.session : d.sprint.next ? null : cells
  const open = d.sprint.current || d.sprint.next
  const unplaced = onBoard.filter((i) => i.state !== 'started' && i.planned.length === 0)
  const label = (s: RoadmapT['sprints'][number]) =>
    `${s.current ? 'This sprint' : s.next ? 'Next sprint' : 'Sprint'} ${s.name} · ${s.span}`

  return (
    <Stack gap="3">
      <SectionHead
        title="Planner"
        right={
          <Row gap="2">
            {/* Each Claude account's projects are planned in its own windows (`roadmap::Lane`). */}
            {lanes.length > 1 && (
              <MenuButton
                label="Windows of"
                value={String(lane)}
                onChange={(v) => pickLane(Number(v))}
                options={lanes.map((l, idx) => ({
                  value: String(idx),
                  label: `${l.label} (${d.items.filter((i) => i.on_board && (i.lane ?? 0) === idx).length})`,
                }))}
              />
            )}
            <MenuButton
              label="Sprint"
              value={String(d.sprint.id)}
              onChange={(v) => pick(Number(v))}
              options={[...d.sprints]
                .sort((a, b) => b.starts_on.localeCompare(a.starts_on))
                .map((s) => ({ value: String(s.id), label: label(s) }))}
            />
          </Row>
        }
      />
      <Planner
        key={`${d.sprint.id}:${lane}`}
        title={`${d.sprint.current ? 'This sprint' : d.sprint.next ? 'Next sprint' : 'Sprint'} ${d.sprint.name}${lanes.length > 1 ? ` · ${lanes[lane]?.label ?? ''}` : ''}`}
        note={`${d.sprint.span} · ${Math.round(view.window_minutes / 60)}-hour windows`}
        days={d.days}
        sessions={view.sessions}
        limit={d.limit}
        now={now}
        items={items}
        incoming={incoming}
        dropRef={dropRef}
        empty={
          d.sprint.current || d.sprint.next
            ? 'Nothing planned yet: drag tickets here from the list, or pick them there and plan them'
            : 'Nothing ran in this sprint'
        }
        // An old sprint is history: shown, never changed.
        onMove={open ? (id, cell) => act(PATH, 'place', { id: Number(id), day: Math.floor(cell / per), session: cell % per }) : undefined}
        onAuto={open ? (id) => void act(PATH, 'place', { id: Number(id) }) : undefined}
        onRemove={open ? (id) => void act(PATH, 'skip', { ids: [Number(id)] }) : undefined}
        onSpread={open ? () => void act(PATH, 'spread', { sprint: d.sprint.id }) : undefined}
        details={(it) => {
          const i = byId.get(it.id)
          if (!i) return null
          return (
            <Stack gap="2">
              {/* Its size, as one more estimate in the ticket's history (not once it started). */}
              {open && i.state !== 'started' && (
                <EstimateEditor key={i.id} current={i.estimate} onSave={(body) => act(PATH, 'estimate', { id: i.id, ...body })} />
              )}
              {i.task && (
                <Text size="1">
                  Task <TaskLink id={i.task.id}>{i.task.key}</TaskLink> · {i.task.status}
                </Text>
              )}
              {i.jira_sprint?.name && (
                <Text size="1" tone="muted">
                  In Jira: {i.jira_sprint.name}
                  {i.jira_status ? ` · ${i.jira_status}` : ''}
                </Text>
              )}
              {(i.estimate?.rationale ?? i.usage_note) && (
                <Text size="1" tone="muted" breakAll>
                  {i.estimate ? `By ${byWhom(i.estimate)}: ` : i.estimated_by ? `${i.estimated_by}: ` : ''}
                  {i.estimate?.rationale ?? i.usage_note}
                </Text>
              )}
              {i.start_error && (
                <Text size="1" tone="danger" breakAll>
                  Could not start: {i.start_error}
                </Text>
              )}
            </Stack>
          )
        }}
        footer={
          d.sprint.current && unplaced.length > 0 ? (
            <BulkButton
              onClick={() =>
                act(PATH, 'plan', {
                  tickets: unplaced.map((i) => ({ project: i.project, key: i.key })),
                  sprint: d.next,
                })
              }
            >
              Move {unplaced.length === 1 ? 'it' : `these ${unplaced.length}`} to the next sprint
            </BulkButton>
          ) : null
        }
      />
      <Text size="1" tone="muted">
        Drag a ticket from the list onto a window to start it there, or along the sprint to move it; it stays where you
        put it until you let the plan place it again. A window takes two tickets, up to its usage limit; a bigger ticket
        runs on into the next windows.
      </Text>
    </Stack>
  )
}

/** What `/api/jira/issue` answers: the ticket as Jira has it now. All of it is Jira's text. */
type LiveIssue = {
  description?: string | null
  /** Jira's own document, cleaned by the orchestrator (`jira::adf_doc`); null where the site has none. */
  doc?: DocNode | null
  status?: string | null
  assignee?: string | null
  reporter?: string | null
  due?: string | null
}

const dayOf = (at: string | null) => (at ? new Date(at).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' }) : null)

/** A ticket's details: the copy's fields at once, its description read from Jira when it opens,
 *  and what can be done with it here. */
function TicketSheet({
  issue: i,
  board,
  act,
  onClose,
}: {
  issue: JiraIssue
  board: RoadmapT | null
  act: (path: string, op: string, body: unknown) => Promise<boolean>
  onClose: () => void
}) {
  const r = i.roadmap
  const fleet = fleetOf(i)
  const current = board?.sprints.find((s) => s.id === board.current)
  const next = board?.sprints.find((s) => s.id === board.next)
  const plannable = !r?.task && r?.state !== 'held' && i.status_category !== 'done'
  const plan = (sprint: number) => act(PATH, 'plan', { tickets: [{ project: i.project, key: i.key }], sprint })
  const s = i.sprint
  const jiraSprint = s
    ? `${s.name ?? s.id}${s.state === 'active' ? ' · active' : s.state === 'future' ? (dayOf(s.starts_at) ? ` · starts ${dayOf(s.starts_at)}` : ' · not started') : s.state ? ` · ${s.state}` : ''}`
    : 'Backlog'
  const onRoadmap = r && !['left', 'skipped', 'declined'].includes(r.state) ? board?.sprints.find((x) => x.id === r.sprint) : undefined

  return (
    <Sheet
      label="Ticket details"
      title={
        <>
          <ProjectDot slug={i.project} />
          <a href={i.url} target="_blank" rel="noopener noreferrer" className="fx-link">
            <Text mono weight="medium">
              {i.key}
            </Text>
          </a>
        </>
      }
      meta={[i.type, i.priority].filter(Boolean).join(' · ') || undefined}
      onClose={onClose}
      footer={
        <>
          {/* Planned already: only the other sprint is offered, which moves it there. */}
          {plannable && current && !(r?.state === 'approved' && r.current) && (
            <BulkButton primary onClick={() => plan(current.id)}>
              Plan in this sprint
            </BulkButton>
          )}
          {plannable && next && !(r?.state === 'approved' && !r.current) && (
            <BulkButton onClick={() => plan(next.id)}>Plan in the next sprint</BulkButton>
          )}
          {r?.state === 'new' && !r.task && <BulkButton onClick={() => act(PATH, 'decline', { ids: [r.item] })}>Not now</BulkButton>}
          {r?.state === 'approved' && !r.task && (
            <BulkButton onClick={() => act(PATH, 'skip', { ids: [r.item] })}>Take off the roadmap</BulkButton>
          )}
          {/* A ticket whose work is split into tickets: a feature owner plans them, and runs them
              once its plan is approved (see `features`). */}
          {!r?.task && i.status_category !== 'done' && (
            <BulkButton onClick={() => act(PATH, 'feature', { project: i.project, key: i.key })}>Run as a feature</BulkButton>
          )}
          <a href={i.url} target="_blank" rel="noopener noreferrer" className="fx-link">
            <Text size="1">Open in Jira</Text>
          </a>
        </>
      }
    >
      <Stack gap="4">
        <Stack gap="2">
          <Text as="p" size="3" weight="medium" breakAll style={{ margin: 0 }}>
            {i.summary}
          </Text>
          <Row gap="2">
            <Badge tone={i.status_category === 'done' ? 'success' : i.status_category === 'indeterminate' ? 'info' : 'neutral'} dot>
              {i.status ?? 'No status'}
            </Badge>
            {fleet && <Badge tone={fleet === 'Waits for you' ? 'warning' : 'neutral'}>{fleet}</Badge>}
          </Row>
        </Stack>
        <Facts
          items={[
            ['Jira sprint', jiraSprint],
            ['Assignee', i.me ? 'You' : (i.assignee?.name ?? 'Unassigned')],
            ['Reporter', i.reporter ?? '—'],
            ...(i.parent ? [['Parent', i.parent] as [ReactNode, ReactNode]] : []),
            ...(i.labels.length ? [['Labels', i.labels.join(', ')] as [ReactNode, ReactNode]] : []),
            ['Updated', <When at={i.updated} />],
            [
              'Fleet',
              r?.task ? (
                <span>
                  Task <TaskLink id={r.task.id}>{r.task.key}</TaskLink>
                  {r.task.status ? ` · ${r.task.status}` : ''}
                </span>
              ) : onRoadmap ? (
                `${r?.state === 'new' ? 'Suggested for ' : ''}${r?.current ? 'this sprint' : 'the next sprint'} ${onRoadmap.name}${r?.usage != null ? ` · ${r.usage}% of a window` : ''}`.replace(/^t/, 'T')
              ) : (
                'Not on the roadmap'
              ),
            ],
          ]}
        />
        <Stack gap="2">
          <Row gap="2">
            <Text size="1" weight="medium" tone="muted">
              Estimate
            </Text>
            <EstimateStatus
              e={i.estimate}
              request={i.estimate_request}
              onRequest={() => act(PATH, 'estimate_request', { project: i.project, key: i.key })}
            />
            {i.estimate && (
              <Text size="1" tone="muted">
                by {byWhom(i.estimate)} · <When at={i.estimate.at} />
              </Text>
            )}
          </Row>
          {i.estimate?.rationale && (
            <Text size="1" tone="muted" breakAll>
              {i.estimate.rationale}
            </Text>
          )}
          {/* A new estimate reads the history again (its key changes with the estimate). */}
          <TicketHistory key={`${i.project}:${i.key}:${i.estimate?.id ?? ''}`} project={i.project} jiraKey={i.key} />
          {/* Sized before it starts; once a task works on it, its own agent revises it. */}
          {!r?.task && (
            <EstimateEditor
              key={`${i.project}:${i.key}`}
              current={i.estimate}
              onSave={(body) => act(PATH, 'estimate', { project: i.project, key: i.key, ...body })}
            />
          )}
        </Stack>
        {/* Its own part, one per ticket: nothing of the last ticket's read (an error) shows here. */}
        <Description key={`${i.project}:${i.key}`} project={i.project} jiraKey={i.key} issueUrl={i.url} />
      </Stack>
    </Sheet>
  )
}

/** Where a ticket's planner session stands, in words (`estimate_sessions.state`). */
const PLANNER_SESSION: Record<string, string> = {
  pending: 'waits for a node to read the code on',
  running: 'is reading the ticket and the code',
  failed: 'ended without an estimate, and is asked once more',
  brain: 'could not estimate it; the orchestrator did',
}

/** The planner's review, mechanically: what the work used against what it forecast. */
const VERDICT: Record<string, string> = {
  on: 'on the mark',
  under: 'the work took more than planned',
  over: 'the work took less than planned',
  mixed: 'tokens and time went different ways',
}

const CAUSE: Record<string, string> = {
  scope: 'scope',
  codebase: 'the codebase',
  tooling: 'tooling',
  unclear_ticket: 'an unclear ticket',
  owner_waits: 'waits on you',
  estimate_off: 'the estimate itself',
  other: 'other',
}

/** A ticket's estimate held against what its work took, and every estimate it was given; with a
 *  planner, where its session stands and its own review of the estimate. Read once the owner
 *  stays on a ticket for a moment, like its description. */
function TicketHistory({ project, jiraKey }: { project: string; jiraKey: string }) {
  const [path, setPath] = useState<string | null>(null)
  useEffect(() => {
    const t = window.setTimeout(
      () => setPath(`${PATH}/ticket?project=${encodeURIComponent(project)}&key=${encodeURIComponent(jiraKey)}`),
      250,
    )
    return () => window.clearTimeout(t)
  }, [project, jiraKey])
  const s = useApi<TicketEstimates>(path)
  const d = s.data
  if (s.error) {
    return (
      <Text size="1" tone="danger" breakAll>
        Could not read its estimates: {s.error}
      </Text>
    )
  }
  if (!d) return null
  const first = d.estimates[0]
  const a = d.actual
  const planned = first
    ? [
        first.points != null ? `${first.points} pts` : null,
        first.tokens != null ? `~${tokensText(first.tokens)} tokens` : null,
        first.minutes != null ? `~${minutesText(first.minutes)}` : null,
        `${first.usage}% of a window`,
      ]
        .filter(Boolean)
        .join(' · ')
    : null
  const used =
    a && a.reported_runs > 0
      ? [
          `${tokensText(a.tokens)} tokens`,
          a.active_minutes != null ? `${minutesText(a.active_minutes)} working` : null,
          a.wall_minutes != null ? `${minutesText(a.wall_minutes)} start to finish` : null,
          a.owner_wait_minutes > 0 ? `${minutesText(a.owner_wait_minutes)} waiting on you` : null,
          `$${a.cost_usd.toFixed(2)}`,
          // Only runs alone on their node can tell; say how many did when not all of them.
          a.window_pct != null
            ? `~${Math.round(a.window_pct)}% of a window${a.window_runs < a.reported_runs ? ` (from ${a.window_runs} of ${a.reported_runs} runs)` : ''}`
            : null,
        ]
          .filter(Boolean)
          .join(' · ')
      : null
  const review = d.review
  const session = d.estimate_session
  return (
    <Stack gap="2">
      {/* While the planner (a read-only session in the project's checkout) has the ticket. */}
      {session && session.state !== 'done' && (
        <Text size="1" tone="muted">
          The planner {PLANNER_SESSION[session.state] ?? session.state}
          {session.task && (
            <>
              {' '}
              · <TaskLink id={session.task}>its session</TaskLink>
            </>
          )}
        </Text>
      )}
      {used && (
        <Stack gap="1">
          {planned && (
            <Text size="1">
              <Text size="1" weight="medium">
                Planned
              </Text>{' '}
              {planned}
            </Text>
          )}
          <Text size="1">
            <Text size="1" weight="medium">
              {a?.finished ? 'Used' : 'Used so far'}
            </Text>{' '}
            {used}
            {d.task && (
              <>
                {' '}
                · <TaskLink id={d.task.id}>{d.task.key}</TaskLink>
              </>
            )}
          </Text>
        </Stack>
      )}
      {/* The planner's own account of its estimate, once the work was over: its words, shown as
          text; the numbers above are the orchestrator's. */}
      {review && (
        <Stack gap="1">
          <Text size="1">
            <Text size="1" weight="medium">
              Planner
            </Text>{' '}
            {review.state === 'done'
              ? [review.verdict ? (VERDICT[review.verdict] ?? review.verdict) : null, review.cause ? `cause: ${CAUSE[review.cause] ?? review.cause}` : null]
                  .filter(Boolean)
                  .join(' · ') || 'reviewed its estimate'
              : review.state === 'failed'
                ? 'did not review its estimate'
                : 'is reviewing its estimate'}
            {review.planner_task && (
              <>
                {' '}
                · <TaskLink id={review.planner_task}>its session</TaskLink>
              </>
            )}
          </Text>
          {review.reason && (
            <Text size="1" tone="muted" breakAll>
              {review.reason}
            </Text>
          )}
          {review.lesson && (
            <Text size="1" tone="muted" breakAll>
              Lesson: {review.lesson}
            </Text>
          )}
          {(review.complexity != null || review.effort != null) && (
            <Text size="1" tone="muted">
              In hindsight: {[review.complexity != null ? `complexity ${review.complexity}` : null, review.effort != null ? `effort ${review.effort}` : null].filter(Boolean).join(', ')}
            </Text>
          )}
        </Stack>
      )}
      {d.estimates.length > 1 && (
        <Stack gap="1">
          <Text size="1" tone="muted" weight="medium">
            Every estimate
          </Text>
          {[...d.estimates].reverse().map((e) => (
            <Text key={e.id} size="1" tone="muted" breakAll>
              {e.points != null ? `${e.points} pts (complexity ${e.complexity}, effort ${e.effort})` : `${e.usage}%`} by {byWhom(e)},{' '}
              <When at={e.at} />
              {e.rationale ? ` — ${e.rationale.split('\n')[0]}` : ''}
            </Text>
          ))}
        </Stack>
      )}
    </Stack>
  )
}

/** A ticket's description and due date, read from Jira. Asked only once the owner stays on a
 *  ticket for a moment: moving through the list with the keys reads Jira once, not per row. */
function Description({ project, jiraKey, issueUrl }: { project: string; jiraKey: string; issueUrl: string }) {
  const [path, setPath] = useState<string | null>(null)
  useEffect(() => {
    const t = window.setTimeout(
      () => setPath(`${JIRA}/issue?project=${encodeURIComponent(project)}&key=${encodeURIComponent(jiraKey)}`),
      250,
    )
    return () => window.clearTimeout(t)
  }, [project, jiraKey])
  const live = useApi<LiveIssue>(path)
  const text = live.data?.description?.trim()
  return (
    <Stack gap="2">
      <Text size="1" weight="medium" tone="muted">
        Description{live.data?.due ? ` · due ${dayOf(live.data.due)}` : ''}
      </Text>
      {live.error ? (
        <Text size="1" tone="danger" breakAll>
          Could not read it from Jira: {live.error}
        </Text>
      ) : !live.data ? (
        <Text size="1" tone="muted">
          Reading it from Jira…
        </Text>
      ) : live.data.doc?.content?.length ? (
        <JiraDoc doc={live.data.doc} issueUrl={issueUrl} />
      ) : text ? (
        <Text as="p" size="2" breakAll style={{ margin: 0, whiteSpace: 'pre-wrap' }}>
          {text}
        </Text>
      ) : (
        <Text size="1" tone="muted">
          No description.
        </Text>
      )}
    </Stack>
  )
}

/** A ticket on the plan, in a few words. */
function statusOf(i: RoadmapItem): string {
  if (i.task) return `${i.task.status} · ${i.task.key}`
  if (i.start_error) return 'could not start'
  // A feature's ticket waits for its blockers before its feature releases it (see `features`).
  if (i.state === 'held') return 'waits for its blockers'
  if (i.origin === 'feature') return 'released by its feature'
  return i.origin === 'owner' ? 'planned by you' : 'approved'
}

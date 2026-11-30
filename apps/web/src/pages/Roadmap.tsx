import { useEffect, useMemo, useState, type ReactNode } from 'react'
import { useSearchParams } from 'react-router-dom'
import { MenuButton, SearchField, SectionHead } from '@/components/ui/app-shell'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { DataTable, type DataColumn, type DataRow, type TagTone } from '@/components/ui/data-table'
import { Page, PageHeader, Row, Split, Stack, Text } from '@/components/fx/layout'
import { Planner, type PlannerItem } from '@/components/fx/planner'
import { ProjectDot, useProjectColors } from '@/components/fx/project'
import * as api from '../api'
import type { JiraIssue, JiraPage, Roadmap as RoadmapT, RoadmapItem } from '../api'
import { ActionButton, ErrorNote, Loaded, When, useApi } from '../ui'
import { TaskLink } from '../peek'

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
 * Ticket titles are Jira's text, shown as text.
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

export default function Roadmap() {
  const [params, setParams] = useSearchParams()
  const sprint = params.get('sprint')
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
  const tickets = useApi<JiraPage>(jiraPath, 60_000, { keepPrevious: true })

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
      {error && <ErrorNote>{error}</ErrorNote>}
      {said && !error && (
        <Text size="1" tone="muted">
          {said}
        </Text>
      )}
      <Split
        start={
          <Tickets
            state={tickets}
            board={board.data}
            filters={filters}
            set={set}
            act={act}
          />
        }
        end={
          <Loaded state={board}>
            {(d) => (
              <PlannerPane
                d={d}
                act={act}
                pick={(id) => set('sprint', id === d.current ? '' : String(id), '')}
              />
            )}
          </Loaded>
        }
      />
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
}: {
  state: ReturnType<typeof useApi<JiraPage>>
  board: RoadmapT | null
  filters: Filters
  set: (key: string, value: string, fallback: string) => void
  act: (path: string, op: string, body: unknown) => Promise<boolean>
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
  const plannable = picked.filter((i) => !i.roadmap?.task && i.status_category !== 'done')

  const columns = useMemo<DataColumn[]>(
    () => [
      // The pane is narrow beside the planner: what decides a pick comes first, the rest scrolls.
      { key: 'summary', label: 'Ticket', type: 'title', width: '300px', editable: false },
      { key: 'fleet', label: 'Fleet', type: 'tag', width: '128px', editable: false },
      { key: 'status', label: 'Status', type: 'tag', width: '116px', editable: false },
      { key: 'est', label: 'Est.', type: 'number', width: '64px', editable: false, format: (n) => `${n}%` },
      { key: 'sprint', label: 'Jira sprint', type: 'text', width: '136px', editable: false },
      { key: 'who', label: 'Assignee', type: 'text', width: '124px', editable: false },
      { key: 'key', label: 'Jira', type: 'link', width: '72px', editable: false, display: () => 'Open' },
    ],
    [],
  )
  const rows = useMemo<DataRow[]>(
    () =>
      (d?.issues ?? []).map((i) => ({
        id: `${i.project}:${i.key}`,
        logo: <ProjectDot slug={i.project} />,
        summary: `${i.key} · ${i.summary}`,
        key: i.url,
        fleet: fleetOf(i),
        status: i.status ?? '',
        sprint: i.sprint ? (i.sprint.name ?? String(i.sprint.id)) : 'Backlog',
        who: i.me ? 'You' : i.assignee ? (i.assignee.name ?? 'Someone') : 'Unassigned',
        est: i.roadmap?.usage ?? '',
      })),
    [d],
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
            Pick tickets to plan them into this sprint or the next: anyone&apos;s, in any Jira sprint or the backlog.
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
  pick,
}: {
  d: RoadmapT
  act: (path: string, op: string, body: unknown) => Promise<boolean>
  pick: (id: number) => void
}) {
  const hue = useProjectColors()
  const per = d.sessions.length
  const cells = d.days.length * per
  const onBoard = d.items.filter((i) => i.on_board)
  const sig = JSON.stringify(
    onBoard.map((i) => [i.id, i.planned, i.state, i.task?.status, i.usage, i.pinned, i.title, i.start_error, i.origin, i.url, hue(i.project)]),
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
      })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [sig, per],
  )
  const byId = new Map(d.items.map((i) => [String(i.id), i]))
  // The current sprint's clock; the next one has not begun, an old one is all past.
  const now = d.sprint.current ? d.now.day * per + d.now.session : d.sprint.next ? null : cells
  const open = d.sprint.current || d.sprint.next
  const unplaced = onBoard.filter((i) => i.state !== 'started' && i.planned.length === 0)
  const label = (s: RoadmapT['sprints'][number]) =>
    `${s.current ? 'This sprint' : s.next ? 'Next sprint' : 'Sprint'} ${s.name} · ${s.span}`

  return (
    <Stack gap="3">
      <SectionHead
        title="Planner"
        right={
          <MenuButton
            label="Sprint"
            value={String(d.sprint.id)}
            onChange={(v) => pick(Number(v))}
            options={[...d.sprints]
              .sort((a, b) => b.starts_on.localeCompare(a.starts_on))
              .map((s) => ({ value: String(s.id), label: label(s) }))}
          />
        }
      />
      <Planner
        key={d.sprint.id}
        title={`${d.sprint.current ? 'This sprint' : d.sprint.next ? 'Next sprint' : 'Sprint'} ${d.sprint.name}`}
        note={`${d.sprint.span} · ${Math.round(d.window_minutes / 60)}-hour windows`}
        days={d.days}
        sessions={d.sessions}
        limit={d.limit}
        now={now}
        items={items}
        empty={
          d.sprint.current || d.sprint.next
            ? 'Nothing planned yet: pick tickets on the left and plan them here'
            : 'Nothing ran in this sprint'
        }
        // An old sprint is history: shown, never changed.
        onMove={open ? (id, cell) => act(PATH, 'place', { id: Number(id), day: Math.floor(cell / per), session: cell % per }) : undefined}
        onAuto={open ? (id) => void act(PATH, 'place', { id: Number(id) }) : undefined}
        onRemove={open ? (id) => void act(PATH, 'skip', { ids: [Number(id)] }) : undefined}
        onEstimate={open ? (id, usage) => void act(PATH, 'estimate', { id: Number(id), usage }) : undefined}
        onSpread={open ? () => void act(PATH, 'spread', { sprint: d.sprint.id }) : undefined}
        details={(it) => {
          const i = byId.get(it.id)
          if (!i) return null
          return (
            <Stack gap="1">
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
              {i.usage_note && (
                <Text size="1" tone="muted" breakAll>
                  {i.estimated_by ? `${i.estimated_by}: ` : ''}
                  {i.usage_note}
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
        Drag a ticket along the sprint to start it in another window; it stays where you put it until you let the plan
        place it again. A window takes two tickets, up to its usage limit; a bigger ticket runs on into the next windows.
      </Text>
    </Stack>
  )
}

/** A ticket on the plan, in a few words. */
function statusOf(i: RoadmapItem): string {
  if (i.task) return `${i.task.status} · ${i.task.key}`
  if (i.start_error) return 'could not start'
  return i.origin === 'owner' ? 'planned by you' : 'approved'
}

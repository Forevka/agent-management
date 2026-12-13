import { useEffect, useState } from 'react'
import { Link, useSearchParams } from 'react-router-dom'
import { ViewToggle } from '@/components/ui/app-shell'
import { Board, BoardCard, BoardColumn, BoardDot } from '@/components/fx/board'
import { ProjectDot, useProjectColors } from '@/components/fx/project'
import type { BoardTone } from '@/components/fx/board'
import { Page, PageHeader, Row, Stack, Text } from '@/components/fx/layout'
import { Table } from '@/components/fx/table'
import { Spinner } from '@/components/ui/spinner'
import {
  CoinIcon,
  MilestoneIcon,
  PaperclipIcon,
  PointsIcon,
  SessionsIcon,
  SparkIcon,
  WarningIcon,
} from '@/components/fx/icons'
import { EstimateCard, EstimateStatus, estimating, progressLines, waitsForOwner } from '@/components/fx/estimate'
import { ExternalBadge } from '@/components/fx/external'
import { AccountTag } from '@/components/fx/account'
import type { BoardTask } from '../api'
import { Loaded, StatusBadge, When, useApi } from '../ui'
import { FeatureCards } from './Feature'
import { TaskLink, useTaskPeek } from '../peek'
import { COST_NOTE, costLine, money } from '../usage'
import { FINISHED } from './TaskDetail'

/*
 * The fleet's work, as a board.
 *
 * One column per state a task can really be in, so the board is a picture of the fleet rather
 * than a plan someone has to keep up to date. The first column is the only derived one: whatever
 * wants the owner — an open question, a plan to approve, or a task that failed and will not move
 * again on its own. That is the column worth looking at first, so it comes first.
 */

/**
 * Whether its agent is at work this moment: a live session in the middle of a turn. Claude keeps a
 * session open for a while after it answers, and that session is idle, not working.
 */
const working = (t: BoardTask) => t.running && t.working !== false

/**
 * A task whose agent is asleep until a wakeup it armed: open work nobody is spending anything on,
 * such as an agent following its merge request between checks. Its status stays `running` (the
 * task is not finished), so without this it would sit under Running looking abandoned.
 */
const asleep = (t: BoardTask) => t.status === 'running' && !working(t) && t.wakeup !== null

/**
 * A task out of the fleet's hands and the owner's, waiting on someone else: a teammate's review, a
 * business analyst, a reply. Not while its agent is at work on it, and not while it is queued or
 * planning, which say more about where it is.
 */
const outside = (t: BoardTask) =>
  t.external != null && !working(t) && (t.status === 'running' || t.status === 'waiting')

/** A column, and which tasks fall into it. A task lands in the first one that takes it. */
const COLUMNS: {
  key: string
  title: string
  tone: BoardTone
  /** Shown even when empty: the three a reader expects to find every time. */
  always?: boolean
  empty: string
  takes: (t: BoardTask) => boolean
}[] = [
  {
    key: 'needs-you',
    title: 'Needs you',
    tone: 'warning',
    always: true,
    empty: 'Nothing is waiting on you.',
    // A failure belongs here too: nobody else will pick it up.
    takes: (t) => t.needs_you !== null || t.status === 'failed',
  },
  { key: 'queued', title: 'Queued', tone: 'default', empty: 'Nothing waiting for an agent.', takes: (t) => t.status === 'queued' },
  { key: 'planning', title: 'Planning', tone: 'info', empty: 'No plan being written.', takes: (t) => t.status === 'planning' },
  {
    key: 'running',
    title: 'Running',
    tone: 'success',
    always: true,
    empty: 'No agent is working.',
    // An agent at work always counts as running, whatever its task waits on between turns.
    takes: (t) => t.status === 'running' && !asleep(t) && !outside(t),
  },
  {
    key: 'external',
    title: 'External approval',
    tone: 'info',
    always: true,
    empty: 'Nothing waits on anyone outside the fleet.',
    // Out of the fleet's hands and the owner's: a teammate's code review, a business analyst, a
    // reply. Its agent said so, or it has a merge request out and nobody on it.
    takes: outside,
  },
  {
    key: 'waiting',
    title: 'Waiting',
    tone: 'default',
    empty: 'Nothing on a timer.',
    takes: (t) => t.status === 'waiting' || asleep(t),
  },
  { key: 'done', title: 'Done', tone: 'success', always: true, empty: 'Nothing finished today.', takes: (t) => t.status === 'done' },
  { key: 'stopped', title: 'Stopped', tone: 'default', empty: 'Nothing stopped.', takes: (t) => t.status === 'stopped' },
]

/** Which columns the owner has folded away. Kept per browser, not per fleet: it is a view. */
const FOLDED_KEY = 'fleet.board.folded'

function useFolded() {
  const [folded, setFolded] = useState<string[]>(() => {
    // Storage can be unavailable (private window, blocked site data) and must never stop the
    // board rendering, so a failed read is simply "nothing folded".
    try {
      const raw = localStorage.getItem(FOLDED_KEY)
      return raw ? (JSON.parse(raw) as string[]) : []
    } catch {
      return []
    }
  })
  const toggle = (key: string) =>
    setFolded((prev) => {
      const next = prev.includes(key) ? prev.filter((k) => k !== key) : [...prev, key]
      try {
        localStorage.setItem(FOLDED_KEY, JSON.stringify(next))
      } catch {
        // A preference that cannot be saved is still worth having for this visit.
      }
      return next
    })
  return [folded, toggle] as const
}

export default function BoardPage() {
  const [params, setParams] = useSearchParams()
  const [folded, toggleFolded] = useFolded()
  const view = params.get('view') === 'list' ? 'list' : 'board'
  // The fleet moves while the page is open; the durations below tick on their own.
  const state = useApi<{ tasks: BoardTask[] }>('/api/board', 10_000)
  const peek = useTaskPeek()
  const colorOf = useProjectColors()
  return (
    <Page fill={view === 'board'}>
      <PageHeader
        title="Board"
        description="Every task the fleet has in hand, in the state it is actually in."
        action={
          // The Kanban screen's grid/list toggle. The view is part of the URL, like every other
          // filter in this app, so a link to the board is a link to what the sender was looking at.
          <ViewToggle
            value={view === 'list' ? 'list' : 'grid'}
            onChange={(v) => {
              const next = new URLSearchParams(params)
              if (v === 'list') next.set('view', 'list')
              else next.delete('view')
              setParams(next, { replace: true })
            }}
          />
        }
      />
      {/* The features the fleet runs, one card each (see pages/Feature.tsx). */}
      <FeatureCards />
      <Loaded state={state}>
        {(d) => {
          const columns = COLUMNS.map((c) => ({ ...c, tasks: [] as BoardTask[] }))
          for (const t of d.tasks) {
            const col = columns.find((c) => c.takes(t))
            if (col) col.tasks.push(t)
          }
          if (view === 'list') return <BoardList tasks={d.tasks} />
          const shown = columns.filter((c) => c.always || c.tasks.length > 0)
          return (
            <Board>
              {shown.map((c) => (
                <BoardColumn
                  key={c.key}
                  title={c.title}
                  count={c.tasks.length}
                  tone={c.tone}
                  icon={<SparkIcon />}
                  empty={c.empty}
                  collapsed={folded.includes(c.key)}
                  onToggle={() => toggleFolded(c.key)}
                >
                  {c.tasks.map((t) => (
                    <BoardCard
                      key={t.id}
                      to={peek.to(t.id)}
                      onClick={peek.onClick(t.id)}
                      title={t.title || t.id}
                      badge={t.key}
                      mark={<SparkIcon />}
                      text={t.brief}
                      tone={cardTone(t)}
                      project={colorOf(t.project)}
                      state={<CardState task={t} />}
                      links={(t.links ?? []).map((l) => ({
                        key: `${l.kind}:${l.id}`,
                        label: l.kind === 'url' ? host(l.ref) : l.ref,
                        title: l.url ?? l.ref,
                        url: l.url,
                      }))}
                      facts={[
                        // Its ticket's size first: what the work was expected to be.
                        ...estimateFact(t),
                        {
                          icon: <SessionsIcon />,
                          value: t.sessions ?? 0,
                          title: `${t.sessions ?? 0} session(s) so far`,
                        },
                        {
                          icon: <MilestoneIcon />,
                          value: t.milestones > 0 ? `${t.milestones_done}/${t.milestones}` : '—',
                          title:
                            t.milestones > 0
                              ? `${t.milestones_done} of ${t.milestones} steps done`
                              : 'No checklist yet',
                        },
                        // What it produced, only once there is something: a count, because the
                        // titles belong on the task's page.
                        ...((t.attachments ?? []).length > 0
                          ? [
                              {
                                icon: <PaperclipIcon />,
                                value: (t.attachments ?? []).length,
                                title: (t.attachments ?? []).map((a) => a.title).join('\n'),
                              },
                            ]
                          : []),
                        // What it cost so far, once a turn has ended.
                        ...(t.cost
                          ? [
                              {
                                icon: <CoinIcon />,
                                value: money(t.cost.usd),
                                title: `${costLine(t.cost)}\n${COST_NOTE}`,
                              },
                            ]
                          : []),
                        // Which Claude account it runs under, once projects have accounts.
                        ...(t.account
                          ? [
                              {
                                icon: null,
                                value: <AccountTag account={t.account} compact />,
                                title: t.account.fallback
                                  ? `${t.account.label}: its project's fallback account`
                                  : `Claude account: ${t.account.label}`,
                              },
                            ]
                          : []),
                      ]}
                    />
                  ))}
                </BoardColumn>
              ))}
            </Board>
          )
        }}
      </Loaded>
    </Page>
  )
}

/**
 * A card's estimate, for a task with a ticket: the ticket's points, with the whole estimate and
 * the work so far against it on hover; a spinner and the time since the ask while it is being
 * estimated; a dash when it has none (the ask is the task panel's or the roadmap's: a button
 * cannot sit inside a card that is itself a link).
 */
function estimateFact(t: BoardTask) {
  const k = t.ticket
  if (!k) return []
  const icon = <PointsIcon />
  if (estimating(k.estimate, k.estimate_request) && k.estimate_request) {
    return [
      {
        icon,
        // The fact lays its parts out in a row with a gap, so the two need no wrapper.
        value: (
          <>
            <Spinner size={10} label="Being estimated" />
            <Elapsed since={k.estimate_request.asked_at} />
          </>
        ),
        title: `${k.key} is being estimated by ${k.estimate_request.asked_of === 'planner' ? 'the planner' : 'the orchestrator'}`,
      },
    ]
  }
  if (k.estimate?.points != null) {
    return [
      {
        icon,
        value: `${k.estimate.points} pts`,
        title: `${k.key}: ${k.estimate.points} points`,
        hover: <EstimateCard e={k.estimate} ticket={k.key} more={progressLines(k.estimate, k.progress, FINISHED.includes(t.status))} />,
      },
    ]
  }
  // Nobody but the owner estimates it (its project's own Claude account, and no planner).
  if (waitsForOwner(k.estimate, k.estimate_request)) {
    return [{ icon, value: 'Your estimate', title: `${k.key} waits for your estimate: its project runs under its own Claude account and no planner serves it` }]
  }
  // Said as the roadmap's Size says it: a share of a window guessed with no points is not an
  // estimate either, but it is something.
  const why =
    k.estimate_request?.state === 'failed'
      ? 'was asked for an estimate and nobody answered'
      : k.estimate
        ? `is sized as ${k.estimate.usage}% of a window, with no points`
        : 'is not estimated yet'
  return [{ icon, value: '–', title: `${k.key} ${why}; ask for one from the task` }]
}

/** The colour a card carries: what it means, never decoration. */
function cardTone(t: BoardTask): BoardTone {
  if (t.status === 'failed') return 'danger'
  if (t.needs_you) return t.needs_you.blocking ? 'danger' : 'warning'
  if (outside(t)) return 'info'
  if (t.status === 'running') return 'success'
  if (t.status === 'done') return 'success'
  if (t.status === 'planning') return 'info'
  return 'default'
}

/**
 * The one line that says where a task stands.
 *
 * Anything still costing time counts up, because the number is the point: how long an agent has
 * been held up, or how long it has been working. Anything settled says how long ago instead.
 */
function CardState({ task: t }: { task: BoardTask }) {
  if (t.needs_you) {
    return (
      <>
        <WarningIcon />
        Waiting for you · <Elapsed since={t.needs_you.since} />
      </>
    )
  }
  if (t.status === 'failed') return <><BoardDot tone="danger" />Failed · <When at={t.since} /></>
  if (t.status === 'stopped') return <><BoardDot />Stopped · <When at={t.since} /></>
  if (t.status === 'done') return <><BoardDot tone="success" />Done · <When at={t.since} /></>
  if (working(t)) return <><BoardDot tone="success" spin /><Elapsed since={t.since} /></>
  // Waiting on someone outside the fleet: who, in a word anyone on the team reads at a glance,
  // and for how long. The note (whom, what for) is on hover and on the task's page.
  if (outside(t) && t.external) {
    return (
      <>
        <ExternalBadge external={t.external} />
        <Elapsed since={t.external.since} />
      </>
    )
  }
  // Asleep until a wakeup: when it will look again matters more than how long it has slept.
  if (asleep(t) && t.wakeup) {
    return t.wakeup.at ? (
      <><BoardDot />Next check <When at={t.wakeup.at} /></>
    ) : (
      <><BoardDot />Waiting for a condition</>
    )
  }
  // Nothing is being spent on the work right now, but for three different reasons: no agent is
  // free, the agent is waiting on a question, or its session is simply between turns.
  const idle = t.status === 'queued' ? 'Queued' : t.status === 'waiting' ? 'Waiting' : 'Idle'
  return <><BoardDot />{idle} · <Elapsed since={t.since} /></>
}

/** A URL shown as its host, since a whole URL will not fit a chip. */
function host(url: string): string {
  try {
    return new URL(url).host.replace(/^www\./, '')
  } catch {
    // Not a URL the browser can parse; show the start of it rather than nothing.
    return url.slice(0, 24)
  }
}

/** A duration that counts up while the page is open, as `6m 17s`. */
function Elapsed({ since }: { since: string }) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(id)
  }, [])
  const secs = Math.max(0, Math.round((now - new Date(since).getTime()) / 1000))
  // Days, past one: a review or a business analyst can keep a task waiting for a week.
  const d = Math.floor(secs / 86400)
  const h = Math.floor((secs % 86400) / 3600)
  const m = Math.floor((secs % 3600) / 60)
  const s = secs % 60
  return <span>{d > 0 ? `${d}d ${h}h` : h > 0 ? `${h}h ${m}m` : m > 0 ? `${m}m ${s}s` : `${s}s`}</span>
}

/** The same work as rows, for when there is more of it than a board reads well. */
function BoardList({ tasks }: { tasks: BoardTask[] }) {
  return (
    <Table
      rows={tasks}
      rowKey={(t) => t.id}
      empty="The fleet has nothing in hand"
      columns={[
        {
          key: 'task',
          header: 'Task',
          width: '42%',
          cell: (t) => (
            <Stack gap="1">
              <TaskLink id={t.id}>{t.title || t.id}</TaskLink>
              <Row gap="2">
                <ProjectDot slug={t.project} />
                <Text size="1" tone="muted" mono>
                  {t.key} · {t.id}
                </Text>
                {/* Straight to the task page's edit form, which is part of its URL. */}
                <Link to={`/tasks/${t.id}?edit=1`} className="fx-link" data-muted="">
                  <Text size="1">Edit</Text>
                </Link>
              </Row>
            </Stack>
          ),
        },
        {
          key: 'state',
          header: 'State',
          cell: (t) =>
            t.needs_you ? (
              <Text size="1" tone={t.needs_you.blocking ? 'danger' : 'warning'}>
                needs you · {t.needs_you.kind}
              </Text>
            ) : outside(t) && t.external ? (
              <ExternalBadge external={t.external} />
            ) : (
              <StatusBadge status={t.status} running={t.running} working={t.working} />
            ),
        },
        { key: 'agent', header: 'Agent', secondary: true, cell: (t) => <Text size="1">{t.agent ?? '—'}</Text> },
        {
          key: 'size',
          header: 'Size',
          cell: (t) =>
            t.ticket ? (
              <EstimateStatus
                e={t.ticket.estimate}
                request={t.ticket.estimate_request}
                more={progressLines(t.ticket.estimate, t.ticket.progress, FINISHED.includes(t.status))}
              />
            ) : (
              <Text size="1" tone="muted">
                —
              </Text>
            ),
        },
        {
          key: 'sessions',
          header: 'Sessions',
          align: 'end',
          numeric: true,
          cell: (t) => <Text size="1">{t.sessions ?? 0}</Text>,
        },
        {
          key: 'steps',
          header: 'Steps',
          align: 'end',
          numeric: true,
          cell: (t) => <Text size="1">{t.milestones > 0 ? `${t.milestones_done}/${t.milestones}` : '—'}</Text>,
        },
        { key: 'touched', header: 'Touched', align: 'end', cell: (t) => <When at={t.updated_at} /> },
      ]}
    />
  )
}

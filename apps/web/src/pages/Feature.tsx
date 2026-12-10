import { useParams, Link, useNavigate } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { DropdownMenu, type DropdownMenuItem } from '@/components/ui/dropdown-menu-clean'
import { CaseModel, type CaseMilestone, type CaseStage, type CaseTask } from '@/components/ui/case-model'
import { ProjectCard, type ProjectOption } from '@/components/ui/project-card'
import { Page, PageHeader, Row, Section, Stack, Text } from '@/components/fx/layout'
import { Note } from '@/components/fx/note'
import { RefCode, RefText } from '@/components/fx/refs'
import * as api from '../api'
import type { Item } from '../api'
import { ItemCard, isOpen } from './TaskDetail'
import { TaskLink } from '../peek'
import { ErrorNote, Loaded, useApi } from '../ui'
import { useState, type ReactNode } from 'react'

/*
 * A feature (see the orchestrator's `features`): one ticket's work split into tickets, planned and
 * run by its feature owner. Its plan is drawn with affectUI's Case Model: a stage per wave, each
 * ticket a task that starts once what it waits on is done (its fellow tickets, others' tickets),
 * the milestones of the plan, and the plan itself as the owner's approval while it waits for them.
 * The model shows the case as it stands (`states`, a fleet patch), not a run of its own. Every
 * title and reason here is Jira's or the feature owner's text, shown as text.
 */

type Member = {
  key: string
  wave: number
  state: string
  mine: boolean
  why: string
  title: string | null
  jira_status: string | null
  by: string | null
  task: { id: string; key: string | null; status: string | null } | null
  /** `done`: finished, or a fellow ticket taken off the plan: it holds nothing back. */
  waits_on: { key: string; why: string; outside: boolean; done: boolean }[]
  /** The sprint it is due in: the owner's move, else the sooner of the plan's and Jira's. */
  sprint: SprintT | null
  plan_sprint: SprintT | null
  /** Its Jira sprint, as Jira's text; `sooner`: it brings the ticket on before the plan would. */
  jira_sprint: { name: string; state: string; sooner: boolean } | null
  /** The owner moved it here (its page or the roadmap): that outranks the plan and Jira. */
  pinned: boolean
  start_now: boolean
  /** The fleet sprint whose roadmap it is on, when it is on one. */
  on_roadmap: string | null
  /** Built by the feature owner in the feature's branch: where, and at which commit (its word). */
  built: { at: string; repo: string | null; branch: string | null; commit: string | null; note: string | null } | null
}
/** A fleet sprint counted from the current one (0); one past the next has no name yet. */
type SprintT = { offset: number; name: string | null; span: string }
type FeatureT = {
  task: string
  key: string
  project: string
  root: string
  title: string | null
  state: string
  area: string
  plan_version: number
  draft: boolean
  plan_item: number | null
  owner: { id: string; name: string } | null
  branching: { strategy: string; branch?: string; base?: string; why?: string; landing: string } | null
  /** The owner's own tickets by where they stand (`built`: 3, `done`: 2, …). */
  progress: Record<string, number>
  waves: { id: string; label: string; keys: string[]; parallel: number; sprint?: string }[]
  milestones: { id: string; label: string; after: string[] }[]
  members: Member[]
  /** Tickets the owner took off the plan. */
  removed: { key: string; title: string | null }[]
  /** The sprints a ticket may be moved to: the current one, the next, and a few after. */
  sprints: SprintT[]
  outside: { key: string; who: string; why: string; title: string | null; done: boolean }[]
  /** Everything it put to the owner, newest first: what is open, and what was decided. */
  items: Item[]
}

const STATE_TEXT: Record<string, string> = {
  planned: 'planned',
  held: 'waits for its blockers',
  released: 'released, starts in its window',
  started: 'in progress',
  built: 'built in the feature branch',
  done: 'done',
}

/** Its work is in: done, or built in the feature's branch by the feature owner. */
const landed = (m: { state: string }) => m.state === 'done' || m.state === 'built'

/** `feature/x at 90bed86`, `in api`, as the feature owner said it. */
function builtText(b: NonNullable<Member['built']>): string {
  const where = [b.branch, b.repo ? `in ${b.repo}` : null].filter(Boolean).join(' ')
  const at = b.commit ? ` at ${b.commit.slice(0, 10)}` : ''
  return `${where}${at}`
}

/** `5 of 12 landed · 3 built · 2 done · 1 in progress`, for the page's header. */
function progressText(p: Record<string, number>): string | null {
  const total = Object.values(p).reduce((a, b) => a + b, 0)
  if (!total) return null
  const parts = [
    p.built ? `${p.built} built` : null,
    p.done ? `${p.done} done` : null,
    p.started ? `${p.started} in progress` : null,
  ].filter(Boolean)
  const landedN = (p.built ?? 0) + (p.done ?? 0)
  return [`${landedN} of ${total} landed`, ...parts].join(' · ')
}

const FEATURE_STATE: Record<string, [string, 'info' | 'success' | 'warning' | 'neutral']> = {
  planning: ['Planning', 'warning'],
  active: ['Running', 'info'],
  dormant: ['Asleep: owns its area', 'neutral'],
  retired: ['Retired', 'neutral'],
}

/** The approval of the plan, as a person's task in the case. */
const APPROVAL = 'owner-approval'

export default function Feature() {
  const { id = '' } = useParams()
  const state = useApi<FeatureT>(`/api/features/${encodeURIComponent(id)}`, 15_000)
  return (
    <Page wide>
      <Loaded state={state}>{(f) => <FeatureBody f={f} reload={state.reload} />}</Loaded>
    </Page>
  )
}

function FeatureBody({ f, reload }: { f: FeatureT; reload: () => Promise<unknown> | void }) {
  const [error, setError] = useState<string | null>(null)
  const moves = useMoves(f, reload)
  const waveIds = f.waves.map((w) => w.id)
  // Each wave's sprint in its name (first, so a long label cuts its own words, not the sprint).
  const stages: CaseStage[] = f.waves.map((w, n) => {
    const sprint = waveSprint(f.members.filter((m) => m.wave === n))
    return { id: w.id, label: `Wave ${n + 1}${sprint ? ` · ${sprint}` : ''}${w.label ? ` · ${w.label}` : ''}` }
  })
  // On each wave's corner, the menu that moves every ticket of it not started yet.
  const stageExtra: Record<string, ReactNode> = {}
  if (moves.running) {
    f.waves.forEach((w, n) => {
      const free = f.members.filter((m) => m.wave === n && movable(m)).map((m) => m.key)
      if (!free.length) return
      stageExtra[w.id] = (
        <DropdownMenu
          align="end"
          title={`Wave ${n + 1}: ${free.length} ${free.length === 1 ? 'ticket' : 'tickets'} not started`}
          items={moves.menu(free)}
          // The case's own button: Case Model resets every other button inside it.
          trigger={({ triggerProps }) => (
            <button type="button" className="ui-csm__btn" disabled={moves.busy} aria-label={`Move wave ${n + 1}`} {...triggerProps}>
              Move
            </button>
          )}
        />
      )
    })
  }
  const byKey = new Map(f.members.map((m) => [m.key, m]))
  if (f.outside.length) stages.push({ id: 'outside', label: 'Waits on others' })
  // Before a plan is approved there are no waves yet: the plan itself is the case.
  if (!stages.length) stages.push({ id: 'plan', label: 'Plan' })
  const tasks: CaseTask[] = [
    ...f.members.map((m) => ({
      id: m.key,
      stage: waveIds[m.wave] ?? stages[0].id,
      label: m.title ? `${m.key} · ${m.title}` : m.key,
      kind: 'agent' as const,
      // Not started yet: the sprint it is due in, where its agent's name goes once it runs.
      by:
        m.by ??
        (m.state === 'done'
          ? 'done'
          : m.state === 'built'
            ? 'built by the feature owner'
            : m.sprint
              ? `${sprintShort(m.sprint)} · not started`
              : 'not started'),
      agentId: m.task?.id ?? m.key,
      entry: m.waits_on.map((w) => w.key),
    })),
    ...f.outside.map((x) => ({
      id: x.key,
      stage: 'outside',
      label: x.title ? `${x.key} · ${x.title}` : x.key,
      kind: 'person' as const,
      by: x.who || 'someone else',
    })),
  ]
  if (f.plan_item) {
    tasks.push({ id: APPROVAL, stage: stages[0].id, label: 'Approve the feature’s plan', kind: 'person', by: 'You' })
  }
  const milestones: CaseMilestone[] = f.milestones.map((m) => ({
    id: `m:${m.id}`,
    stage: waveIds[Math.max(...m.after.map((k) => f.members.find((x) => x.key === k)?.wave ?? 0), 0)] ?? stages[0].id,
    label: m.label,
    entry: m.after,
  }))
  const states: Record<string, 'waiting' | 'active' | 'approval' | 'done'> = {}
  // Built in the feature's branch counts as landed: what waits on it goes ahead.
  for (const m of f.members) states[m.key] = landed(m) ? 'done' : m.state === 'started' ? 'active' : 'waiting'
  for (const x of f.outside) states[x.key] = x.done ? 'done' : 'waiting'
  for (const m of f.milestones) states[`m:${m.id}`] = m.after.every((k) => states[k] === 'done') ? 'done' : 'waiting'
  if (f.plan_item) states[APPROVAL] = 'approval'
  const [label, tone] = FEATURE_STATE[f.state] ?? [f.state, 'neutral']
  const approve = async () => {
    if (!f.plan_item) return
    setError(null)
    try {
      await api.act(`/api/items/${f.plan_item}`, 'approve', {})
      await reload()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }
  return (
    <>
      <PageHeader
        title={`Feature ${f.root}${f.title ? ` · ${f.title}` : ''}`}
        description={f.area || undefined}
        meta={
          <Row gap="2">
            <Badge tone={tone} dot>
              {label}
            </Badge>
            <TaskLink id={f.task}>{f.key}</TaskLink>
            {progressText(f.progress ?? {}) && (
              <Text size="1" tone="muted">
                {progressText(f.progress ?? {})}
              </Text>
            )}
            {f.owner && (
              <Text size="1" tone="muted">
                owned by {f.owner.name}
              </Text>
            )}
          </Row>
        }
      />
      {error && <ErrorNote>{error}</ErrorNote>}
      {/* What the last move did, or why it could not: over the case, where it is pressed most. */}
      {moves.error && <ErrorNote>{moves.error}</ErrorNote>}
      {moves.said && <Note tone="success">{moves.said}</Note>}
      {f.plan_item && (
        <Note tone="info">
          Its plan waits for you: <Link to={`/items/${f.plan_item}`} className="fx-link">read it and approve it</Link>, or approve it on the
          case below.
        </Note>
      )}
      {f.state === 'planning' && !f.plan_item && <Note tone="info">The feature owner is working out its plan.</Note>}
      <CaseModel
        key={`${f.task}:${f.plan_version}:${f.plan_item ?? ''}`}
        name={f.root}
        detail={f.title ?? undefined}
        stages={stages}
        tasks={tasks}
        milestones={milestones}
        states={states}
        autoApprove={false}
        loop={false}
        onApprove={(id) => id === APPROVAL && void approve()}
        stageExtra={stageExtra}
        cardExtra={(id) => {
          const m = byKey.get(id)
          return m ? <TicketCard m={m} moves={moves} /> : null
        }}
      />
      {f.branching && (
        <Text size="2" tone="muted">
          {`Lands ${f.branching.landing}`}
          {f.branching.why ? `: ${f.branching.why}` : ''}
        </Text>
      )}
      {/* What it asked the owner, as a task's page lists it: what waits, then a record
          of what was decided. */}
      {f.items.filter(isOpen).length > 0 && (
        <Section title="Waiting on you">
          <Stack gap="2">
            {f.items.filter(isOpen).map((i) => (
              <ItemCard key={i.id} item={i} />
            ))}
          </Stack>
        </Section>
      )}
      {f.items.filter((i) => !isOpen(i)).length > 0 && (
        <Section title="Decided">
          <Stack gap="2">
            {f.items
              .filter((i) => !isOpen(i))
              .map((i) => (
                <ItemCard key={i.id} item={i} answered />
              ))}
          </Stack>
        </Section>
      )}
      <TicketPlan f={f} moves={moves} />
    </>
  )
}

/** The owner's moves of a feature's tickets, shared by the case and the list below it. */
type Moves = {
  busy: boolean
  said: string | null
  error: string | null
  /** Only a running feature's tickets move. */
  running: boolean
  act: (op: string, keys: string[], to?: string) => Promise<void>
  /** The menu for some tickets: one, or every movable one of a wave. */
  menu: (keys: string[], one?: Member) => DropdownMenuItem[]
  /** A started ticket whose task failed or was stopped: it can only come off the plan. */
  giveUp: (m: Member) => DropdownMenuItem[]
  /** A ticket built in the feature's branch: it can only come off the plan. */
  removeBuilt: (m: Member) => DropdownMenuItem[]
}

function useMoves(f: FeatureT, reload: () => Promise<unknown> | void): Moves {
  const [busy, setBusy] = useState(false)
  const [said, setSaid] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const act = async (op: string, keys: string[], to?: string) => {
    if (!keys.length) return
    setBusy(true)
    setError(null)
    setSaid(null)
    try {
      const r = await api.act<{ done: string }>(`/api/features/${encodeURIComponent(f.task)}`, op, { keys, to })
      setSaid(r.done)
      await reload()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }
  const menu = (keys: string[], one?: Member): DropdownMenuItem[] => [
    ...f.sprints.map((s) => ({
      label: s.offset === 0 ? 'Into this sprint' : s.offset === 1 ? 'Into the next sprint' : `In ${s.offset} sprints`,
      description: sprintText(s),
      checked: one ? one.pinned && one.sprint?.offset === s.offset : undefined,
      onSelect: () => void act('move', keys, s.offset === 0 ? 'current' : s.offset === 1 ? 'next' : `+${s.offset}`),
    })),
    {
      label: 'Back where the plan puts it',
      description: 'The plan’s sprint, or its Jira sprint when that is sooner',
      divider: true,
      disabled: one ? !one.pinned : false,
      onSelect: () => void act('move', keys, 'plan'),
    },
    {
      label: 'Start now',
      description: 'In this sprint at once, without waiting for what it waits on',
      disabled: one ? one.start_now : false,
      onSelect: () => void act('start_now', keys),
    },
    // One ticket at a time: a whole wave gone at one slip of the pointer is too much.
    ...(one
      ? [
          {
            label: 'Remove from the plan',
            description: 'The feature no longer runs it; you can put it back',
            danger: true,
            divider: true,
            onSelect: () => void act('drop', keys),
          },
        ]
      : []),
  ]
  const giveUp = (m: Member): DropdownMenuItem[] => [
    {
      label: 'Remove from the plan',
      description: 'Its task ended without finishing; what waits on it stops waiting',
      danger: true,
      onSelect: () => void act('drop', [m.key]),
    },
  ]
  const removeBuilt = (m: Member): DropdownMenuItem[] => [
    {
      label: 'Remove from the plan',
      description: 'Built in the feature branch, but the feature should not count it',
      danger: true,
      onSelect: () => void act('drop', [m.key]),
    },
  ]
  return { busy, said, error, running: f.state === 'active', act, menu, giveUp, removeBuilt }
}

/** `S-2`, or how far off a sprint not made yet is. */
const sprintShort = (s: SprintT) => s.name ?? `in ${s.offset} sprints`

/** Where a wave's tickets not done yet run: one sprint, the first to the last, or none. */
function waveSprint(list: Member[]): string | null {
  const open = list.filter((m) => !landed(m) && m.sprint)
  if (!open.length) return list.length && list.every(landed) ? (list.every((m) => m.state === 'done') ? 'done' : 'built') : null
  const sorted = [...open].sort((a, b) => a.sprint!.offset - b.sprint!.offset)
  const first = sprintShort(sorted[0].sprint!)
  const last = sprintShort(sorted[sorted.length - 1].sprint!)
  return first === last ? first : `${first}–${last}`
}

/** A ticket's card on the case: its sprint, where that comes from, and its moves. */
function TicketCard({ m, moves }: { m: Member; moves: Moves }) {
  const waiting = !landed(m) && m.state !== 'started'
  const can = moves.running && (movable(m) || givenUp(m) || m.state === 'built')
  if (!waiting && !can && !m.task && !m.built) return null
  return (
    <Stack gap="2" style={{ padding: '2px 6px 4px' }}>
      {m.built && (
        <Text size="1" tone="muted">
          Built: {builtText(m.built)}
        </Text>
      )}
      {waiting && m.sprint && (
        <Row gap="2">
          <SprintBadge s={m.sprint} />
          <Text size="1" tone="muted">
            {sprintText(m.sprint)}
            {m.start_now ? ' · starts now' : m.pinned ? ' · moved by you' : ''}
          </Text>
        </Row>
      )}
      <SprintSources m={m} waits={false} />
      <Row gap="2" justify="between">
        {m.task ? <TaskLink id={m.task.id}>{m.task.key ?? m.task.id}</TaskLink> : <span />}
        {can && (
          <DropdownMenu
            align="end"
            title={m.key}
            items={movable(m) ? moves.menu([m.key], m) : m.state === 'built' ? moves.removeBuilt(m) : moves.giveUp(m)}
            trigger={({ triggerProps }) => (
              <button type="button" className="ui-csm__btn" disabled={moves.busy} aria-label={`Move ${m.key}`} {...triggerProps}>
                Move
              </button>
            )}
          />
        )}
      </Row>
    </Stack>
  )
}

/** A ticket can be moved while it has not started (or finished) yet. */
const movable = (m: Member) => m.mine && ['planned', 'held', 'released'].includes(m.state)

/** Started, but its task failed or was stopped: it holds what waits on it back until removed. */
const givenUp = (m: Member) => m.mine && m.state === 'started' && ['failed', 'stopped'].includes(m.task?.status ?? '')

/** `S-2 · 7 Dec – 20 Dec`, or the days alone for a sprint not made yet. */
const sprintText = (s: SprintT) => (s.name ? `${s.name} · ${s.span}` : s.span)

/** The current sprint is `info`; a later one is quiet. */
function SprintBadge({ s }: { s: SprintT }) {
  return (
    <Badge tone={s.offset === 0 ? 'info' : 'neutral'} dot={s.offset === 0}>
      {s.offset === 0 ? 'This sprint' : s.offset === 1 ? 'Next sprint' : `In ${s.offset} sprints`}
    </Badge>
  )
}

/**
 * The feature's tickets wave by wave, with the sprint each is due in, and the owner's moves: a
 * wave or one ticket into a sprint (this one, the next, a later one) or back where the plan and
 * Jira put it, started now whatever it waits on, or taken off the plan. The server decides what
 * may move; this only offers what it would accept.
 */
function TicketPlan({ f, moves }: { f: FeatureT; moves: Moves }) {
  const { busy, running, act, menu, giveUp } = moves
  const waves = f.waves.length ? f.waves : [{ id: 'plan', label: '', keys: [], parallel: 1 }]
  return (
    <Section
      title="Its tickets"
      description="The sprint each starts in. Moving one here outranks both the plan and Jira; a ticket still starts only once what it waits on is done, unless you start it now."
    >
      <Stack gap="4">
        {waves.map((w, n) => {
          const list = f.members.filter((m) => m.wave === n)
          if (!list.length) return null
          const free = list.filter(movable).map((m) => m.key)
          return (
            <Stack key={w.id} gap="2">
              <Row gap="2" justify="between">
                <Row gap="2">
                  <Text size="2" weight="strong">
                    Wave {n + 1}
                    {w.label ? ` · ${w.label}` : ''}
                  </Text>
                  <Text size="1" tone="muted">
                    {w.parallel} at a time
                  </Text>
                </Row>
                {running && free.length > 0 && (
                  <DropdownMenu
                    align="end"
                    title={`Wave ${n + 1}: ${free.length} ${free.length === 1 ? 'ticket' : 'tickets'} not started`}
                    items={menu(free)}
                    trigger={({ triggerProps }) => (
                      <Button size="sm" variant="secondary" loading={busy} {...triggerProps}>
                        Move wave
                      </Button>
                    )}
                  />
                )}
              </Row>
              {list.map((m) => (
                <Row key={m.key} gap="3" align="start" wrap={false}>
                  <Text size="2" weight="medium" mono>
                    <RefCode code={m.key} />
                  </Text>
                  <Stack gap="1" style={{ flex: 1, minWidth: 0 }}>
                    <Text size="2" breakAll>
                      {m.title ?? m.key}
                    </Text>
                    <Row gap="2">
                      {!landed(m) && m.state !== 'started' && m.sprint && <SprintBadge s={m.sprint} />}
                      {m.state === 'built' && (
                        <Badge tone="success" dot>
                          Built
                        </Badge>
                      )}
                      <Text size="1" tone="muted" breakAll>
                        {!landed(m) && m.state !== 'started' && m.sprint ? `${sprintText(m.sprint)} · ` : ''}
                        {m.start_now && !landed(m) ? 'starts now, whatever it waits on' : (STATE_TEXT[m.state] ?? m.state)}
                        {m.built && ` · ${builtText(m.built)}`}
                        {m.pinned && !m.start_now && ' · moved by you'}
                        {m.task && (
                          <>
                            {' · '}
                            <TaskLink id={m.task.id}>{m.task.key ?? m.task.id}</TaskLink>
                            {m.task.status ? ` ${m.task.status}` : ''}
                          </>
                        )}
                      </Text>
                    </Row>
                    <SprintSources m={m} />
                    {m.why && (
                      <Text size="1" tone="muted" breakAll>
                        <RefText text={m.why} />
                      </Text>
                    )}
                  </Stack>
                  {running && (movable(m) || givenUp(m) || m.state === 'built') && (
                    <DropdownMenu
                      align="end"
                      title={m.key}
                      items={movable(m) ? menu([m.key], m) : m.state === 'built' ? moves.removeBuilt(m) : giveUp(m)}
                      trigger={({ triggerProps }) => (
                        <Button size="sm" variant="ghost" loading={busy} aria-label={`Move ${m.key}`} {...triggerProps}>
                          Move
                        </Button>
                      )}
                    />
                  )}
                </Row>
              ))}
            </Stack>
          )
        })}
        {!f.members.length && (
          <Text size="2" tone="muted">
            No tickets yet: they come with its approved plan.
          </Text>
        )}
        {f.removed.length > 0 && (
          <Stack gap="2">
            <Text size="2" weight="strong">
              Off the plan
            </Text>
            {f.removed.map((r) => (
              <Row key={r.key} gap="3" wrap={false}>
                <Text size="2" weight="medium" mono>
                  <RefCode code={r.key} />
                </Text>
                <Text size="2" tone="muted" breakAll style={{ flex: 1, minWidth: 0 }}>
                  {r.title ?? r.key}
                </Text>
                {(running || f.state === 'dormant') && (
                  <Button size="sm" variant="ghost" loading={busy} onClick={() => void act('restore', [r.key])}>
                    Put back
                  </Button>
                )}
              </Row>
            ))}
          </Stack>
        )}
      </Stack>
    </Section>
  )
}

/** Where its sprint comes from, and what it still waits on: the plan, Jira, its blockers. */
function SprintSources({ m, waits = true }: { m: Member; waits?: boolean }) {
  if (landed(m) || m.state === 'started') return null
  if (!waits && !m.plan_sprint && !m.jira_sprint && !m.on_roadmap) return null
  const open = m.waits_on.filter((w) => !w.done)
  const parts: string[] = []
  if (m.plan_sprint) parts.push(`plan: ${sprintText(m.plan_sprint)}`)
  if (m.jira_sprint) parts.push(`Jira: ${m.jira_sprint.name} (${m.jira_sprint.state})${m.jira_sprint.sooner && !m.pinned ? ', sooner, so it counts' : ''}`)
  if (m.on_roadmap) parts.push(`on the roadmap of ${m.on_roadmap}`)
  return (
    <Text size="1" tone="muted" breakAll>
      {parts.join(' · ')}
      {waits && open.length > 0 && !m.start_now && (
        <>
          {parts.length > 0 && ' · '}
          waits on{' '}
          {open.map((w, i) => (
            <span key={w.key}>
              {i > 0 && ', '}
              <RefCode code={w.key} />
            </span>
          ))}
        </>
      )}
    </Text>
  )
}

type FeatureCardT = {
  task: string
  key: string | null
  project: string
  root: string
  title: string
  state: string
  owner: string | null
  needs_you: number
  members: { key: string; state: string; by: string | null }[]
  /** What it waits on the owner for now. */
  open_items?: Item[]
}

/** What a feature's card says it is doing: one option each, picked by the server's state. */
const CARD_STATUSES: ProjectOption[] = [
  { id: 'planning', label: 'Planning', tone: 'violet' },
  { id: 'needs_you', label: 'Needs you', tone: 'red' },
  { id: 'active', label: 'In progress', tone: 'amber' },
  { id: 'dormant', label: 'Asleep', tone: 'gray' },
  { id: 'done', label: 'Done', tone: 'green' },
]
const noop = () => {}

/**
 * The fleet's features as affectUI Project Cards (the board, the roadmap): the ring is the
 * feature's tickets, the faces are the agents on them. Read-only: the ticks and the status are the
 * fleet's to change, so the card's own pickers change nothing. Nothing at all shows while there
 * is no feature.
 */
export function FeatureCards({ project }: { project?: string }) {
  const navigate = useNavigate()
  const q = project ? `?project=${encodeURIComponent(project)}` : ''
  const state = useApi<{ features: FeatureCardT[] }>(`/api/features${q}`, 30_000)
  const list = state.data?.features ?? []
  if (!list.length) return null
  return (
    <Row gap="3">
      {list.map((f) => {
        const done = f.members.length > 0 && f.members.every((m) => m.state === 'done')
        const status = f.needs_you > 0 ? 'needs_you' : f.state === 'dormant' && done ? 'done' : f.state
        const names = [...new Set([f.owner, ...f.members.map((m) => m.by)].filter((n): n is string => !!n))]
        return (
          <ProjectCard
            key={f.task}
            title={`${f.root} · ${f.title}`}
            // The ring counts what has landed: done, or built in the feature branch.
            tasks={f.members.map((m) => ({ id: m.key, label: `${m.key} · ${STATE_TEXT[m.state] ?? m.state}`, done: landed(m), assignee: m.by ?? undefined }))}
            onTasksChange={noop}
            statuses={CARD_STATUSES}
            status={status}
            onStatusChange={noop}
            members={names.map((name) => ({ name }))}
            action={{ label: 'Open', onClick: () => navigate(`/features/${encodeURIComponent(f.task)}`) }}
            // What waits on the owner opens from the card itself; its page has every decision.
            hint={
              f.open_items?.length ? (
                <>
                  Waiting on you:{' '}
                  {f.open_items.map((i, n) => (
                    <span key={i.id}>
                      {n > 0 && ', '}
                      <RefCode code={`Q-${i.id}`} />
                    </span>
                  ))}
                </>
              ) : undefined
            }
            trigger="click"
          />
        )
      })}
    </Row>
  )
}

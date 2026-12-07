import { useParams, Link, useNavigate } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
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
import { useState } from 'react'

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
  waits_on: { key: string; why: string; outside: boolean }[]
}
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
  branching: { strategy: string; branch?: string; base?: string; why?: string } | null
  waves: { id: string; label: string; keys: string[]; parallel: number; sprint?: string }[]
  milestones: { id: string; label: string; after: string[] }[]
  members: Member[]
  outside: { key: string; who: string; why: string; title: string | null; done: boolean }[]
  /** Everything it put to the owner, newest first: what is open, and what was decided. */
  items: Item[]
}

const STATE_TEXT: Record<string, string> = {
  planned: 'planned',
  held: 'waits for its blockers',
  released: 'released, starts in its window',
  started: 'in progress',
  done: 'done',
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
  const [error, setError] = useState<string | null>(null)

  return (
    <Page wide>
      <Loaded state={state}>
        {(f) => {
          const waveIds = f.waves.map((w) => w.id)
          const stages: CaseStage[] = f.waves.map((w, n) => ({ id: w.id, label: `Wave ${n + 1}${w.label ? ` · ${w.label}` : ''}` }))
          if (f.outside.length) stages.push({ id: 'outside', label: 'Waits on others' })
          // Before a plan is approved there are no waves yet: the plan itself is the case.
          if (!stages.length) stages.push({ id: 'plan', label: 'Plan' })
          const tasks: CaseTask[] = [
            ...f.members.map((m) => ({
              id: m.key,
              stage: waveIds[m.wave] ?? stages[0].id,
              label: m.title ? `${m.key} · ${m.title}` : m.key,
              kind: 'agent' as const,
              by: m.by ?? (m.state === 'done' ? 'done' : 'not started'),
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
          for (const m of f.members) states[m.key] = m.state === 'done' ? 'done' : m.state === 'started' ? 'active' : 'waiting'
          for (const x of f.outside) states[x.key] = x.done ? 'done' : 'waiting'
          for (const m of f.milestones) states[`m:${m.id}`] = m.after.every((k) => states[k] === 'done') ? 'done' : 'waiting'
          if (f.plan_item) states[APPROVAL] = 'approval'
          const [label, tone] = FEATURE_STATE[f.state] ?? [f.state, 'neutral']
          const approve = async () => {
            if (!f.plan_item) return
            setError(null)
            try {
              await api.act(`/api/items/${f.plan_item}`, 'approve', {})
              await state.reload()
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
                    {f.owner && (
                      <Text size="1" tone="muted">
                        owned by {f.owner.name}
                      </Text>
                    )}
                  </Row>
                }
              />
              {error && <ErrorNote>{error}</ErrorNote>}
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
              />
              {f.branching && (
                <Text size="2" tone="muted">
                  {f.branching.strategy === 'feature_branch'
                    ? `Lands on the feature branch ${f.branching.branch ?? ''}${f.branching.base ? ` from ${f.branching.base}` : ''}`
                    : 'Each ticket lands as its own merge request'}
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
              <Section title="Its tickets">
                <Stack gap="2">
                  {f.members.map((m) => (
                    <Row key={m.key} gap="3" align="start">
                      <Text size="2" weight="medium" mono>
                        {m.key}
                      </Text>
                      <Stack gap="1" style={{ flex: 1, minWidth: 0 }}>
                        <Text size="2" breakAll>
                          {m.title ?? m.key}
                        </Text>
                        <Text size="1" tone="muted" breakAll>
                          Wave {m.wave + 1} · {STATE_TEXT[m.state] ?? m.state}
                          {m.task && (
                            <>
                              {' · '}
                              <TaskLink id={m.task.id}>{m.task.key ?? m.task.id}</TaskLink>
                              {m.task.status ? ` ${m.task.status}` : ''}
                            </>
                          )}
                          {m.waits_on.length > 0 && ` · waits on ${m.waits_on.map((w) => w.key).join(', ')}`}
                        </Text>
                        {m.why && (
                          <Text size="1" tone="muted" breakAll>
                            <RefText text={m.why} />
                          </Text>
                        )}
                      </Stack>
                    </Row>
                  ))}
                  {!f.members.length && (
                    <Text size="2" tone="muted">
                      No tickets yet: they come with its approved plan.
                    </Text>
                  )}
                </Stack>
              </Section>
            </>
          )
        }}
      </Loaded>
    </Page>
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
            tasks={f.members.map((m) => ({ id: m.key, label: `${m.key} · ${STATE_TEXT[m.state] ?? m.state}`, done: m.state === 'done', assignee: m.by ?? undefined }))}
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

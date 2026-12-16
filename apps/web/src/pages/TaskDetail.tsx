import { useRef, useState, type ReactNode } from 'react'
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader } from '@/components/ui/card'
import { EmptyState } from '@/components/ui/empty-state'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { TextArea } from '@/components/ui/text-area'
import { TextField } from '@/components/ui/text-field'
import { Grid, Page, PageHeader, Row, Section, Stack, Text } from '@/components/fx/layout'
import { Facts, Table } from '@/components/fx/table'
import { ArrowLeftIcon, CheckIcon, ExternalIcon } from '@/components/fx/icons'
import { AttachForm, AttachmentList } from '@/components/fx/attachments'
import { Note } from '@/components/fx/note'
import { ProjectTag } from '@/components/fx/project'
import { AccountTag } from '@/components/fx/account'
import { EstimateStatus, progressLines } from '@/components/fx/estimate'
import { ExternalBadge, ExternalEditor, externalSource } from '@/components/fx/external'
import { TaskHistory, type TaskHistoryData } from '@/components/fx/history'
import * as api from '../api'
import type { Agents, Events, ExternalKind, Item, Task, TaskDetail as Detail, TaskLink, Workflow } from '../api'
import { ActionButton, Duration, ErrorNote, Loaded, Pre, StatusBadge, When, useApi } from '../ui'
import { COST_NOTE, costLine, money } from '../usage'

/// The fleet's own standing sessions. They are not work the owner edits, stops or writes to from
/// here (the server refuses it too); they have their own resets in Telegram.
export const BUILTIN = ['brain', 'secretary', 'retro']

/// Over, as far as the fleet is concerned: a message resumes it, an edit does not.
export const FINISHED = ['done', 'stopped', 'failed']

const message = (e: unknown) => (e instanceof Error ? e.message : String(e))

/// A task's ticket and that ticket's estimate: its points with the whole estimate and the work so
/// far on hover, a spinner while it is being estimated, or a dash and the button that asks for one
/// (the roadmap's own ask, so the planner or the orchestrator answers as it does there).
export function TicketEstimate({ task: t, onAsked }: { task: Task; onAsked: () => void }) {
  const [error, setError] = useState<string | null>(null)
  const k = t.ticket
  if (!k) return <>—</>
  return (
    <Row gap="2">
      <Text size="1" tone="muted" mono>
        {k.key}
      </Text>
      <EstimateStatus
        e={k.estimate}
        request={k.estimate_request}
        more={progressLines(k.estimate, k.progress, FINISHED.includes(t.status))}
        onRequest={async () => {
          setError(null)
          try {
            await api.act('/api/roadmap', 'estimate_request', { project: k.project, key: k.key })
            onAsked()
            return true
          } catch (e) {
            setError(message(e))
            return false
          }
        }}
      />
      {error && (
        <Text size="1" tone="danger">
          {error}
        </Text>
      )}
    </Row>
  )
}

/// Whom an open task waits on outside the fleet (a teammate's review, a BA, a reply): the label,
/// the note and who said so, with the owner's own way to say it or take it back. An inferred
/// review (a merge request out, no agent on it) is no record, so there is nothing to clear: it
/// ends when an agent works on the task, and the owner's own word replaces it.
export function TaskWait({ task: t, kinds, onChanged }: { task: Task; kinds: ExternalKind[]; onChanged: () => void }) {
  const [editing, setEditing] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const x = t.external ?? null
  const path = `/api/tasks/${encodeURIComponent(t.id)}`
  if (editing) {
    return (
      <Stack gap="2">
        <ExternalEditor
          kinds={kinds}
          initial={x && !x.inferred ? x : null}
          onCancel={() => setEditing(false)}
          onSave={async (kind, note) => {
            setError(null)
            try {
              await api.act(path, 'external_set', { kind, note })
              setEditing(false)
              onChanged()
              return true
            } catch (e) {
              setError(message(e))
              return false
            }
          }}
        />
        {error && (
          <Text size="1" tone="danger">
            {error}
          </Text>
        )}
      </Stack>
    )
  }
  const actions = (
    <>
      {kinds.length > 0 && (
        <Button size="sm" variant="ghost" onClick={() => setEditing(true)}>
          {x && !x.inferred ? 'Change' : 'Set'}
        </Button>
      )}
      {x && !x.inferred && (
        <ActionButton path={path} op="external_clear" variant="ghost" size="sm" onDone={onChanged}>
          Clear
        </ActionButton>
      )}
    </>
  )
  if (!x) {
    return (
      <Row gap="2">
        <Text size="1" tone="muted">
          Nobody outside the fleet
        </Text>
        {actions}
      </Row>
    )
  }
  return (
    <Stack gap="1">
      <Row gap="2">
        <ExternalBadge external={x} />
        {x.note && <Text size="1">{x.note}</Text>}
      </Row>
      <Row gap="2">
        <Text size="1" tone="muted">
          {externalSource(x)}
        </Text>
        <When at={x.since} />
        {actions}
      </Row>
    </Stack>
  )
}

/// Whether a task can wait on anyone: open work, not one of the fleet's own sessions.
export const canWait = (t: Task) => !BUILTIN.includes(t.id) && !FINISHED.includes(t.status)

/// A link's URL, only when it is one a browser should open. The server only ever stores http(s)
/// URLs, but a link is text someone else wrote, so the page checks again rather than trust it.
const safeUrl = (url: string | null) => (url && /^https?:\/\//i.test(url) ? url : null)

const LINK_KINDS: Record<string, string> = { jira: 'ticket', mr: 'merge request', pr: 'pull request', url: 'page' }

/// The owner's edit of a task. The brief only reaches a session that has not started yet, so a
/// finished task whose agent already read it cannot take a new one: a message is the way to
/// resume it, and the form says so instead of offering a field that would be refused.
function EditTask({
  task,
  onSaved,
  onCancel,
}: {
  task: Task
  onSaved: (done: string, warning: boolean) => void
  onCancel: () => void
}) {
  // The same lists the agents page offers: any effort level, and the model as free text with the
  // fleet's suggestions (the owner is not held to the brain's allow-list).
  const agents = useApi<Agents>('/api/agents')
  const [effort, setEffort] = useState(task.effort ?? '')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // Decided once, when the form opens: the page polls, and a task finishing while the owner
  // writes must not take the field (and their draft) away. If it did finish, the server refuses
  // the brief and the form keeps what they wrote.
  const [briefLocked] = useState(() => FINISHED.includes(task.status) && task.session !== null)

  return (
    <Card>
      <CardHeader
        title="Edit task"
        description="The model and effort apply from its next run. A new brief is sent to its agent if its session has already started."
      />
      <CardContent>
        <form
          onSubmit={(e) => {
            e.preventDefault()
            const f = new FormData(e.currentTarget)
            setSaving(true)
            setError(null)
            api
              .act<{ done: string; brief_error: string | null }>(`/api/tasks/${encodeURIComponent(task.id)}`, 'edit', {
                title: f.get('title'),
                ...(briefLocked ? {} : { brief: f.get('brief') }),
                model: f.get('model'),
                effort,
              })
              .then((r) => onSaved(r.done, r.brief_error != null))
              .catch((err) => setError(message(err)))
              .finally(() => setSaving(false))
          }}
        >
          <Stack gap="3">
            <TextField name="title" label="Title" defaultValue={task.title} size="sm" required />
            <TextArea
              name="brief"
              label="Brief"
              defaultValue={task.brief ?? ''}
              minRows={4}
              maxRows={16}
              disabled={briefLocked}
              hint={
                briefLocked
                  ? `This task is ${task.status} and its agent has read the brief; send it a message instead, which resumes it.`
                  : undefined
              }
            />
            <Grid min={200} gap="3">
              <div>
                <TextField
                  name="model"
                  label="Model"
                  size="sm"
                  defaultValue={task.model ?? ''}
                  placeholder="the agent’s model"
                  list="task-models"
                  hint="Empty: the agent’s own."
                />
                <datalist id="task-models">
                  {(agents.data?.suggested_models ?? []).map((m) => (
                    <option key={m} value={m} />
                  ))}
                </datalist>
              </div>
              <Select
                label="Effort"
                size="sm"
                value={effort || 'default'}
                onChange={(v) => setEffort(v === 'default' ? '' : v)}
                options={[
                  { value: 'default', label: 'the agent’s effort' },
                  // The task's current value stays selectable while the list loads.
                  ...Array.from(new Set([...(agents.data?.efforts ?? []), ...(task.effort ? [task.effort] : [])])).map(
                    (e) => ({ value: e, label: e }),
                  ),
                ]}
              />
            </Grid>
            {error && <ErrorNote>{error}</ErrorNote>}
            <Row gap="2">
              <Button type="submit" loading={saving}>
                Save
              </Button>
              <Button type="button" variant="ghost" onClick={onCancel}>
                Cancel
              </Button>
            </Row>
          </Stack>
        </form>
      </CardContent>
    </Card>
  )
}

/// Writing to the task's agent: the one way the owner talks to it directly. Its answer is in its
/// session.
export function MessageBox({ task, onSent }: { task: Task; onSent: () => void }) {
  const [text, setText] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  // Ctrl+Enter and the button both send, and a state update lands only on the next render: the
  // ref is what stops a second press from sending the message twice.
  const inFlight = useRef(false)
  const send = () => {
    if (!text.trim() || busy || inFlight.current) return
    inFlight.current = true
    setBusy(true)
    setError(null)
    setDone(null)
    api
      .act<{ done: string }>(`/api/tasks/${encodeURIComponent(task.id)}`, 'send', { text })
      .then((r) => {
        setText('')
        setDone(r.done)
        onSent()
      })
      .catch((err) => setError(message(err)))
      .finally(() => {
        inFlight.current = false
        setBusy(false)
      })
  }
  return (
    <Stack gap="2">
      <TextArea
        aria-label="Message to the agent"
        placeholder={FINISHED.includes(task.status) ? 'A follow-up resumes the task…' : 'Write to the agent…'}
        value={text}
        minRows={2}
        maxRows={10}
        onChange={(e) => setText(e.currentTarget.value)}
        onSubmitShortcut={() => send()}
      />
      <Row gap="2">
        <Button size="sm" variant="secondary" onClick={send} loading={busy} disabled={!text.trim()}>
          Send
        </Button>
        {done && (
          <Text size="1" tone="success">
            {done}
          </Text>
        )}
      </Row>
      {error && (
        <Text size="1" tone="danger">
          {error}
        </Text>
      )}
    </Stack>
  )
}

/// What the task is about elsewhere: a ticket, a merge request, a page. A link the fleet could
/// resolve opens in a new tab; one it could not (a merge request number in a repository the
/// orchestrator was never told about) is shown as the reference it is.
function Links({ task, onChanged }: { task: Task; onChanged: () => void }) {
  const links = task.links ?? []
  const [ref, setRef] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const path = `/api/tasks/${encodeURIComponent(task.id)}/links`
  const add = () => {
    if (!ref.trim()) return
    setBusy(true)
    setError(null)
    api
      .act(path, 'add', { ref })
      .then(() => {
        setRef('')
        onChanged()
      })
      .catch((err) => setError(message(err)))
      .finally(() => setBusy(false))
  }
  return (
    <Stack gap="3">
      {links.length === 0 ? (
        <Text size="1" tone="muted">
          Nothing linked yet.
        </Text>
      ) : (
        <Stack gap="2">
          {links.map((l: TaskLink) => {
            const url = safeUrl(l.url)
            return (
              <Row key={l.id} gap="2" justify="between">
                <Row gap="2">
                  <Badge>{LINK_KINDS[l.kind] ?? l.kind}</Badge>
                  {url ? (
                    <a href={url} target="_blank" rel="noopener noreferrer" className="fx-link fx-taskdetail__link">
                      {l.ref} <ExternalIcon />
                    </a>
                  ) : (
                    <Text size="2" mono breakAll>
                      {l.ref}
                    </Text>
                  )}
                  <Text size="1" tone="muted">
                    by {l.added_by}
                  </Text>
                </Row>
                <ActionButton
                  path={path}
                  op="remove"
                  body={{ ref: l.ref }}
                  variant="ghost"
                  onDone={onChanged}
                >
                  Remove
                </ActionButton>
              </Row>
            )
          })}
        </Stack>
      )}
      <form
        onSubmit={(e) => {
          e.preventDefault()
          add()
        }}
      >
        <Row gap="2" align="end">
          <div style={{ flexGrow: 1, minWidth: '14rem' }}>
            <TextField
              size="sm"
              aria-label="Link to add"
              placeholder="BIOINS-12, !940, #482 or a URL"
              value={ref}
              onChange={(e) => setRef(e.currentTarget.value)}
            />
          </div>
          <Button type="submit" size="sm" variant="secondary" loading={busy} disabled={!ref.trim()}>
            Link
          </Button>
        </Row>
      </form>
      {error && (
        <Text size="1" tone="danger">
          {error}
        </Text>
      )}
    </Stack>
  )
}

/// Whether an item is still waiting for the owner. An item from an older build of the API may
/// carry no state at all; it is then treated as settled rather than as a false alarm, because
/// the fleet asks again when it still needs something.
/// A workflow's controls: its schedule, Pause or Resume, who approves its plans, Run now and
/// Delete. The owner's alone, as the card in its topic was.
function WorkflowPanel({ task, workflow: w, onChanged }: { task: Task; workflow: Workflow; onChanged: () => void }) {
  const path = `/api/tasks/${encodeURIComponent(task.id)}`
  const preset: Record<string, string> = { 'every:15m': 'p15', 'every:30m': 'p30', 'every:1h': 'p1h', 'every:6h': 'p6h', 'daily:09:00': 'pd9' }
  const [error, setError] = useState<string | null>(null)
  const act = async (action: string) => {
    setError(null)
    try {
      await api.act(path, 'workflow', { action })
      onChanged()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
  }
  return (
    <Section title="Workflow" description="This task runs again on its schedule, or when you press Run now.">
      <Card>
        <CardContent>
          <Stack gap="3">
            <Text size="2">{w.says}</Text>
            <Row gap="2" wrap>
              <Select
                label="Schedule"
                size="sm"
                value={w.schedule ?? ''}
                onChange={(v) => void act(v ? preset[v] ?? '' : 'ondemand')}
                options={[{ value: '', label: 'On demand only' }, ...w.schedules.map((s) => ({ value: s.code, label: s.label }))]}
              />
              <Select
                label="Its plans"
                size="sm"
                value={w.plan_gate}
                onChange={(v) => void act(v === 'auto' ? 'gate_auto' : 'gate_owner')}
                options={[
                  { value: 'owner', label: 'Wait for my approval' },
                  { value: 'auto', label: 'Approved automatically' },
                ]}
              />
            </Row>
            {w.last_run_at && (
              <Text size="1" tone="muted">
                Last run <When at={w.last_run_at} />
              </Text>
            )}
            {error && <ErrorNote>{error}</ErrorNote>}
            <Row gap="2" wrap>
              <ActionButton op="workflow" path={path} body={{ action: 'run' }} variant="primary" onDone={onChanged}>
                Run now
              </ActionButton>
              {w.schedule && (
                <ActionButton op="workflow" path={path} body={{ action: w.enabled ? 'pause' : 'resume' }} onDone={onChanged}>
                  {w.enabled ? 'Pause' : 'Resume'}
                </ActionButton>
              )}
              <ActionButton
                op="workflow"
                path={path}
                body={{ action: 'del' }}
                confirm="Delete this workflow? The task and its history stay; it no longer runs on its own."
                onDone={onChanged}
              >
                Delete
              </ActionButton>
            </Row>
          </Stack>
        </CardContent>
      </Card>
    </Section>
  )
}

export function isOpen(i: Item): boolean {
  return i.state === 'open'
}

/// One item of a task, linking to its own page, where the question and the answer are.
export function ItemCard({ item, answered }: { item: Item; answered?: boolean }) {
  return (
    <Card as="div" interactive>
      <Link to={`/items/${item.id}`} className="fx-item">
        <Row gap="2">
          <Badge tone={answered ? 'neutral' : item.blocking ? 'danger' : 'warning'} dot>
            {item.kind}
          </Badge>
          <Text size="2" breakAll>
            {item.summary}
          </Text>
          {answered && (
            <Text size="1" tone="muted">
              {item.state}
            </Text>
          )}
        </Row>
      </Link>
    </Card>
  )
}

/// A transcript line. The data is whatever the agent printed — a tool result can carry a file
/// or a Slack message — so it is shown as text and never as markup.
function Event({ kind, at, data }: { kind: string; at: string; data: string }) {
  const [open, setOpen] = useState(false)
  const tone = kind === 'err' ? 'danger' : kind === 'exit' ? 'warning' : 'neutral'
  const oneLine = data.replace(/\s+/g, ' ').slice(0, 200)
  return (
    <div className="fx-event">
      <Row gap="2">
        <Badge tone={tone}>{kind}</Badge>
        <When at={at} />
        <Button size="sm" variant="ghost" onClick={() => setOpen(!open)}>
          {open ? 'less' : 'more'}
        </Button>
      </Row>
      {open ? <Pre>{data}</Pre> : <Text size="1" tone="muted" mono breakAll as="div">{oneLine}</Text>}
    </div>
  )
}

type Tab = 'history' | 'sessions' | 'checklist' | 'brief' | 'summary' | 'transcript'

export default function TaskDetail() {
  const { id = '' } = useParams()
  const navigate = useNavigate()
  const state = useApi<Detail>(`/api/tasks/${encodeURIComponent(id)}`, 10_000)
  const events = useApi<Events>(`/api/tasks/${encodeURIComponent(id)}/events?limit=200`)
  // The fleet's own standing sessions are not work with a story: thousands of turns, no stages.
  // The tab is the open task's: this page serves every task, and moving to another one opens it
  // on its own first tab, not on whatever the last one was left on.
  const first: Tab = BUILTIN.includes(id) ? 'sessions' : 'history'
  const [picked, setPicked] = useState<{ id: string; tab: Tab }>({ id, tab: first })
  const tab = picked.id === id ? picked.tab : first
  const setTab = (t: Tab) => setPicked({ id, tab: t })
  // Read when shown (it asks Jira for the ticket's status changes), and again now and then.
  const history = useApi<TaskHistoryData>(
    tab === 'history' ? `/api/tasks/${encodeURIComponent(id)}/history` : null,
    60_000,
  )
  const attachPath = `/api/tasks/${encodeURIComponent(id)}/attachments`
  // The edit form is part of the URL (`?edit=1`), so the board can link straight to it.
  const [params, setParams] = useSearchParams()
  const editing = params.get('edit') === '1'
  const setEditing = (on: boolean) => {
    const next = new URLSearchParams(params)
    if (on) next.set('edit', '1')
    else next.delete('edit')
    setParams(next, { replace: true })
  }
  const [saved, setSaved] = useState<string | null>(null)
  // A saved edit whose new brief could not reach the agent: saved, but worth a second look.
  const [savedWarning, setSavedWarning] = useState(false)
  const reload = () => {
    void state.reload()
    void events.reload()
  }

  return (
    <Page>
      <style href="fx-taskdetail" precedence="default">
        {css}
      </style>
      <Loaded state={state}>
        {(d) => (
          <>
            <PageHeader
              title={d.task.id}
              description={d.task.title}
              back={
                <Link to="/tasks" className="fx-link" data-muted="">
                  <ArrowLeftIcon /> All tasks
                </Link>
              }
              meta={<StatusBadge status={d.task.status} running={d.task.running} working={d.task.working} />}
              action={
                BUILTIN.includes(d.task.id) ? (
                  <Link to={`/tasks/${encodeURIComponent(d.task.id)}/session`} className="fx-link">
                    Open session
                  </Link>
                ) : (
                  <Row gap="2">
                    <Button size="sm" onClick={() => navigate(`/tasks/${encodeURIComponent(d.task.id)}/session`)}>
                      {d.task.running ? 'Watch live' : 'Open session'}
                    </Button>
                    {!editing && (
                      <Button size="sm" variant="secondary" onClick={() => setEditing(true)}>
                        Edit
                      </Button>
                    )}
                    {/* A board to work out requirements with its agent, before it asks anything. */}
                    <Button size="sm" variant="secondary" onClick={() => navigate(`/tasks/${encodeURIComponent(d.task.id)}/refine`)}>
                      {d.task.refine?.state === 'open' ? 'Refining' : 'Refine'}
                    </Button>
                    {/* A finished task has nothing to stop; a live run of one (a follow-up) does. */}
                    {(d.task.running || !FINISHED.includes(d.task.status)) && (
                      <ActionButton
                        path={`/api/tasks/${encodeURIComponent(d.task.id)}`}
                        op="stop"
                        variant="destructive"
                        confirm={`Stop ${d.task.key}? Its agent is stopped now; a message resumes the task later.`}
                        onDone={(r) => {
                          setSaved(typeof r.done === 'string' ? r.done : null)
                          setSavedWarning(false)
                          reload()
                        }}
                      >
                        Stop
                      </ActionButton>
                    )}
                  </Row>
                )
              }
            />

            {saved && (
              <Text size="1" tone={savedWarning ? 'warning' : 'success'} as="p">
                {saved}
              </Text>
            )}

            {editing && !BUILTIN.includes(d.task.id) && (
              <EditTask
                // Not keyed on the task's `updated_at`: the page polls, and an agent at work
                // touches its task often enough to wipe a draft the owner is still writing.
                task={d.task}
                onCancel={() => setEditing(false)}
                onSaved={(done, warning) => {
                  setSaved(done)
                  setSavedWarning(warning)
                  setEditing(false)
                  reload()
                }}
              />
            )}

            <Card>
              <CardContent>
                <Facts
                  items={[
                    [
                      'Project',
                      <Link to={`/projects/${d.task.project}`} className="fx-link">
                        <ProjectTag slug={d.task.project}>{d.task.project}</ProjectTag>
                      </Link>,
                    ],
                    ['Agent', d.task.agent ?? '—'],
                    ['Node', d.task.node ?? '—'],
                    ...(d.task.account
                      ? [['Claude account', <AccountTag account={d.task.account} />] as [string, ReactNode]]
                      : []),
                    [
                      'Runs with',
                      `${d.task.model ?? 'the agent’s model'}${d.task.effort ? ` · ${d.task.effort}` : ''}`,
                    ],
                    ['Created', <When at={d.task.created_at} />],
                    [
                      'Cost',
                      <span title={COST_NOTE}>{costLine(d.task.cost)}</span>,
                    ],
                    ...(d.task.ticket
                      ? [['Estimate', <TicketEstimate task={d.task} onAsked={() => void state.reload()} />] as [string, ReactNode]]
                      : []),
                    ...(canWait(d.task)
                      ? [
                          [
                            'Waiting on',
                            <TaskWait task={d.task} kinds={d.external_kinds ?? []} onChanged={() => void state.reload()} />,
                          ] as [string, ReactNode],
                        ]
                      : []),
                  ]}
                />
              </CardContent>
            </Card>

            {d.task.status === 'done' && d.task.archived_at && (
              <Note tone="info" title="Archived">
                Done, and put away by the nightly archive: hidden from the board, still here. Writing to
                the task brings it back.
              </Note>
            )}

            {d.task.workflow && <WorkflowPanel task={d.task} workflow={d.task.workflow} onChanged={reload} />}

            {/* What the task produced, where it is found again later: artifact and doc links, and
                files the orchestrator keeps (an asset, a migration for devops). */}
            <Section
              title="Attachments"
              description="What this task produced: links and files, kept with it."
            >
              <Card>
                <CardContent>
                  <Stack gap="3">
                    {(d.task.attachments ?? []).length > 0 ? (
                      <AttachmentList
                        items={d.task.attachments ?? []}
                        onRemove={(a) => {
                          if (!window.confirm(`Remove ${a.ref} “${a.title}” from this task?`)) return
                          void api.act(attachPath, 'remove', { id: a.id })
                            .then(() => void state.reload())
                            .catch((e: unknown) =>
                              window.alert(`Could not remove it: ${e instanceof Error ? e.message : String(e)}`),
                            )
                        }}
                      />
                    ) : (
                      <Text size="1" tone="muted">
                        Nothing yet. Agents attach what they make with <code>fleet agent attach</code>.
                      </Text>
                    )}
                    <AttachForm path={attachPath} onDone={() => void state.reload()} />
                  </Stack>
                </CardContent>
              </Card>
            </Section>

            <Section title="Links" description="What this task is about outside the fleet.">
              <Card>
                <CardContent>
                  <Links task={d.task} onChanged={reload} />
                </CardContent>
              </Card>
            </Section>

            {!BUILTIN.includes(d.task.id) && (
              <Section
                title="Message the agent"
                description="Delivered as your own words; the agent answers in its session, shown above."
              >
                <Card>
                  <CardContent>
                    <MessageBox task={d.task} onSent={reload} />
                  </CardContent>
                </Card>
              </Section>
            )}

            {/* Open items only: a task keeps its answered questions, and showing those under
                "Waiting on you" told the owner they were holding up work they had already
                answered. The rest are listed below, as a record of what was asked. */}
            {d.items.filter(isOpen).length > 0 && (
              <Section title="Waiting on you">
                <Stack gap="2">
                  {d.items.filter(isOpen).map((i) => (
                    <ItemCard key={i.id} item={i} />
                  ))}
                </Stack>
              </Section>
            )}

            {d.items.filter((i) => !isOpen(i)).length > 0 && (
              <Section title="Answered">
                <Stack gap="2">
                  {d.items
                    .filter((i) => !isOpen(i))
                    .map((i) => (
                      <ItemCard key={i.id} item={i} answered />
                    ))}
                </Stack>
              </Section>
            )}

            <Stack gap="3">
              <SegmentedControl<Tab>
                kind="tabs"
                variant="underline"
                aria-label="What to look at"
                value={tab}
                onChange={setTab}
                options={[
                  ...(BUILTIN.includes(d.task.id) ? [] : [{ value: 'history' as Tab, label: 'History' }]),
                  { value: 'sessions', label: 'Sessions', count: d.sessions.length },
                  { value: 'checklist', label: 'Checklist', count: d.milestones.length },
                  { value: 'brief', label: 'Brief' },
                  ...(d.task.summary ? [{ value: 'summary' as Tab, label: 'Summary' }] : []),
                  { value: 'transcript', label: 'Transcript' },
                ]}
              />

              {tab === 'history' && (
                <Loaded state={history}>
                  {(h) => (
                    <Card>
                      <CardContent>
                        <TaskHistory history={h} />
                      </CardContent>
                    </Card>
                  )}
                </Loaded>
              )}

              {tab === 'sessions' && (
                <Table
                  dense
                  rows={d.sessions}
                  rowKey={(r) => r.run_id}
                  empty="This task has not run yet"
                  columns={[
                    { key: 'started', header: 'Started', cell: (r) => <When at={r.started_at} /> },
                    {
                      key: 'lasted',
                      header: 'Lasted',
                      align: 'end',
                      cell: (r) => <Duration from={r.started_at} to={r.ended_at} />,
                    },
                    {
                      key: 'cost',
                      header: 'Cost',
                      align: 'end',
                      cell: (r) => (
                        <Text size="1" tone="muted" title={COST_NOTE}>
                          {r.cost_usd != null ? money(r.cost_usd) : '—'}
                        </Text>
                      ),
                    },
                    {
                      key: 'node',
                      header: 'Node',
                      secondary: true,
                      cell: (r) => (
                        <Text size="1" breakAll>
                          {r.node ?? '—'}
                        </Text>
                      ),
                    },
                    {
                      key: 'account',
                      header: 'Account',
                      secondary: true,
                      cell: (r) => (
                        <Text size="1" tone="muted">
                          {r.account ?? 'node login'}
                        </Text>
                      ),
                    },
                    {
                      key: 'session',
                      header: 'Claude session',
                      secondary: true,
                      cell: (r) => (
                        <Text size="1" mono breakAll>
                          {r.session ?? '—'}
                        </Text>
                      ),
                    },
                    {
                      key: 'ended',
                      header: 'Ended',
                      cell: (r) =>
                        r.status === 'running' ? (
                          <Badge tone="success" live>
                            live
                          </Badge>
                        ) : (
                          <Text size="1" tone={r.outcome?.startsWith('lost') ? 'warning' : 'muted'}>
                            {r.outcome ?? 'ended'}
                          </Text>
                        ),
                    },
                  ]}
                />
              )}

              {tab === 'checklist' &&
                (d.milestones.length === 0 ? (
                  <EmptyState title="No checklist" text="The agent publishes one after its plan is approved." bare />
                ) : (
                  <Card>
                    <CardContent>
                      <Stack gap="2">
                        {d.milestones.map((m) => (
                          <Row key={m.idx} gap="2" align="start">
                            <span className="fx-check" data-done={m.done || undefined} aria-hidden="true">
                              {m.done ? <CheckIcon /> : null}
                            </span>
                            <Text size="2" tone={m.done ? 'muted' : 'default'} breakAll>
                              {m.title}
                            </Text>
                          </Row>
                        ))}
                      </Stack>
                    </CardContent>
                  </Card>
                ))}

              {tab === 'brief' && <Pre>{d.task.brief ?? ''}</Pre>}

              {tab === 'summary' && <Pre>{d.task.summary ?? ''}</Pre>}

              {tab === 'transcript' && (
                <Loaded state={events}>
                  {(e) =>
                    e.events.length === 0 ? (
                      <EmptyState title="Nothing recorded" bare />
                    ) : (
                      <Card>
                        <CardContent>
                          <Stack gap="0">
                            {e.more && (
                              <Text size="1" tone="muted">
                                The latest {e.events.length} lines.
                              </Text>
                            )}
                            {e.events.map((ev) => (
                              <Event key={ev.id} kind={ev.kind} at={ev.at} data={ev.data} />
                            ))}
                          </Stack>
                        </CardContent>
                      </Card>
                    )
                  }
                </Loaded>
              )}
            </Stack>
          </>
        )}
      </Loaded>
    </Page>
  )
}

const css = /* css */ `
.fx-taskdetail__link {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  min-width: 0;
  overflow-wrap: anywhere;
}
.fx-event {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 8px 0;
  border-bottom: 1px solid var(--aui-border, #e5e5e5);
  min-width: 0;
}
.fx-event:last-child {
  border-bottom: 0;
}

/* A milestone's tick: a circle that fills in, so a finished checklist reads at a glance. */
.fx-check {
  display: grid;
  place-items: center;
  flex: none;
  width: 17px;
  height: 17px;
  margin-top: 2px;
  border: 1.5px solid var(--aui-border-strong, #d4d4d8);
  border-radius: 999px;
  color: transparent;
  font-size: 11px;
  transition:
    background-color 160ms ease,
    border-color 160ms ease,
    color 160ms ease;
}
.fx-check[data-done] {
  background: var(--aui-success, #1e8a4f);
  border-color: var(--aui-success, #1e8a4f);
  color: #fff;
}
`

import { useState } from 'react'
import { useSearchParams } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardFooter, CardHeader } from '@/components/ui/card'
import { EmptyState } from '@/components/ui/empty-state'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { TextField } from '@/components/ui/text-field'
import { Grid, Page, PageHeader, Row, Stack, Text } from '@/components/fx/layout'
import { Stat } from '@/components/fx/stat'
import { RefText } from '@/components/fx/refs'
import * as api from '../api'
import type { Batching, Inbox as InboxT } from '../api'
import { ActionButton, ErrorNote, Loaded, When, useApi } from '../ui'
import { TaskLink } from '../peek'

/// The three todo actions are the same ones the Inbox buttons in Telegram send, by the same code
/// path on the server: done, dropped, and mine (make it a task).
const TODO_ACTIONS: [string, string, 'ghost' | 'secondary' | 'primary' | 'destructive'][] = [
  ['d', 'Done', 'secondary'],
  ['x', 'Drop', 'destructive'],
  ['m', 'Make it a task', 'primary'],
]

type Tab = 'todos' | 'rules' | 'triage' | 'settings'

const minutes = (secs: number) => String(Math.round((secs / 60) * 10) / 10)

/// How long messages wait before the secretary sees them: long enough that the owner has answered
/// what they answer themselves, short enough that what is left reaches them in time.
function Waits({ d, reload }: { d: InboxT; reload: () => Promise<unknown> }) {
  // Only what was typed: a field left alone is sent as it is, not as rounded to minutes.
  const [draft, setDraft] = useState<Partial<Record<keyof Batching, string>>>({})
  const shown = {
    quiet_secs: minutes(d.batching.quiet_secs),
    max_wait_secs: minutes(d.batching.max_wait_secs),
    channel_secs: minutes(d.batching.channel_secs),
    channel_size: String(d.batching.channel_size),
    ...draft,
  }
  const edited = Object.keys(draft).length > 0
  const secs = (key: keyof Batching) =>
    draft[key] === undefined ? d.batching[key] : Math.round(Number(draft[key]) * 60)
  const next: Batching = {
    quiet_secs: secs('quiet_secs'),
    max_wait_secs: secs('max_wait_secs'),
    channel_secs: secs('channel_secs'),
    channel_size: Math.round(Number(shown.channel_size)),
  }
  const valid =
    Object.values(shown).every((v) => v.trim() !== '' && Number.isFinite(Number(v))) &&
    next.quiet_secs >= 0 &&
    next.max_wait_secs >= next.quiet_secs &&
    next.max_wait_secs <= 3600 &&
    next.channel_secs >= 60 &&
    next.channel_secs <= 6 * 3600 &&
    next.channel_size >= 1 &&
    next.channel_size <= 500
  const field = (key: keyof Batching, label: string, min: number, max: number) => (
    <TextField
      type="number"
      size="sm"
      label={label}
      min={min}
      max={max}
      step={key === 'channel_size' ? 1 : 'any'}
      value={shown[key]}
      onChange={(e) => setDraft({ ...draft, [key]: e.currentTarget.value })}
    />
  )
  const def = d.batching_default
  const saved = async () => {
    await reload()
    // What was typed since Save stays.
    setDraft((now) => (now === draft ? {} : now))
  }
  return (
    <Stack gap="4">
      <Card>
        <CardHeader
          title="How long messages wait"
          description="The secretary reads messages in batches. A message to you waits until its conversation goes quiet, so you have time to answer it yourself first. Channels wait longer, and go along with any earlier batch. A change applies at once."
        />
        <CardContent>
          <Grid min={220} gap="3">
            {field('quiet_secs', 'To you: quiet for (minutes)', 0, 60)}
            {field('max_wait_secs', 'To you: at most (minutes)', 0, 60)}
            {field('channel_secs', 'Channels: at most (minutes)', 1, 360)}
            {field('channel_size', 'Or once this many wait', 1, 500)}
          </Grid>
        </CardContent>
        <CardFooter>
          <Row gap="2">
            <ActionButton path="/api/inbox" op="batching" body={next} variant="primary" disabled={!edited || !valid} onDone={() => void saved()}>
              Save
            </ActionButton>
            {d.batching_own && (
              <ActionButton path="/api/inbox" op="batching" body={{ reset: true }} variant="ghost" onDone={() => void saved()}>
                Use the defaults
              </ActionButton>
            )}
            <Text size="1" tone="muted">
              {edited && !valid
                ? 'The longest wait is at most 60 minutes and no shorter than the quiet time; channels wait 1 to 360 minutes or 1 to 500 messages.'
                : `Defaults: ${minutes(def.quiet_secs)}, ${minutes(def.max_wait_secs)} and ${minutes(def.channel_secs)} minutes, ${def.channel_size} messages.`}
            </Text>
          </Row>
        </CardFooter>
      </Card>
      <Card>
        <CardHeader
          title="Its session"
          description="The secretary is one long conversation. A fresh one forgets what it was told in passing; its todos, rules and notes on people stay."
        />
        <CardFooter>
          <ActionButton
            path="/api/inbox"
            op="reset"
            variant="secondary"
            confirm="Start the secretary on a fresh session? Its todos and rules stay."
            onDone={() => void reload()}
          >
            Fresh session
          </ActionButton>
        </CardFooter>
      </Card>
    </Stack>
  )
}

export default function Inbox() {
  const state = useApi<InboxT>('/api/inbox', 20_000)
  // The tab is part of the URL (`?tab=rules`, as a secretary rule's code opens it), like every
  // filter here: a link opens it, and back and reload keep it.
  const [params, setParams] = useSearchParams()
  const asked = params.get('tab')
  const tab: Tab = asked === 'rules' || asked === 'triage' || asked === 'settings' ? asked : 'todos'
  const setTab = (t: Tab) => {
    const next = new URLSearchParams(params)
    if (t === 'todos') next.delete('tab')
    else next.set('tab', t)
    setParams(next, { replace: true })
  }
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const addRule = async (form: FormData, el: HTMLFormElement) => {
    setBusy(true)
    setError(null)
    try {
      await api.act('/api/inbox', 'rule_add', { text: form.get('text') })
      el.reset()
      await state.reload()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Page>
      <PageHeader title="Inbox" description="What the secretary has made of the messages reaching you." />
      {error && <ErrorNote>{error}</ErrorNote>}

      <Loaded state={state}>
        {(d) => (
          <>
            <Grid min={200} gap="3">
              <Stat label="Messages in 24h" value={d.stats.messages_today} />
              <Stat
                label="Not yet handled"
                value={d.stats.pending}
                hint={d.stats.pending > 0 ? 'Waiting for the secretary' : undefined}
              />
              <Stat label="Secretary runs in 24h" value={d.stats.batches_today} />
            </Grid>

            <Stack gap="3">
              <SegmentedControl<Tab>
                kind="tabs"
                variant="underline"
                aria-label="Inbox sections"
                value={tab}
                onChange={setTab}
                options={[
                  { value: 'todos', label: 'Todos', count: d.todos.filter((t) => t.status === 'open').length },
                  { value: 'rules', label: 'Rules', count: d.rules.filter((r) => r.active).length },
                  { value: 'triage', label: 'Decisions' },
                  { value: 'settings', label: 'Settings' },
                ]}
              />

              {tab === 'todos' &&
                (d.todos.length === 0 ? (
                  <EmptyState title="Nothing on the list" />
                ) : (
                  <Stack gap="2">
                    {d.todos.map((t) => (
                      <Card key={t.id} style={{ opacity: t.status === 'open' ? 1 : 0.62 }}>
                        <CardHeader
                          title={<RefText text={t.title} />}
                          description={t.detail ? <RefText text={t.detail} /> : undefined}
                          action={
                            <Row gap="2" justify="end">
                              {t.status !== 'open' && <Badge>{t.status}</Badge>}
                              <Text size="1" tone="muted">
                                {t.created_by}
                              </Text>
                              <When at={t.created_at} />
                            </Row>
                          }
                        />
                        {t.settled_by === 'secretary' && t.settled_why && (
                        <CardContent>
                          <Text size="1" tone="muted">
                            Closed by the secretary: <RefText text={t.settled_why} />
                          </Text>
                        </CardContent>
                      )}
                      {t.settled_by === 'secretary' && t.status !== 'tasked' && (
                        <CardFooter>
                          <ActionButton
                            path="/api/inbox"
                            op="todo"
                            body={{ id: t.id, action: 'o' }}
                            onDone={() => void state.reload()}
                          >
                            Reopen
                          </ActionButton>
                        </CardFooter>
                      )}
                      {t.workflow && (
                          <CardContent>
                            <Text size="1">
                              Linked to workflow{' '}
                              <TaskLink id={t.workflow}>{t.workflow}</TaskLink>
                            </Text>
                          </CardContent>
                        )}
                        {t.status === 'open' && (
                          <CardFooter>
                            <Row gap="2">
                              {TODO_ACTIONS.map(([action, label, variant]) => (
                                <ActionButton
                                  key={action}
                                  path="/api/inbox"
                                  op="todo"
                                  body={{ id: t.id, action }}
                                  variant={variant}
                                  onDone={() => void state.reload()}
                                >
                                  {/* A workflow-linked todo nudges the existing workflow instead
                                      of starting a new task. */}
                                  {action === 'm' && t.workflow ? 'Run the workflow' : label}
                                </ActionButton>
                              ))}
                            </Row>
                          </CardFooter>
                        )}
                      </Card>
                    ))}
                  </Stack>
                ))}

              {tab === 'rules' && (
                <Stack gap="3">
                  {d.rules.length === 0 ? (
                    <EmptyState title="No rule yet" bare />
                  ) : (
                    <Stack gap="2">
                      {d.rules.map((r) => (
                        <Card key={r.id} style={{ opacity: r.active ? 1 : 0.55 }}>
                          <CardContent>
                            <Row gap="2" justify="between">
                              <Row gap="2">
                                {!r.active && <Badge>retired</Badge>}
                                <Text size="2" breakAll>
                                  <RefText text={r.text} />
                                </Text>
                              </Row>
                              <Row gap="2">
                                <Text size="1" tone="muted">
                                  {r.source}
                                </Text>
                                {r.active && (
                                  <ActionButton
                                    path="/api/inbox"
                                    op="rule_remove"
                                    body={{ id: r.id }}
                                    variant="ghost"
                                    onDone={() => void state.reload()}
                                  >
                                    Retire
                                  </ActionButton>
                                )}
                              </Row>
                            </Row>
                          </CardContent>
                        </Card>
                      ))}
                    </Stack>
                  )}
                  <Card>
                    <CardHeader
                      title="Tell the secretary a rule"
                      description="It applies to everything it triages from now on."
                    />
                    <CardContent>
                      <form
                        onSubmit={(e) => {
                          e.preventDefault()
                          void addRule(new FormData(e.currentTarget), e.currentTarget)
                        }}
                      >
                        <Row gap="3" align="end">
                          <div style={{ flexGrow: 1, minWidth: '18rem' }}>
                            <TextField
                              name="text"
                              size="sm"
                              placeholder="Escalate anything from the PM about BIOINS straight away"
                              required
                              aria-label="New rule"
                            />
                          </div>
                          <Button type="submit" loading={busy} variant="secondary">
                            Add
                          </Button>
                        </Row>
                      </form>
                    </CardContent>
                  </Card>
                </Stack>
              )}

              {tab === 'settings' && <Waits d={d} reload={async () => state.reload()} />}

              {tab === 'triage' &&
                (d.triage.length === 0 ? (
                  <EmptyState title="No decision recorded" bare />
                ) : (
                  <Stack gap="2">
                    {d.triage.map((t, i) => (
                      <Card key={i}>
                        <CardContent>
                          <Stack gap="2">
                            <Row gap="2" justify="between">
                              <Row gap="2">
                                <Badge tone={t.decision === 'escalate' ? 'warning' : 'neutral'} dot>
                                  {t.decision}
                                </Badge>
                                <When at={t.at} />
                              </Row>
                              <Text size="1" tone="muted" mono breakAll>
                                {t.refs.join(', ')}
                              </Text>
                            </Row>
                            <Text size="2" breakAll>
                              <RefText text={t.note} />
                            </Text>
                          </Stack>
                        </CardContent>
                      </Card>
                    ))}
                  </Stack>
                ))}
            </Stack>
          </>
        )}
      </Loaded>
    </Page>
  )
}

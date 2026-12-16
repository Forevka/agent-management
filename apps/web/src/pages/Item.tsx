import { useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardFooter, CardHeader } from '@/components/ui/card'
import { Checkbox } from '@/components/ui/checkbox'
import { TextArea } from '@/components/ui/text-area'
import { Page, PageHeader, Row, Section, Stack, Text } from '@/components/fx/layout'
import { Note } from '@/components/fx/note'
import { Questionnaire, type QuestionnaireData } from '@/components/fx/questionnaire'
import { RadioGroup } from '@/components/fx/radio'
import { RefText } from '@/components/fx/refs'
import * as api from '../api'
import { HOLDS_THE_AGENT } from '../api'
import type { Item as ItemT } from '../api'
import { ErrorNote, Loaded, Pre, useApi } from '../ui'

const str = (v: unknown): string =>
  typeof v === 'string' ? v : v === undefined || v === null ? '' : JSON.stringify(v, null, 2)

/// A feature owner's stored plan (`features::Spec`), as the plan card carries it.
type FeaturePlanSnap = {
  root: string
  version: number
  spec: {
    area?: string
    branching: { strategy: string; branch?: string; base?: string; why?: string }
    members: { key: string; why?: string }[]
    outside?: { key: string; who?: string; why?: string }[]
    deps?: { key: string; on: string; why?: string }[]
    waves: { id: string; label?: string; keys: string[]; parallel: number }[]
  }
}

/// What approving a feature's plan decides: its tickets in waves, what each waits on and why,
/// and how the work lands. Everything in it is the feature owner's text, shown as text.
function FeaturePlan({ snap }: { snap: FeaturePlanSnap }) {
  const s = snap.spec
  const why = new Map(s.members.map((m) => [m.key, m.why ?? '']))
  const waits = (key: string) => (s.deps ?? []).filter((d) => d.key === key)
  const outside = new Map((s.outside ?? []).map((x) => [x.key, x]))
  return (
    <Section
      title={`Feature ${snap.root}: what you approve`}
      description={`${s.members.length} tickets in ${s.waves.length} waves · ${
        s.branching.strategy === 'feature_branch'
          ? `on the feature branch ${s.branching.branch ?? ''}${s.branching.base ? ` from ${s.branching.base}` : ''}`
          : 'one merge request per ticket'
      }`}
    >
      <Stack gap="3">
        {s.area && (
          <Text size="2" breakAll>
            {s.area}
          </Text>
        )}
        {s.waves.map((w, n) => (
          <Card key={w.id}>
            <CardHeader
              title={`Wave ${n + 1}${w.label ? ` · ${w.label}` : ''}`}
              titleAs="h3"
              description={`${w.parallel} at a time`}
            />
            <CardContent>
              <Stack gap="2">
                {w.keys.map((k) => (
                  <Stack key={k} gap="1">
                    <Text size="2" weight="medium" mono>
                      {k}
                    </Text>
                    {why.get(k) && (
                      <Text size="1" tone="muted" breakAll>
                        {why.get(k)}
                      </Text>
                    )}
                    {waits(k).map((d) => (
                      <Text key={d.on} size="1" breakAll>
                        waits on {d.on}
                        {outside.has(d.on) ? ` (${outside.get(d.on)?.who || 'someone else'}'s)` : ''}
                        {d.why ? `: ${d.why}` : ''}
                      </Text>
                    ))}
                  </Stack>
                ))}
              </Stack>
            </CardContent>
          </Card>
        ))}
        {(s.outside ?? []).length > 0 && (
          <Text size="1" tone="muted" breakAll>
            Waits on others: {(s.outside ?? []).map((x) => `${x.key}${x.who ? ` (${x.who})` : ''}`).join(', ')}
          </Text>
        )}
      </Stack>
    </Section>
  )
}

/// One question's answer: the options picked and the owner's own words, either or both (a pick
/// with details).
type Given = { picked: number[]; text: string }

/// Answers to an `AskUserQuestion`, keyed the way the server wants them: the item's id, then the
/// question's place in the list (this page has only the redacted copy, whose words may differ
/// from Claude's), then what was given, an option by its place (two can read the same once redacted).
/// The server maps them to the real options itself, so nothing here needs to know those.
type Answers = Record<number, Record<string, Given>>

function Questions({ item, answers, set }: { item: ItemT; answers: Answers; set: (a: Answers) => void }) {
  const questions = (item.payload?.questions as Record<string, unknown>[]) ?? []
  return (
    <>
      {questions.map((q, qi) => {
        const text = str(q.question)
        const multi = q.multiSelect === true
        const options = (q.options as Record<string, unknown>[]) ?? []
        const given = answers[item.id]?.[qi] ?? { picked: [], text: '' }
        const picked = given.picked
        const put = (next: Given) => set({ ...answers, [item.id]: { ...(answers[item.id] ?? {}), [qi]: next } })
        const pick = (at: number, on: boolean) =>
          put({ ...given, picked: multi ? (on ? [...picked, at] : picked.filter((p) => p !== at)) : [at] })
        return (
          <Card key={qi}>
            <CardHeader title={<RefText text={text} />} titleAs="h3" />
            <CardContent>
              <Stack gap="3">
                {multi ? (
                  <Stack gap="2">
                    {options.map((o, oi) => (
                      <Checkbox
                        key={oi}
                        variant="card"
                        label={str(o.label)}
                        description={str(o.description) ? <RefText text={str(o.description)} /> : undefined}
                        checked={picked.includes(oi)}
                        onChange={(e) => pick(oi, e.currentTarget.checked)}
                      />
                    ))}
                  </Stack>
                ) : (
                  <RadioGroup
                    name={`q-${item.id}-${qi}`}
                    value={picked.length > 0 ? String(picked[0]) : ''}
                    onChange={(v) => pick(Number(v), true)}
                    options={options.map((o, oi) => ({
                      value: String(oi),
                      label: str(o.label),
                      // The tickets and codes an option names open from here, as anywhere else.
                      description: str(o.description) ? <RefText text={str(o.description)} /> : undefined,
                    }))}
                  />
                )}
                <Stack gap="2">
                  <TextArea
                    // With an option picked these are details for it; with none, the answer itself
                    // (Claude's own "Other").
                    label={picked.length > 0 ? 'Add details (optional)' : 'Or answer in your own words'}
                    value={given.text}
                    onChange={(e) => put({ ...given, text: e.currentTarget.value })}
                    minRows={2}
                  />
                  {!multi && picked.length > 0 && (
                    <Row>
                      <Button variant="ghost" size="sm" onClick={() => put({ ...given, picked: [] })}>
                        Clear the option, answer in my own words
                      </Button>
                    </Row>
                  )}
                </Stack>
              </Stack>
            </CardContent>
          </Card>
        )
      })}
    </>
  )
}

/// The kinds this page has a form for. Anything else still has to be readable, so it falls back
/// to its payload as text: an item the owner cannot see is an item they cannot answer.
const WITH_FORM = [
  'plan',
  'question',
  'permission',
  'ask',
  'admin_change',
  'task_proposal',
  'slack_reply',
  'reply',
  'deliverable',
  'policy_proposal',
  'questionnaire',
  'feature_replan',
  'refine_proposal',
]

/// Copies a text the owner is handed (a deliverable), saying so on the button. Without
/// a clipboard (an insecure page, a denied permission) it says that instead, and the text is still
/// on the page to select.
function CopyText({ text }: { text: string }) {
  const [said, setSaid] = useState<string | null>(null)
  return (
    <Button
      variant="secondary"
      onClick={() =>
        void navigator.clipboard
          .writeText(text)
          .then(() => setSaid('Copied'))
          .catch(() => setSaid('Select the text to copy it'))
      }
    >
      {said ?? 'Copy'}
    </Button>
  )
}

/// Putting an agent's request off, or closing it as not needed (`snooze`): the same three
/// choices as its Telegram reminder. Not needed asks first, as it cannot be undone.
function Snooze({ item, path, onDone }: { item: ItemT; path: string; onDone: (said: string) => void }) {
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [confirm, setConfirm] = useState(false)
  const run = async (op: string, body: Record<string, unknown> = {}) => {
    setBusy(op + (body.until ?? ''))
    setError(null)
    try {
      const r = await api.act<{ done: string }>(path, op, body)
      onDone(r.done)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(null)
    }
  }
  const until = item.snoozed_until ? new Date(item.snoozed_until) : null
  return (
    <Stack gap="2">
      {until && (
        <Note tone="info">
          Snoozed until {until.toLocaleString(undefined, { weekday: 'short', hour: '2-digit', minute: '2-digit' })}: no
          reminder before then.
        </Note>
      )}
      {confirm ? (
        <Note tone="warning" title={`Close Q-${item.id} as not needed?`}>
          <Stack gap="2">
            <Text size="2">
              {item.kind === 'permission'
                ? 'The action is denied and its agent finds another way.'
                : 'It is closed and its agent goes on without the answer.'}{' '}
              This cannot be undone.
            </Text>
            <Row gap="2">
              <Button variant="destructive" onClick={() => void run('not_needed')} loading={busy === 'not_needed'}>
                Yes, close it
              </Button>
              <Button variant="secondary" onClick={() => setConfirm(false)}>
                Keep it
              </Button>
            </Row>
          </Stack>
        </Note>
      ) : (
        <Row gap="2">
          <Button variant="secondary" size="sm" onClick={() => void run('snooze', { until: '2h' })} loading={busy === 'snooze2h'}>
            Remind in 2h
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => void run('snooze', { until: 'tomorrow' })}
            loading={busy === 'snoozetomorrow'}
          >
            Tomorrow 09:00
          </Button>
          {item.closable && (
            <Button variant="ghost" size="sm" onClick={() => setConfirm(true)}>
              Not needed
            </Button>
          )}
        </Row>
      )}
      {error && <ErrorNote>{error}</ErrorNote>}
    </Stack>
  )
}

/// Keyed by the item, so that following a link from one item to another starts the page afresh:
/// a choice picked, boxes ticked or words written for one item never carry over to the next.
export default function Item() {
  const { id = '' } = useParams()
  return <ItemPage key={id} id={id} />
}

function ItemPage({ id }: { id: string }) {
  const path = `/api/items/${encodeURIComponent(id)}`
  const state = useApi<ItemT>(path)
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string[] | null>(null)
  const [feedback, setFeedback] = useState('')
  const [text, setText] = useState('')
  const [choice, setChoice] = useState<string>('')
  const [ticked, setTicked] = useState<number[]>([])
  const [answers, setAnswers] = useState<Answers>({})

  const navigate = useNavigate()
  /// `after`, when given, runs instead of showing what the answer said (an accepted proposal opens
  /// what it proposed).
  const send = async (op: string, body: Record<string, unknown> = {}, after?: () => void) => {
    setBusy(op)
    setError(null)
    try {
      // A question touched and left blank (an option picked, then cleared) is not sent: it is not
      // answered, and an empty answer would refuse the whole submission, a plan's approval with it.
      const kept = Object.fromEntries(
        Object.entries(answers)
          .map(([id, qs]) => [id, Object.fromEntries(Object.entries(qs).filter(([, g]) => g.picked.length > 0 || g.text.trim()))])
          .filter(([, qs]) => Object.keys(qs).length > 0),
      )
      const questions = Object.keys(kept).length > 0 ? { questions: kept } : {}
      const r = await api.act<{ done: string[] | string }>(path, op, { ...body, ...questions })
      const said = Array.isArray(r.done) ? r.done : [String(r.done ?? '')]
      // Answered elsewhere meanwhile ("Q-12 is already dismissed"): say so rather than go on.
      if (after && !said.some((s) => / is already /.test(s))) after()
      else setDone(said)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(null)
    }
  }

  if (done) {
    return (
      <Page>
        <Note tone="success" title={done.join(' · ') || 'Answered.'}>
          <Link to="/" className="fx-link">
            Back to the dashboard
          </Link>
        </Note>
      </Page>
    )
  }

  return (
    <Page>
      <Loaded state={state}>
        {(it) => {
          const p = it.payload ?? {}
          const plan = it.kind === 'plan' ? it : it.related?.find((r) => r.kind === 'plan')
          const questions = [it, ...(it.related ?? [])].filter((i) => i.kind === 'question')
          const waiting = HOLDS_THE_AGENT.includes(it.kind)
            ? 'the agent is stopped until you answer.'
            : it.kind === 'ask'
              ? 'your answer reaches the agent as a message; it keeps working meanwhile.'
              : it.kind === 'questionnaire'
                ? 'your answers reach the agent as one message, each a decision; it keeps working meanwhile.'
                : ''
          return (
            <>
              <PageHeader
                title={plan ? 'Plan review' : `Q-${it.id}`}
                // What is waiting, in words, so the question can be answered from this page alone.
                description={
                  it.task_title || waiting
                    ? `${it.task_title ?? ''}${it.task_title && waiting ? ' — ' : ''}${waiting}`
                    : undefined
                }
                meta={
                  <Row gap="2">
                    <Badge tone={it.blocking ? 'danger' : 'warning'} dot>
                      {it.kind}
                    </Badge>
                    {it.task && (
                      <Link to={`/tasks/${it.task}`} className="fx-link">
                        {it.task}
                      </Link>
                    )}
                    {it.agent && (
                      <Text size="1" tone="muted">
                        {it.agent}
                      </Text>
                    )}
                  </Row>
                }
              />

              {it.state && it.state !== 'open' && <Note tone="info">This was already {it.state}.</Note>}
              {it.snoozable && <Snooze item={it} path={path} onDone={(said) => setDone([said])} />}

              {error && <ErrorNote>{error}</ErrorNote>}

              {/* A plan is shown as text, not rendered markup: an agent writes it. */}
              {plan && (
                <Section title="The agent’s plan">
                  <Pre>{str(plan.payload?.plan ?? plan.summary)}</Pre>
                </Section>
              )}
              {plan?.payload?.feature_plan && <FeaturePlan snap={plan.payload.feature_plan as FeaturePlanSnap} />}

              {questions.length > 0 && (
                <Section title="Questions">
                  <Stack gap="2">
                    {questions.map((q) => (
                      <Questions key={q.id} item={q} answers={answers} set={setAnswers} />
                    ))}
                    {!plan && (
                      <Row>
                        <Button onClick={() => void send('questions')} loading={busy === 'questions'}>
                          Submit answers
                        </Button>
                      </Row>
                    )}
                  </Stack>
                </Section>
              )}

              {it.kind === 'ask' && (
                <Card>
                  <CardHeader title={<RefText text={str(p.question) || it.summary} />} />
                  <CardContent>
                    <Stack gap="3">
                      {/* Pick several (`ask --multi`): every option that applies is ticked. */}
                      {p.multi === true && (
                        <Stack gap="2">
                          {((p.options as unknown[]) ?? []).map((o, i) => (
                            <Checkbox
                              key={i}
                              variant="card"
                              label={str(o)}
                              checked={ticked.includes(i)}
                              onChange={(e) => {
                                const on = e.currentTarget.checked
                                setTicked((t) => (on ? [...t.filter((x) => x !== i), i] : t.filter((x) => x !== i)))
                              }}
                            />
                          ))}
                        </Stack>
                      )}
                      {p.multi !== true && ((p.options as unknown[]) ?? []).length > 0 && (
                        <RadioGroup
                          name={`ask-${it.id}`}
                          value={choice}
                          onChange={setChoice}
                          options={((p.options as unknown[]) ?? []).map((o, i) => ({
                            value: String(i),
                            label: str(o),
                          }))}
                        />
                      )}
                      <TextArea
                        // With an option picked these are details for it, sent with it.
                        label={choice !== '' || ticked.length > 0 ? 'Add details (optional)' : 'Or answer in your own words'}
                        value={text}
                        onChange={(e) => setText(e.currentTarget.value)}
                        minRows={2}
                      />
                      {choice !== '' && (
                        <Row>
                          <Button variant="ghost" size="sm" onClick={() => setChoice('')}>
                            Clear the option, answer in my own words
                          </Button>
                        </Row>
                      )}
                    </Stack>
                  </CardContent>
                  <CardFooter>
                    <Button
                      onClick={() =>
                        void send('answer', {
                          ...(text.trim() ? { text } : {}),
                          ...(choice !== '' ? { choice: Number(choice) } : {}),
                          ...(ticked.length > 0 ? { choices: [...ticked].sort((a, b) => a - b) } : {}),
                        })
                      }
                      loading={busy === 'answer'}
                      disabled={!text.trim() && choice === '' && ticked.length === 0}
                    >
                      Send answer
                    </Button>
                  </CardFooter>
                </Card>
              )}

              {/* Many questions in one request: the same form as on the refinement board. */}
              {it.kind === 'questionnaire' && it.payload && (
                <Questionnaire
                  item={{
                    id: it.id,
                    state: it.state,
                    payload: it.payload as unknown as QuestionnaireData['payload'],
                    draft: it.draft,
                    answer: it.answer,
                  }}
                  onAnswered={(said) => setDone(said)}
                  stateNote={false}
                />
              )}

              {/* A running feature's revised plan: what changes, why in its owner's words, and the
                  plan itself as the original plan's approval shows it. */}
              {it.kind === 'feature_replan' && (
                <>
                  <Card>
                    <CardHeader
                      title={<RefText text={str(p.title) || it.summary} />}
                      description={
                        typeof p.why === 'string' && p.why
                          ? <>Why, in the feature owner's words: <RefText text={p.why} /></>
                          : undefined
                      }
                    />
                    {typeof p.summary === 'string' && p.summary && (
                      <CardContent>
                        <Text as="p" size="2" breakAll style={{ margin: 0, whiteSpace: 'pre-wrap' }}>
                          <RefText text={p.summary} />
                        </Text>
                      </CardContent>
                    )}
                    {it.state === 'open' && (
                      <CardFooter>
                        <Row gap="2">
                          <Button onClick={() => void send('accept')} loading={busy === 'accept'}>
                            Approve the revised plan
                          </Button>
                          <Button variant="secondary" onClick={() => void send('dismiss')} loading={busy === 'dismiss'}>
                            Keep the old plan
                          </Button>
                        </Row>
                      </CardFooter>
                    )}
                  </Card>
                  {!!p.feature_plan && <FeaturePlan snap={p.feature_plan as FeaturePlanSnap} />}
                </>
              )}

              {/* An agent asks for a refinement board for its task: opening it is the owner's call. */}
              {it.kind === 'refine_proposal' && (
                <Card>
                  <CardHeader
                    title={<RefText text={str(p.title) || `Open a refinement board for ${str(p.key) || str(p.task)}?`} />}
                    description={
                      <>
                        {str(p.key) || str(p.task)}
                        {typeof p.task_title === 'string' && p.task_title ? `: ${p.task_title}` : ''}
                        {typeof p.proposed_by === 'string' ? `. Proposed by ${p.proposed_by}.` : ''}
                      </>
                    }
                  />
                  {typeof p.why === 'string' && p.why && (
                    <CardContent>
                      <Stack gap="1">
                        <Text size="1" tone="muted">
                          Why, in the agent's words
                        </Text>
                        <Text as="p" size="2" breakAll style={{ margin: 0, whiteSpace: 'pre-wrap' }}>
                          <RefText text={p.why} />
                        </Text>
                      </Stack>
                    </CardContent>
                  )}
                  {it.state === 'open' && (
                    <CardFooter>
                      <Row gap="2">
                        <Button
                          onClick={() =>
                            void send('accept', {}, () =>
                              // The task's board: the same page serves a feature's.
                              navigate(`/tasks/${encodeURIComponent(str(p.task) || it.task || '')}/refine`),
                            )
                          }
                          loading={busy === 'accept'}
                        >
                          Open the board
                        </Button>
                        <Button variant="secondary" onClick={() => void send('dismiss')} loading={busy === 'dismiss'}>
                          Not now
                        </Button>
                      </Row>
                    </CardFooter>
                  )}
                </Card>
              )}

              {it.kind === 'permission' && (
                <Card>
                  <CardHeader title={`The agent wants to use ${str(p.tool_name)}`} />
                  <CardContent>
                    <Pre>{str(p)}</Pre>
                  </CardContent>
                  <CardFooter>
                    <Row gap="2">
                      <Button onClick={() => void send('allow')} loading={busy === 'allow'}>
                        Allow
                      </Button>
                      <Button variant="destructive" onClick={() => void send('deny')} loading={busy === 'deny'}>
                        Deny
                      </Button>
                    </Row>
                  </CardFooter>
                </Card>
              )}

              {it.kind === 'admin_change' && (
                <Card>
                  <CardHeader
                    title={str(p.summary)}
                    description={
                      typeof p.note === 'string'
                        ? typeof p.proposed_by === 'string'
                          ? `Proposed by ${p.proposed_by} for ${str(p.task)}. Its note, in its own words: ${p.note}`
                          : `The orchestrator’s note, in its own words: ${p.note}`
                        : typeof p.proposed_by === 'string'
                          ? `Proposed by ${p.proposed_by} for ${str(p.task)}.`
                          : undefined
                    }
                  />
                  <CardContent>
                    <Stack gap="2">
                      <Text size="1" tone="muted">
                        The exact change
                      </Text>
                      <Pre>{str(p.action)}</Pre>
                    </Stack>
                  </CardContent>
                  <CardFooter>
                    <Row gap="2">
                      <Button onClick={() => void send('accept')} loading={busy === 'accept'}>
                        Approve
                      </Button>
                      <Button variant="destructive" onClick={() => void send('dismiss')} loading={busy === 'dismiss'}>
                        Reject
                      </Button>
                    </Row>
                  </CardFooter>
                </Card>
              )}

              {(it.kind === 'task_proposal' || it.kind === 'slack_reply' || it.kind === 'reply') && (
                <Card>
                  {it.kind === 'task_proposal' ? (
                    <>
                      <CardHeader title={str(p.title)} description={`in ${str(p.project)}`} />
                      <CardContent>
                        <Pre>{str(p.brief)}</Pre>
                      </CardContent>
                    </>
                  ) : (
                    <>
                      <CardHeader
                        title={`Reply to ${str(p.destination ?? p.channel_id)}`}
                        description={`Posted as you${typeof p.in_reply_to === 'string' ? `, answering ${p.in_reply_to}` : ''}.${
                          typeof p.proposed_by === 'string' && typeof p.task === 'string'
                            ? ` Drafted by ${p.proposed_by} for ${p.task}.`
                            : ''
                        }`}
                      />
                      <CardContent>
                        <Stack gap="2">
                          <Pre>{str(p.text)}</Pre>
                          {typeof p.quote === 'string' && p.quote && (
                            <Text size="1" tone="muted" breakAll>
                              {p.quote}
                            </Text>
                          )}
                          <Text size="1" tone="muted">
                            To change the wording, reply to the draft in Telegram.
                          </Text>
                        </Stack>
                      </CardContent>
                    </>
                  )}
                  <CardFooter>
                    <Row gap="2">
                      <Button onClick={() => void send('accept')} loading={busy === 'accept'}>
                        {it.kind === 'task_proposal' ? 'Create the task' : 'Send'}
                      </Button>
                      <Button variant="secondary" onClick={() => void send('dismiss')} loading={busy === 'dismiss'}>
                        Dismiss
                      </Button>
                    </Row>
                  </CardFooter>
                </Card>
              )}

              {it.kind === 'deliverable' && (
                <Card>
                  <CardHeader
                    title={str(p.title)}
                    description={`For you to act on.${
                      typeof p.proposed_by === 'string' && typeof p.task === 'string'
                        ? ` Handed over by ${p.proposed_by} for ${p.task}.`
                        : ''
                    }${typeof p.attachment === 'number' ? ` The file is A-${p.attachment}, on the task's page.` : ''}`}
                  />
                  {typeof p.text === 'string' && p.text && (
                    <CardContent>
                      <Pre>{p.text}</Pre>
                    </CardContent>
                  )}
                  <CardFooter>
                    <Row gap="2">
                      {it.state === 'open' && (
                        <>
                          <Button onClick={() => void send('accept')} loading={busy === 'accept'}>
                            Done
                          </Button>
                          <Button variant="secondary" onClick={() => void send('dismiss')} loading={busy === 'dismiss'}>
                            Not needed
                          </Button>
                        </>
                      )}
                      {typeof p.text === 'string' && p.text && <CopyText text={p.text} />}
                    </Row>
                  </CardFooter>
                </Card>
              )}

              {it.kind === 'policy_proposal' && (
                <Card>
                  <CardHeader
                    title={`A standing order for ${str(p.scope) || 'every project'}`}
                    description="Triage proposes it from what you decided before. It is added to your standing orders only if you add it; you can edit them on the Triage page."
                  />
                  <CardContent>
                    <Stack gap="2">
                      <Pre>{str(p.line)}</Pre>
                      <Text size="2" tone="muted" breakAll>
                        Why, in triage's words: {str(p.why)}
                      </Text>
                    </Stack>
                  </CardContent>
                  {it.state === 'open' && (
                    <CardFooter>
                      <Row gap="2">
                        <Button onClick={() => void send('accept')} loading={busy === 'accept'}>
                          Add it
                        </Button>
                        <Button variant="secondary" onClick={() => void send('dismiss')} loading={busy === 'dismiss'}>
                          Dismiss
                        </Button>
                      </Row>
                    </CardFooter>
                  )}
                </Card>
              )}

              {it.kind === 'sprint_plan' && (
                <Card>
                  <CardHeader
                    title={`Old sprint plan${p.name ? ` · ${str(p.name)}` : ''}${p.span ? ` · ${str(p.span)}` : ''}`}
                    description="The fleet no longer plans by sprints, so this card needs no answer; it is kept as history. Plan tickets onto days on the roadmap. Titles are Jira's text."
                  />
                  <CardContent>
                    <Stack gap="2">
                      {(Array.isArray(p.lines) ? p.lines : []).map((l: Record<string, unknown>) => (
                        <Stack key={String(l.id)} gap="1">
                          <Text size="2" weight="medium" mono>
                            {str(l.key)} · {String(l.usage)}% · {typeof l.when === 'string' ? l.when : 'no room'}
                          </Text>
                          <Text size="1" tone="muted" breakAll>
                            {str(l.title)}
                          </Text>
                        </Stack>
                      ))}
                      <Link to="/roadmap" className="fx-link">
                        Open the roadmap
                      </Link>
                    </Stack>
                  </CardContent>
                </Card>
              )}

              {/* A kind this page has no form for: it is still shown, as text, and answered in
                  Telegram. Better than a page that looks empty. */}
              {!WITH_FORM.includes(it.kind) && it.kind !== 'sprint_plan' && (
                <Card>
                  <CardHeader
                    title={<RefText text={it.summary || 'The agent is waiting on you.'} />}
                    description="Answer this one in Telegram."
                  />
                  <CardContent>
                    <Pre>{str(p)}</Pre>
                  </CardContent>
                </Card>
              )}

              {plan && (
                <Card>
                  <CardHeader title="Decision" />
                  <CardContent>
                    <TextArea
                      label="Feedback"
                      hint="Required to ask for changes."
                      value={feedback}
                      onChange={(e) => setFeedback(e.currentTarget.value)}
                      minRows={2}
                    />
                  </CardContent>
                  <CardFooter>
                    <Row gap="2">
                      <Button onClick={() => void send('approve')} loading={busy === 'approve'}>
                        Approve the plan
                      </Button>
                      <Button
                        variant="secondary"
                        onClick={() => void send('revise', { feedback })}
                        loading={busy === 'revise'}
                        disabled={!feedback.trim()}
                      >
                        Request changes
                      </Button>
                    </Row>
                  </CardFooter>
                </Card>
              )}
            </>
          )
        }}
      </Loaded>
    </Page>
  )
}

import { useEffect, useRef, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader } from '@/components/ui/card'
import { Checkbox } from '@/components/ui/checkbox'
import { TextArea } from '@/components/ui/text-area'
import { Heading, Row, Stack, Text } from '@/components/fx/layout'
import { Note } from '@/components/fx/note'
import { RadioGroup } from '@/components/fx/radio'
import { RefCode, RefText } from '@/components/fx/refs'
import * as api from '../../api'
import type { FormAnswer, QuestionnairePayload } from '../../api'

/*
 * Questionnaire – one request of many questions (an item of kind `questionnaire`), answered on one
 * form: on its item page and on a refinement board's Questions tab, the same form in both.
 *
 * Each question is numbered across its sections and says why it is asked. Its options are the
 * radio cards or the ticking cards the item page uses for an agent's `AskUserQuestion`, the one
 * the agent recommends marked so and picked from the start (unless a draft says otherwise), and a
 * box takes details or an answer in the owner's own words. What is filled in is kept on the
 * server as a draft a second after the last change, so it carries over between devices; Send
 * needs every question answered. Once answered, the form reads back what was given.
 *
 * Every question and option is the agent's text, shown as text (codes in it are links).
 *
 * Ours, to the `fx/` contract: built of affectUI's Card, Checkbox and Text Area and our Radio, its
 * few styles injected beside it, colour from `--aui-*` tokens.
 */

export type QuestionnaireData = {
  id: number
  /** `open` takes answers; anything else reads back. */
  state?: string
  payload: QuestionnairePayload
  draft?: (FormAnswer | null)[] | null
  answer?: unknown
}

/** The answer as the server keeps it: a list of `{picks, text}`, or `{form: [...]}`. */
export function formOf(v: unknown): FormAnswer[] | null {
  const raw = Array.isArray(v) ? v : v && typeof v === 'object' && Array.isArray((v as { form?: unknown }).form) ? (v as { form: unknown[] }).form : null
  if (!raw) return null
  return raw.map((a) => {
    const o = (a && typeof a === 'object' ? a : {}) as { picks?: unknown; text?: unknown }
    return {
      picks: Array.isArray(o.picks) ? o.picks.filter((p): p is number => Number.isInteger(p)) : [],
      text: typeof o.text === 'string' ? o.text : '',
    }
  })
}

/** The decision each answer became (`answer.decisions, D-n by question, in the flat order). */
export function decisionsOf(v: unknown): (number | null)[] {
  const raw = v && typeof v === 'object' && !Array.isArray(v) ? (v as { decisions?: unknown }).decisions : null
  return Array.isArray(raw) ? raw.map((d) => (Number.isInteger(d) ? (d as number) : null)) : []
}

/** The questions in the order they are numbered and answered: section 1's first. */
export function flatQuestions(p: QuestionnairePayload) {
  return p.sections.flatMap((s, section) => s.questions.map((q) => ({ q, section })))
}

const answered = (a: FormAnswer | undefined) => !!a && (a.picks.length > 0 || a.text.trim() !== '')
const blank = (): FormAnswer => ({ picks: [], text: '' })

/** A second after the last change, the draft is saved. */
const DRAFT_MS = 1000

export function Questionnaire({
  item,
  onAnswered,
  stateNote = true,
}: {
  item: QuestionnaireData
  onAnswered?: (done: string[]) => void
  /** Whether a closed one says so itself; off where the page already does (the item page). */
  stateNote?: boolean
}) {
  const path = `/api/items/${item.id}`
  const flat = flatQuestions(item.payload)
  const open = (item.state ?? 'open') === 'open'
  const [answers, setAnswers] = useState<FormAnswer[]>(() =>
    flat.map(({ q }, i) => {
      // A draft is what the owner left; without one, the agent's recommendation is the start.
      if (item.draft) return item.draft[i] ? { picks: [...item.draft[i]!.picks], text: item.draft[i]!.text } : blank()
      return q.recommended !== null && q.recommended < q.options.length ? { picks: [q.recommended], text: '' } : blank()
    }),
  )
  const [saving, setSaving] = useState<'saving' | 'saved' | null>(null)
  const [draftError, setDraftError] = useState<string | null>(null)
  const [sending, setSending] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [sent, setSent] = useState<string[] | null>(null)
  const timer = useRef(0)
  const pending = useRef<FormAnswer[] | null>(null)

  // Draft writes go one after another, so a slow one never lands after a newer one and puts
  // older answers back; each waits for the one before.
  const chain = useRef<Promise<unknown>>(Promise.resolve())
  const latest = useRef(0)
  const write = (list: FormAnswer[]) => {
    const next = chain.current.then(
      () => api.act(path, 'draft', { answers: list.map((a) => (answered(a) ? a : null)) }),
      () => api.act(path, 'draft', { answers: list.map((a) => (answered(a) ? a : null)) }),
    )
    chain.current = next.catch(() => {})
    return next
  }
  const saveDraft = async (list: FormAnswer[]) => {
    const mine = ++latest.current
    setSaving('saving')
    try {
      await write(list)
      // Only the newest write says how things stand.
      if (mine === latest.current) {
        setSaving('saved')
        setDraftError(null)
      }
    } catch (e) {
      if (mine === latest.current) {
        setSaving(null)
        setDraftError(e instanceof Error ? e.message : String(e))
      }
    }
  }

  // Leaving the page with a change not yet saved saves it then, after any write still on its way.
  useEffect(
    () => () => {
      window.clearTimeout(timer.current)
      if (pending.current) void write(pending.current).catch(() => {})
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [path],
  )

  const change = (next: FormAnswer[]) => {
    setAnswers(next)
    pending.current = next
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => {
      pending.current = null
      void saveDraft(next)
    }, DRAFT_MS)
  }

  const put = (i: number, a: FormAnswer) => change(answers.map((x, n) => (n === i ? a : x)))

  const done = answers.filter(answered).length
  const ready = done === flat.length
  const canRecommend = flat.some(({ q }, i) => !answered(answers[i]) && q.recommended !== null)

  const send = async () => {
    setSending(true)
    setError(null)
    window.clearTimeout(timer.current)
    pending.current = null
    try {
      const r = await api.act<{ done: string[] | string }>(path, 'answer', { form: answers })
      const said = Array.isArray(r.done) ? r.done : [String(r.done)]
      setSent(said)
      onAnswered?.(said)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSending(false)
    }
  }

  if (!open || sent) {
    return <ReadBack item={item} given={sent ? answers : formOf(item.answer)} said={sent} stateNote={stateNote} />
  }

  let n = 0
  return (
    <Stack gap="4" className="fx-qn">
      <style href="fx-qn" precedence="default">
        {css}
      </style>
      {item.payload.intro && (
        <Text as="p" size="2" breakAll style={{ margin: 0, whiteSpace: 'pre-wrap' }}>
          <RefText text={item.payload.intro} />
        </Text>
      )}
      {item.payload.sections.map((s, si) => (
        <section key={si} className="fx-qn__section" aria-label={s.title}>
          <Heading as="h3" size="1">
            <RefText text={s.title} />
          </Heading>
          <Stack gap="2">
            {s.questions.map((q) => {
              const i = n++
              const a = answers[i] ?? blank()
              const pick = (at: number, on: boolean) =>
                put(i, { ...a, picks: q.multi ? (on ? [...a.picks.filter((p) => p !== at), at].sort((x, y) => x - y) : a.picks.filter((p) => p !== at)) : [at] })
              const optionLabel = (label: string, at: number) => (
                <span className="fx-qn__option">
                  {label}
                  {q.recommended === at && (
                    <Badge tone="info" size="sm">
                      Recommended
                    </Badge>
                  )}
                </span>
              )
              return (
                <Card key={i} data-answered={answered(a) || undefined}>
                  <CardHeader
                    titleAs="h4"
                    title={
                      <>
                        <span className="fx-qn__n">{i + 1}.</span> <RefText text={q.text} />
                      </>
                    }
                    description={q.why ? <RefText text={q.why} /> : undefined}
                  />
                  <CardContent>
                    <Stack gap="3">
                      {q.multi ? (
                        <Stack gap="2">
                          {q.options.map((o, oi) => (
                            <Checkbox
                              key={oi}
                              variant="card"
                              label={optionLabel(o.label, oi)}
                              description={o.description ? <RefText text={o.description} /> : undefined}
                              checked={a.picks.includes(oi)}
                              onChange={(e) => pick(oi, e.currentTarget.checked)}
                            />
                          ))}
                        </Stack>
                      ) : (
                        <RadioGroup
                          name={`qn-${item.id}-${i}`}
                          value={a.picks.length > 0 ? String(a.picks[0]) : ''}
                          onChange={(v) => pick(Number(v), true)}
                          options={q.options.map((o, oi) => ({
                            value: String(oi),
                            label: optionLabel(o.label, oi),
                            description: o.description ? <RefText text={o.description} /> : undefined,
                          }))}
                        />
                      )}
                      <Stack gap="2">
                        <TextArea
                          // With an option picked these are details for it; with none, the answer.
                          label={a.picks.length > 0 ? 'Add details (optional)' : 'Or answer in your own words'}
                          value={a.text}
                          onChange={(e) => put(i, { ...a, text: e.currentTarget.value })}
                          minRows={2}
                        />
                        {a.picks.length > 0 && (
                          <Row>
                            <Button variant="ghost" size="sm" onClick={() => put(i, { ...a, picks: [] })}>
                              {q.multi ? 'Untick all, answer in my own words' : 'Clear the option, answer in my own words'}
                            </Button>
                          </Row>
                        )}
                      </Stack>
                    </Stack>
                  </CardContent>
                </Card>
              )
            })}
          </Stack>
        </section>
      ))}
      <div className="fx-qn__foot">
        <Stack gap="2">
          <Row gap="2" justify="between">
            <Text size="2" weight="medium" aria-live="polite">
              {done} of {flat.length} answered
            </Text>
            <Text size="1" tone={draftError ? 'danger' : 'muted'} aria-live="polite">
              {draftError ? `The draft was not saved: ${draftError}` : saving === 'saving' ? 'Saving the draft…' : saving === 'saved' ? 'Draft saved' : ''}
            </Text>
          </Row>
          <Row gap="2">
            <Button
              variant="secondary"
              size="sm"
              disabled={!canRecommend}
              onClick={() =>
                change(answers.map((a, i) => (answered(a) || flat[i].q.recommended === null ? a : { ...a, picks: [flat[i].q.recommended!] })))
              }
            >
              Use recommended for every unanswered
            </Button>
            <Button size="sm" onClick={() => void send()} loading={sending} disabled={!ready || sending}>
              Send answers
            </Button>
          </Row>
          {!ready && (
            <Text size="1" tone="muted">
              Every question needs an option or your own words before you can send.
            </Text>
          )}
          {error && <Note tone="danger" title="The answers were not sent">{error}</Note>}
        </Stack>
      </div>
    </Stack>
  )
}

/** A questionnaire already answered (or closed): each question with what was given. */
function ReadBack({
  item,
  given,
  said,
  stateNote,
}: {
  item: QuestionnaireData
  given: FormAnswer[] | null
  said: string[] | null
  stateNote: boolean
}) {
  const decided = decisionsOf(item.answer)
  let n = 0
  return (
    <Stack gap="4" className="fx-qn">
      <style href="fx-qn" precedence="default">
        {css}
      </style>
      {said ? (
        <Note tone="success" title="Answers sent">
          {said.join(' · ') || 'The agent has them, and each answer is now a decision.'}
        </Note>
      ) : !stateNote ? null : item.state === 'answered' ? (
        <Note tone="info">Answered. Each answer is a decision; change one from the board's Decisions.</Note>
      ) : (
        <Note tone="info">This questionnaire was {item.state ?? 'closed'}; it takes no answers.</Note>
      )}
      {item.payload.sections.map((s, si) => (
        <section key={si} className="fx-qn__section" aria-label={s.title}>
          <Heading as="h3" size="1">
            <RefText text={s.title} />
          </Heading>
          <ol className="fx-qn__read">
            {s.questions.map((q) => {
              const i = n++
              const a = given?.[i]
              const picked = (a?.picks ?? []).filter((p) => p >= 0 && p < q.options.length)
              return (
                <li key={i} className="fx-qn__read-item">
                  <Text size="2" tone="muted" as="div" breakAll>
                    <span className="fx-qn__n">{i + 1}.</span> <RefText text={q.text} />
                  </Text>
                  {picked.length > 0 && (
                    <Text size="2" weight="medium" as="div" breakAll>
                      →{' '}
                      {picked.map((p, k) => (
                        <span key={p}>
                          {k > 0 && ', '}
                          {q.options[p].label}
                          {q.recommended === p && (
                            <Text size="1" tone="muted">
                              {' '}
                              (recommended)
                            </Text>
                          )}
                        </span>
                      ))}
                    </Text>
                  )}
                  {a?.text.trim() && (
                    <Text size="2" weight="medium" as="div" breakAll style={{ whiteSpace: 'pre-wrap' }}>
                      {picked.length > 0 ? '' : '→ '}
                      <RefText text={a.text} />
                    </Text>
                  )}
                  {decided[i] != null && (
                    <Text size="1" tone="muted" as="div">
                      Decision <RefCode code={`D-${decided[i]}`} />
                    </Text>
                  )}
                  {!a && decided[i] == null && item.state === 'answered' && (
                    <Text size="1" tone="muted" as="div">
                      See its decision.
                    </Text>
                  )}
                </li>
              )
            })}
          </ol>
        </section>
      ))}
    </Stack>
  )
}

const css = /* css */ `
.fx-qn__section { display: flex; flex-direction: column; gap: 10px; min-width: 0; }
.fx-qn__n { font-variant-numeric: tabular-nums; color: var(--aui-muted, #737373); }
.fx-qn__option { display: inline-flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.fx-qn__foot {
  position: sticky;
  bottom: 0;
  z-index: 1;
  padding: 12px 0 4px;
  border-top: 1px solid var(--aui-border, #e5e5e5);
  background: var(--aui-surface, #ffffff);
}
:where(.dark, [data-theme="dark"]) .fx-qn__foot {
  border-top-color: var(--aui-border, #2a2a2e);
  background: var(--aui-surface, #19191b);
}
.fx-qn__read { margin: 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: 12px; }
.fx-qn__read-item { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
`

import { useEffect, useState, type ReactNode } from 'react'
import { Link } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { HoverCard } from '@/components/ui/hover-card'
import { Row, Stack, Text } from '@/components/fx/layout'
import { TaskLink, useTaskPeek } from '../../peek'
import * as api from '../../api'

/*
 * Refs – the fleet's short codes, explained where they are written (`refs.rs`).
 *
 * F-1064 is a task, Q-87 something the fleet asked the owner, W-38 a check an agent set, A-12 an
 * attachment, H-3 a habit, P-5 a retrospective's proposal, T-40 a todo, R-7 a secretary's rule,
 * S-2 a sprint. To the owner each is only a code, so wherever one is written (`RefText` finds them
 * in any text) it becomes a link: resting the pointer on it shows what it is and where it stands,
 * a click opens it — a task, and what belongs to one, beside the page; anything else on its own
 * page — and Ctrl+click opens it in a new tab, as any link does. A code that names nothing stays
 * text.
 *
 * The codes on a page are looked up together, in one request, and kept a minute.
 *
 * Ours, to the `fx/` contract: one file, styles injected beside it, colour from `--aui-*` tokens.
 */

export type RefCard = {
  code: string
  kind: string
  title: string
  state: string
  tone: 'success' | 'warning' | 'danger' | 'info' | 'neutral'
  detail: string | null
  /** The task it belongs to, if any. */
  task: { id: string; key: string; title: string } | null
  /** Its own page. */
  href: string
}

/** A code as agents and the orchestrator write it: one of the fleet's letters, a dash, a number. */
const CODE = /\b([FQWAHPTRS])-([1-9]\d{0,9})\b/g

const KINDS: Record<string, string> = {
  task: 'Task',
  item: 'For you',
  wakeup: 'A check its agent set',
  attachment: 'Attachment',
  habit: 'Habit',
  proposal: 'Retrospective proposal',
  todo: 'Todo',
  rule: 'Secretary rule',
  sprint: 'Sprint',
}

/** How long a card is kept: a question gets answered, a check fires. */
const KEEP_MS = 60_000

const cache = new Map<string, { card: RefCard | null; at: number }>()
const waiting = new Map<string, ((card: RefCard | null) => void)[]>()
let queued = new Set<string>()
let timer = 0

/** Every code asked for in the same moment goes in one request. */
async function flush() {
  timer = 0
  const codes = [...queued]
  queued = new Set()
  for (let i = 0; i < codes.length; i += 200) {
    const batch = codes.slice(i, i + 200)
    let refs: Record<string, RefCard> | null = null
    try {
      refs = (await api.get<{ refs: Record<string, RefCard> }>(`/api/refs?codes=${encodeURIComponent(batch.join(','))}`)).refs
    } catch {
      // Not now (signed out, offline): left as text this time, and asked again next time.
    }
    for (const code of batch) {
      const card = refs?.[code] ?? null
      if (refs) cache.set(code, { card, at: Date.now() })
      for (const done of waiting.get(code) ?? []) done(card)
      waiting.delete(code)
    }
  }
}

function lookup(code: string): Promise<RefCard | null> {
  const kept = cache.get(code)
  if (kept && Date.now() - kept.at < KEEP_MS) return Promise.resolve(kept.card)
  return new Promise((done) => {
    waiting.set(code, [...(waiting.get(code) ?? []), done])
    queued.add(code)
    if (!timer) timer = window.setTimeout(() => void flush(), 30)
  })
}

/** The card for a code: `undefined` while it is looked up, `null` when it names nothing. */
function useRefCard(code: string): RefCard | null | undefined {
  const [card, setCard] = useState<RefCard | null | undefined>(() => {
    const kept = cache.get(code)
    return kept && Date.now() - kept.at < KEEP_MS ? kept.card : undefined
  })
  useEffect(() => {
    let live = true
    void lookup(code).then((c) => live && setCard(c))
    return () => {
      live = false
    }
  }, [code])
  return card
}

/** The task a code opens beside the page: a task itself, or the one a check or a file is of. */
function besideOf(card: RefCard): string | null {
  if (card.kind === 'task') return decodeURIComponent(card.href.replace(/^\/tasks\//, ''))
  if (card.kind === 'wakeup' || card.kind === 'attachment') return card.task?.id ?? null
  return null
}

function Preview({ card }: { card: RefCard }) {
  return (
    <Stack gap="2" className="fx-ref__card">
      <Row gap="2">
        <Badge tone={card.tone} size="sm">
          {card.code}
        </Badge>
        <Text size="1" tone="muted">
          {KINDS[card.kind] ?? card.kind}
        </Text>
      </Row>
      <Text size="2" weight="medium" as="p" className="fx-ref__title">
        {card.title}
      </Text>
      <Text size="1" as="p" className="fx-ref__state" data-tone={card.tone}>
        {card.state}
      </Text>
      {card.detail && (
        <Text size="1" tone="muted" as="p" className="fx-ref__detail">
          {card.detail}
        </Text>
      )}
      {card.task && card.kind !== 'task' && (
        <Text size="1" as="p">
          Of <TaskLink id={card.task.id}>{card.task.key}</TaskLink>: {card.task.title}
        </Text>
      )}
      <Text size="1" as="p">
        <Link to={card.href} className="fx-link">
          {card.kind === 'item' && card.tone === 'warning' ? 'Answer it' : 'Open its page'}
        </Link>
      </Text>
    </Stack>
  )
}

/** One code: a link with what it stands for on hover, or text when it names nothing. */
export function RefCode({ code }: { code: string }) {
  const card = useRefCard(code)
  const peek = useTaskPeek()
  if (!card) return <>{code}</>
  const beside = besideOf(card)
  return (
    <>
      <style href="fx-ref" precedence="default">
        {css}
      </style>
      <HoverCard content={<Preview card={card} />} width={340}>
        <Link
          to={beside ? peek.to(beside) : card.href}
          onClick={beside ? peek.onClick(beside) : undefined}
          className="fx-ref"
          data-tone={card.tone}
        >
          {code}
        </Link>
      </HoverCard>
    </>
  )
}

/** Text with every code in it made a `RefCode`; the rest stays text. */
export function RefText({ text }: { text: string }) {
  return <>{refs(text, 'r')}</>
}

/** The same as parts, for a renderer that builds its own (the session's Markdown). */
export function refs(text: string, key: string): ReactNode[] {
  const parts: ReactNode[] = []
  let last = 0
  let i = 0
  for (const m of text.matchAll(CODE)) {
    const at = m.index ?? 0
    if (at > last) parts.push(text.slice(last, at))
    parts.push(<RefCode key={`${key}.${i++}`} code={m[0]} />)
    last = at + m[0].length
  }
  if (last < text.length) parts.push(text.slice(last))
  return parts
}

const css = /* css */ `
.fx-ref {
  color: inherit;
  text-decoration: underline dotted;
  text-decoration-color: var(--aui-muted, #737373);
  text-underline-offset: 2px;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  border-radius: 3px;
}
.fx-ref:hover {
  text-decoration-style: solid;
  text-decoration-color: currentColor;
}
.fx-ref:focus-visible {
  outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7));
  outline-offset: 1px;
}
.fx-ref__card p { margin: 0; }
.fx-ref__title, .fx-ref__detail {
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 4;
  overflow: hidden;
}
.fx-ref__state[data-tone="success"] { color: var(--aui-success, #1e8a4f); }
.fx-ref__state[data-tone="warning"] { color: var(--aui-warning, #b25e00); }
.fx-ref__state[data-tone="danger"] { color: var(--aui-danger, #c4320a); }
.fx-ref__state[data-tone="info"] { color: var(--aui-info, #2456d6); }
`

import { useEffect, useState, type ReactNode } from 'react'
import { Link } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { HoverCard } from '@/components/ui/hover-card'
import { IconButton } from '@/components/ui/icon-button'
import { Copy01Icon, Tick02Icon } from '@hugeicons/core-free-icons'
import { Row, Stack, Text } from '@/components/fx/layout'
import { TaskLink, useTaskPeek } from '../../peek'
import * as api from '../../api'
import { VIEW_PARAM } from './attachment-viewer'

/*
 * Refs – the fleet's short codes, explained where they are written (`refs.rs`).
 *
 * F-1064 is a task, Q-87 something the fleet asked the owner, W-38 a check an agent set, A-12 an
 * attachment, H-3 a habit, P-5 a retrospective's proposal, T-40 a todo, R-7 a secretary's rule,
 * S-2 a sprint, D-3 a decision (one answer of the owner's, kept as data, which opens on its task's
 * refinement board); and a Jira ticket's key (BIOINS-5702, DAP-12) is one too, of the fleet's copy of
 * every connected Jira. To the owner each is only a code, so wherever one is written (`RefText` finds them
 * in any text) it becomes a link: resting the pointer on it shows what it is and where it stands,
 * a click opens it — a task, and what belongs to one, beside the page; anything else on its own
 * page, a ticket in Jira in a tab of its own — and Ctrl+click opens it in a new tab, as any link
 * does. A code that names nothing stays text: a word shaped like a key (UTF-8, SHA-256) is asked
 * about and, naming no ticket, left as it is.
 *
 * Its card has a button that copies the code itself, to send it on (a chat, a ticket, a commit).
 *
 * The codes on a page are looked up together, in one request, and kept a minute; a card opened
 * after that is looked up again (a question gets answered, a check fires).
 *
 * Ours, to the `fx/` contract: one file, styles injected beside it, colour from `--aui-*` tokens.
 */

export type RefCard = {
  code: string
  kind: string
  title: string
  state: string
  /** The time its state is about (answered, due), shown in the owner's own time after it. */
  at: string | null
  tone: 'success' | 'warning' | 'danger' | 'info' | 'neutral'
  detail: string | null
  /** The task it belongs to, if any. */
  task: { id: string; key: string; title: string } | null
  /** Its own page. */
  href: string
}

/**
 * A code as agents and the orchestrator write it: one of the fleet's letters, a dash, a number;
 * or a ticket's key, a project key (a capital, then one to nine capitals or digits), a dash and a
 * number (`refs::parse_ticket`). Not inside a URL, a path or a longer name (`?id=A-12`,
 * `/browse/BIOINS-4`, `x-F-12`), where it is part of something else. What may come before it is
 * matched as group 1 rather than looked behind for: a browser without lookbehind (Safari before
 * 16.4) would fail on the pattern, and with it the whole app, which imports this file.
 */
const CODE = /(^|[^/=?&#.\w-])([FQWAHPTRSD]-[1-9]\d{0,9}|[A-Z][A-Z0-9]{1,9}-[1-9]\d{0,9})(?![\w/-])/g

const KINDS: Record<string, string> = {
  task: 'Task',
  item: 'For you',
  wakeup: 'A check its agent set',
  usage: 'The orchestrator, after a usage limit',
  attachment: 'Attachment',
  habit: 'Habit',
  proposal: 'Retrospective proposal',
  todo: 'Todo',
  rule: 'Secretary rule',
  sprint: 'Sprint',
  ticket: 'Jira ticket',
  decision: 'Decision',
}

/** How long a card is kept: a question gets answered, a check fires. */
const KEEP_MS = 60_000
/** How many cards are kept at most: a tab left open for days sees a lot of codes. */
const KEEP_MAX = 2000

const cache = new Map<string, { card: RefCard | null; at: number }>()
/** `undefined` for a lookup that failed: not known, which is not "names nothing". */
const waiting = new Map<string, ((card: RefCard | null | undefined) => void)[]>()
let queued = new Set<string>()
let timer = 0

/** A card still worth showing, or nothing; one past its time is let go. */
function kept(code: string): { card: RefCard | null } | undefined {
  const k = cache.get(code)
  if (!k) return undefined
  if (Date.now() - k.at < KEEP_MS) return k
  cache.delete(code)
  return undefined
}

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
    if (refs && cache.size + batch.length > KEEP_MAX) cache.clear()
    for (const code of batch) {
      const card = refs ? (refs[code] ?? null) : undefined
      if (card !== undefined) cache.set(code, { card, at: Date.now() })
      for (const done of waiting.get(code) ?? []) done(card)
      waiting.delete(code)
    }
  }
}

function lookup(code: string): Promise<RefCard | null | undefined> {
  const k = kept(code)
  if (k) return Promise.resolve(k.card)
  return new Promise((done) => {
    waiting.set(code, [...(waiting.get(code) ?? []), done])
    queued.add(code)
    if (!timer) timer = window.setTimeout(() => void flush(), 30)
  })
}

/**
 * The card for a code: `undefined` while it is looked up, `null` when it names nothing. Held with
 * the code it is for, so a component whose code changes never shows the last one's card; and
 * `refresh` looks it up again when what is held is past its time.
 */
function useRefCard(code: string): { card: RefCard | null | undefined; refresh: () => void } {
  const [held, setHeld] = useState<{ code: string; card: RefCard | null | undefined }>(() => ({
    code,
    card: kept(code)?.card,
  }))
  const [asked, setAsked] = useState(0)
  useEffect(() => {
    let live = true
    // A lookup that failed (signed out, offline) leaves what is held as it was: a card shown is
    // not taken away from under the pointer.
    void lookup(code).then((card) => {
      if (live && card !== undefined) setHeld({ code, card })
    })
    return () => {
      live = false
    }
  }, [code, asked])
  return {
    card: held.code === code ? held.card : kept(code)?.card,
    refresh: () => {
      if (!kept(code)) setAsked((n) => n + 1)
    },
  }
}

/** The task a code opens beside the page: a task itself, or the one a check or a file is of. */
function besideOf(card: RefCard): string | null {
  if (card.kind === 'task') return decodeURIComponent(card.href.replace(/^\/tasks\//, ''))
  if (card.kind === 'wakeup' || card.kind === 'usage' || card.kind === 'attachment') return card.task?.id ?? null
  return null
}

const whenOf = (at: string) =>
  new Date(at).toLocaleString(undefined, { weekday: 'short', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })

/**
 * Puts a text on the clipboard. Without the Clipboard API (a page not served securely, a denied
 * permission) a selected hidden field and the older copy command stand in; `false` if neither did.
 */
async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    const area = document.createElement('textarea')
    area.value = text
    area.setAttribute('readonly', '')
    area.style.cssText = 'position:fixed;opacity:0;pointer-events:none'
    document.body.appendChild(area)
    area.select()
    let ok = false
    try {
      ok = document.execCommand('copy')
    } catch {
      ok = false
    }
    area.remove()
    return ok
  }
}

/** Copies the code, and says for a moment that it did (or that it could not). */
function CopyCode({ code }: { code: string }) {
  const [said, setSaid] = useState<'copied' | 'failed' | null>(null)
  useEffect(() => {
    if (!said) return
    const t = window.setTimeout(() => setSaid(null), 1400)
    return () => window.clearTimeout(t)
  }, [said])
  const label = said === 'copied' ? 'Copied' : said === 'failed' ? 'Could not copy: select the code instead' : `Copy ${code}`
  return (
    <IconButton
      size="sm"
      icon={said === 'copied' ? Tick02Icon : Copy01Icon}
      label={label}
      className="fx-ref__copy"
      data-copied={said === 'copied' || undefined}
      onClick={() => void copyText(code).then((ok) => setSaid(ok ? 'copied' : 'failed'))}
    />
  )
}

function Preview({ card }: { card: RefCard }) {
  return (
    <Stack gap="2" className="fx-ref__card">
      <Row gap="2" justify="between" wrap={false}>
        <Row gap="2">
          <Badge tone={card.tone} size="sm">
            {card.code}
          </Badge>
          <Text size="1" tone="muted">
            {KINDS[card.kind] ?? card.kind}
          </Text>
        </Row>
        <CopyCode code={card.code} />
      </Row>
      <Text size="2" weight="medium" as="div" className="fx-ref__title">
        {card.title}
      </Text>
      <Text size="1" as="div" className="fx-ref__state" data-tone={card.tone}>
        {card.state}
        {card.at && ` ${whenOf(card.at)}`}
      </Text>
      {card.detail && (
        <Text size="1" tone="muted" as="div" className="fx-ref__detail">
          {card.detail}
        </Text>
      )}
      {card.task && card.kind !== 'task' && (
        <Text size="1" as="div">
          {card.kind === 'ticket' ? 'Worked in' : 'Of'} <TaskLink id={card.task.id}>{card.task.key}</TaskLink>: {card.task.title}
        </Text>
      )}
      <Text size="1" as="div">
        {card.kind === 'ticket' ? (
          <a href={card.href} target="_blank" rel="noreferrer" className="fx-link">
            Open in Jira
          </a>
        ) : (
          <Link to={card.href} className="fx-link">
            {card.kind === 'item' && card.tone === 'warning' ? 'Answer it' : 'Open its page'}
          </Link>
        )}
      </Text>
    </Stack>
  )
}

/** One code: a link with what it stands for on hover, or text when it names nothing. */
export function RefCode({ code }: { code: string }) {
  const { card, refresh } = useRefCard(code)
  const peek = useTaskPeek()
  if (!card) return <>{code}</>
  const beside = besideOf(card)
  // A file opens in the viewer, with its task beside the page as any code of a task does.
  const file = card.kind === 'attachment' && card.href.includes('attachment=')
  const to = (() => {
    if (!beside) return card.href
    const t = peek.to(beside)
    // `peek.to` gives a path object; a string `To` (its type allows one) is used as it is.
    if (!file || typeof t === 'string') return t
    const q = new URLSearchParams(t.search)
    q.set(VIEW_PARAM, card.code)
    return { ...t, search: `?${q}` }
  })()
  // A ticket's page is Jira's, outside this app: a tab of its own.
  if (card.kind === 'ticket') {
    return (
      <>
        <style href="fx-ref" precedence="default">
          {css}
        </style>
        <HoverCard content={<Preview card={card} />} width={340} onOpenChange={(open) => open && refresh()}>
          <a href={card.href} target="_blank" rel="noreferrer" className="fx-ref" data-tone={card.tone}>
            {code}
          </a>
        </HoverCard>
      </>
    )
  }
  return (
    <>
      <style href="fx-ref" precedence="default">
        {css}
      </style>
      <HoverCard content={<Preview card={card} />} width={340} onOpenChange={(open) => open && refresh()}>
        <Link
          to={to}
          onClick={beside && !file ? peek.onClick(beside) : undefined}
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
    const code = m[2]
    const at = (m.index ?? 0) + m[1].length
    if (at > last) parts.push(text.slice(last, at))
    // Keyed by the code too: another code in the same place is another link, not this one's.
    parts.push(<RefCode key={`${key}.${i++}.${code}`} code={code} />)
    last = at + code.length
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
.fx-ref__card { font-style: normal; white-space: normal; }
/* Pulled into the card's padding, so the button's square adds no height to the header row. */
.fx-ref__copy { flex: none; margin: -6px -6px -6px 0; }
.fx-ref__copy[data-copied] { color: var(--aui-success, #1e8a4f); }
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

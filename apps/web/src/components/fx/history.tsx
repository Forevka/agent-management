import { useState } from 'react'
import { Button } from '@/components/ui/button'
import { Row, Stack, Text } from '@/components/fx/layout'
import { RefText } from '@/components/fx/refs'

/*
 * History – a task's story (`history.rs`): its stages with how long each took, a few totals, and
 * everything that happened to it in order, the ticket's own status changes from Jira among them.
 * The point is where the time went: a change that waited a day on review shows as the long stretch
 * of the bar, with each of its agent's checks under it.
 *
 * Ours, to the `fx/` contract: one file, styles injected beside it, colour from `--aui-*` tokens
 * (which flip for dark mode in `aui.css`), meaning only status. Everything in an entry that someone
 * other than the owner wrote (an agent's words, a ticket's names) is shown as text.
 */

export type HistoryEntry = {
  at: string
  kind: string
  title: string
  text: string | null
  by: string | null
  /** For a message into a session: what the agent answered at the end of that turn. */
  outcome: string | null
  /** When what it set up is due: a check's time, the end of a usage cut-off. */
  due: string | null
  /** No longer applies: a check its agent replaced before it was due. */
  faded: boolean
}

export type HistoryPhase = { key: string; label: string; from: string; to: string | null; note: string | null }

export type TaskHistoryData = {
  phases: HistoryPhase[]
  stats: { sessions: number; active_ms: number; waited_on_you_ms: number; checks: number }
  ticket: { key: string; status: string | null; since: string | null; by: string | null } | null
  jira_error: string | null
  entries: HistoryEntry[]
  /** How many of the oldest entries were left out. */
  dropped: number
}

type Tone = 'neutral' | 'info' | 'success' | 'warning' | 'danger'

/** What each kind of entry means, as a colour: work, a wait, done, or something wrong. */
const TONES: Record<string, Tone> = {
  approved: 'success',
  milestone: 'success',
  done: 'success',
  link: 'success',
  plan: 'warning',
  question: 'warning',
  permission: 'warning',
  changes: 'warning',
  wait: 'warning',
  usage: 'warning',
  silent: 'warning',
  failed: 'danger',
  stopped: 'danger',
  wake: 'info',
  check: 'info',
  jira: 'info',
}

/** Stages: waiting is a warning, work is info, done is success. */
const PHASE_TONES: Record<string, Tone> = {
  queued: 'neutral',
  planning: 'info',
  implementing: 'info',
  review: 'warning',
  done: 'success',
}

/** `3d 4h`, `2h 10m`, `14m`, `40s`. */
export function span(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000))
  const d = Math.floor(s / 86400)
  const h = Math.floor((s % 86400) / 3600)
  const m = Math.floor((s % 3600) / 60)
  if (d > 0) return `${d}d ${h}h`
  if (h > 0) return `${h}h ${m}m`
  if (m > 0) return `${m}m`
  return `${s}s`
}

const ms = (at: string) => new Date(at).getTime()
const dayOf = (at: string) =>
  new Date(at).toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric' })
const timeOf = (at: string) => new Date(at).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
const whenOf = (at: string) => `${dayOf(at)} ${timeOf(at)}`
/** From one time to another, the day said once when both fall on it. */
const range = (from: string, to: string) =>
  `from ${whenOf(from)} to ${dayOf(to) === dayOf(from) ? timeOf(to) : whenOf(to)}`

/** An entry's key: what it is and when, which stays the same as older entries drop off. */
function keyOf(e: HistoryEntry): string {
  return `${e.at}|${e.kind}|${e.title}|${(e.text ?? '').slice(0, 40)}`
}

/** A run of an agent's checks, folded: following a merge request is mostly this. */
type Item = { one: HistoryEntry } | { checks: HistoryEntry[] }

/** Entries, with every run of four or more checks in a row (set, then woken) folded into one. */
function fold(entries: HistoryEntry[]): Item[] {
  const out: Item[] = []
  let run: HistoryEntry[] = []
  const flush = () => {
    if (run.length >= 4) out.push({ checks: run })
    else run.forEach((e) => out.push({ one: e }))
    run = []
  }
  for (const e of entries) {
    if (e.kind === 'wake' || e.kind === 'check') run.push(e)
    else {
      flush()
      out.push({ one: e })
    }
  }
  flush()
  return out
}

/** Long text, a few lines of it until asked for the rest. */
function Words({ text, quote }: { text: string; quote?: boolean }) {
  const [open, setOpen] = useState(false)
  const long = text.length > 240 || text.split('\n').length > 3
  return (
    <div className="fx-history__words" data-quote={quote || undefined}>
      <Text size="1" tone="muted" as="p" className="fx-history__text" data-open={open || !long || undefined}>
        <RefText text={text} />
      </Text>
      {long && (
        <Button size="sm" variant="ghost" onClick={() => setOpen(!open)}>
          {open ? 'Less' : 'More'}
        </Button>
      )}
    </div>
  )
}

function Entry({ e }: { e: HistoryEntry }) {
  return (
    <li className="fx-history__entry" data-tone={TONES[e.kind] ?? 'neutral'} data-faded={e.faded || undefined}>
      <time className="fx-history__time" dateTime={e.at} title={new Date(e.at).toLocaleString()}>
        {timeOf(e.at)}
      </time>
      <span className="fx-history__dot" aria-hidden="true" />
      <div className="fx-history__body">
        <Row gap="1">
          <Text size="2" weight="medium">
            <RefText text={e.title} />
          </Text>
          {e.due && (
            <Text size="1" tone="muted">
              · {e.kind === 'usage' ? 'until' : 'for'} {whenOf(e.due)}
            </Text>
          )}
          {e.by && (
            <Text size="1" tone="muted">
              · {e.by}
            </Text>
          )}
          {e.faded && (
            <Text size="1" tone="muted">
              · cancelled before it was due
            </Text>
          )}
        </Row>
        {e.text && <Words text={e.text} />}
        {e.outcome && <Words text={e.outcome} quote />}
      </div>
    </li>
  )
}

/** A folded run of checks: how many and over how long, the latest word, and the rest on request. */
function Checks({ entries }: { entries: HistoryEntry[] }) {
  const [open, setOpen] = useState(false)
  const woke = entries.filter((e) => e.kind === 'wake').length
  const first = entries[0]
  const last = entries[entries.length - 1]
  const latest = [...entries].reverse().find((e) => e.kind === 'check' && e.text)
  if (open) {
    return (
      <>
        <li className="fx-history__fold">
          <Button size="sm" variant="ghost" onClick={() => setOpen(false)}>
            Fold the {entries.length} checks
          </Button>
        </li>
        {entries.map((e, i) => (
          <Entry key={`${keyOf(e)}|${i}`} e={e} />
        ))}
      </>
    )
  }
  return (
    <li className="fx-history__entry" data-tone="info">
      <time className="fx-history__time" dateTime={first.at}>
        {timeOf(first.at)}
      </time>
      <span className="fx-history__dot" aria-hidden="true" />
      <div className="fx-history__body">
        <Row gap="1">
          <Text size="2" weight="medium">
            {woke > 0
              ? `Its agent checked ${woke} time${woke === 1 ? '' : 's'}`
              : `Its agent set ${entries.length} checks`}
          </Text>
          <Text size="1" tone="muted">
            · over {span(ms(last.at) - ms(first.at))}, until {whenOf(last.at)}
          </Text>
        </Row>
        {latest?.text && <Words text={`Latest: ${latest.text}`} />}
        <Button size="sm" variant="ghost" onClick={() => setOpen(true)}>
          Show each
        </Button>
      </div>
    </li>
  )
}

/** The stages as one bar, each as long as it took, and the same in words beneath. */
function Stages({ phases }: { phases: HistoryPhase[] }) {
  const now = Date.now()
  const length = (p: HistoryPhase) => Math.max(0, (p.to ? ms(p.to) : now) - ms(p.from))
  // The last stage of a finished task is a moment, not a stretch: it has no bar of its own.
  const timed = phases.filter((p) => p.key !== 'done')
  const total = timed.reduce((n, p) => n + length(p), 0) || 1
  return (
    <Stack gap="2">
      <div className="fx-history__bar" role="img" aria-label="Where the time went">
        {timed.map((p, i) => (
          <span
            key={i}
            className="fx-history__stage"
            data-tone={PHASE_TONES[p.key] ?? 'neutral'}
            style={{ flexGrow: Math.max(length(p) / total, 0.02) }}
            title={`${p.label}: ${span(length(p))}${p.to ? '' : ' so far'}`}
          />
        ))}
      </div>
      <dl className="fx-history__stages">
        {phases.map((p, i) => (
          <div key={i} className="fx-history__stageline" data-tone={PHASE_TONES[p.key] ?? 'neutral'}>
            <dt>
              <span className="fx-history__swatch" aria-hidden="true" />
              {p.label}
            </dt>
            <dd>
              <Text size="1" weight="medium">
                {p.key === 'done' ? whenOf(p.from) : `${span(length(p))}${p.to ? '' : ' so far'}`}
              </Text>
              {p.key !== 'done' && (
                <Text size="1" tone="muted">
                  {' '}
                  {p.to ? range(p.from, p.to) : `since ${whenOf(p.from)}`}
                </Text>
              )}
              {p.note && (
                <Text size="1" tone="muted" as="div">
                  <RefText text={p.note} />
                </Text>
              )}
            </dd>
          </div>
        ))}
      </dl>
    </Stack>
  )
}

export function TaskHistory({ history: h }: { history: TaskHistoryData }) {
  const items = fold(h.entries)
  let day = ''
  return (
    <Stack gap="4">
      <style href="fx-history" precedence="default">
        {css}
      </style>
      <Stages phases={h.phases} />
      <Text size="1" tone="muted" as="p">
        {h.stats.sessions} session{h.stats.sessions === 1 ? '' : 's'} · its agents at work {span(h.stats.active_ms)} ·
        waiting on you {span(h.stats.waited_on_you_ms)}
        {h.stats.checks > 0 && ` · woke up to check ${h.stats.checks} time${h.stats.checks === 1 ? '' : 's'}`}
        {h.ticket?.status &&
          ` · ${h.ticket.key} in ${h.ticket.status}${h.ticket.since ? ` since ${whenOf(h.ticket.since)}` : ''}${
            h.ticket.by ? `, moved by ${h.ticket.by}` : ''
          }`}
      </Text>
      {h.jira_error && (
        <Text size="1" tone="warning" as="p">
          The ticket's status changes could not be read from Jira: {h.jira_error}
        </Text>
      )}
      {h.dropped > 0 && (
        <Text size="1" tone="muted" as="p">
          The oldest {h.dropped} entries are left out.
        </Text>
      )}
      <ol className="fx-history">
        {items.flatMap((it) => {
          const first = 'one' in it ? it.one : it.checks[0]
          const d = dayOf(first.at)
          const header = d !== day
          day = d
          // Keyed by what it is, not where: when the oldest entries are left out, an entry opened
          // with "More" stays the one that is open.
          const entry =
            'one' in it ? <Entry key={keyOf(it.one)} e={it.one} /> : <Checks key={`f|${keyOf(first)}`} entries={it.checks} />
          return header
            ? [
                <li key={`d|${d}`} className="fx-history__day">
                  <Text size="1" weight="medium" tone="muted">
                    {d}
                  </Text>
                </li>,
                entry,
              ]
            : [entry]
        })}
      </ol>
    </Stack>
  )
}

const css = /* css */ `
.fx-history {
  --fx-h-line: var(--aui-border, #e5e5e5);
  --fx-h-muted: var(--aui-muted, #737373);
  list-style: none;
  margin: 0;
  padding: 0;
  display: grid;
  gap: 2px;
}
.fx-history__day {
  padding: 12px 0 4px 64px;
}
.fx-history__day:first-child { padding-top: 0; }
.fx-history__entry {
  --fx-h-tone: var(--aui-border-strong, #d4d4d8);
  display: grid;
  grid-template-columns: 48px 16px minmax(0, 1fr);
  align-items: start;
  column-gap: 8px;
  padding: 4px 0;
}
.fx-history__entry[data-tone="info"] { --fx-h-tone: var(--aui-info, #2456d6); }
.fx-history__entry[data-tone="success"] { --fx-h-tone: var(--aui-success, #1e8a4f); }
.fx-history__entry[data-tone="warning"] { --fx-h-tone: var(--aui-warning, #b25e00); }
.fx-history__entry[data-tone="danger"] { --fx-h-tone: var(--aui-danger, #c4320a); }
.fx-history__entry[data-faded] { opacity: 0.55; }
.fx-history__time {
  font-size: 12px;
  line-height: 20px;
  color: var(--fx-h-muted);
  font-variant-numeric: tabular-nums;
  text-align: end;
}
.fx-history__dot {
  width: 9px;
  height: 9px;
  margin: 6px auto 0;
  border-radius: 50%;
  background: var(--fx-h-tone);
  box-shadow: 0 0 0 3px var(--aui-surface, #ffffff);
}
.fx-history__body { min-width: 0; display: grid; gap: 2px; justify-items: start; }
.fx-history__words { display: grid; justify-items: start; gap: 0; }
.fx-history__words[data-quote] {
  border-inline-start: 2px solid var(--fx-h-line);
  padding-inline-start: 8px;
  margin-top: 2px;
}
.fx-history__text {
  margin: 0;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 3;
  overflow: hidden;
}
.fx-history__text[data-open] { display: block; -webkit-line-clamp: none; overflow: visible; }
.fx-history__fold { padding-inline-start: 64px; }

.fx-history__bar {
  display: flex;
  gap: 2px;
  height: 10px;
  border-radius: 999px;
  overflow: hidden;
  background: var(--aui-subtle, #f0f0f0);
}
.fx-history__stage, .fx-history__swatch { background: var(--aui-border-strong, #d4d4d8); }
.fx-history__stage { min-width: 6px; }
.fx-history__stageline[data-tone="info"] .fx-history__swatch, .fx-history__stage[data-tone="info"] { background: var(--aui-info, #2456d6); }
.fx-history__stageline[data-tone="success"] .fx-history__swatch, .fx-history__stage[data-tone="success"] { background: var(--aui-success, #1e8a4f); }
.fx-history__stageline[data-tone="warning"] .fx-history__swatch, .fx-history__stage[data-tone="warning"] { background: var(--aui-warning, #b25e00); }
.fx-history__stages {
  margin: 0;
  display: grid;
  gap: 6px;
}
.fx-history__stageline {
  display: grid;
  grid-template-columns: minmax(9rem, max-content) minmax(0, 1fr);
  column-gap: 12px;
  align-items: baseline;
}
.fx-history__stageline dt {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  color: var(--aui-ink, #171717);
}
.fx-history__stageline dd { margin: 0; min-width: 0; }
.fx-history__swatch {
  width: 8px;
  height: 8px;
  border-radius: 2px;
  flex: none;
}
.fx-history__stageline dt > .fx-history__swatch { display: inline-block; }
@media (max-width: 560px) {
  .fx-history__stageline { grid-template-columns: minmax(0, 1fr); }
  .fx-history__entry { grid-template-columns: 40px 12px minmax(0, 1fr); column-gap: 6px; }
  .fx-history__day, .fx-history__fold { padding-inline-start: 52px; }
}
`

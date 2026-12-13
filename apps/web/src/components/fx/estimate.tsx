import { useEffect, useState, type ReactNode } from 'react'
import { Button } from '@/components/ui/button'
import { HoverCard } from '@/components/ui/hover-card'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Spinner } from '@/components/ui/spinner'

/*
 * Estimate – a ticket's size (`estimates.rs`): complexity (how hard it is to understand, design
 * and untangle) and effort (how long an agent works on it), each 1 to 5, make its story points;
 * with them a forecast of fresh tokens and agent working minutes, and the share of a five-hour
 * window the roadmap's plan pours. `EstimateBadge` shows the points with the whole estimate a
 * hover away; `EstimateEditor` is the owner's own estimate, saved as one more in the ticket's
 * history. Ours, to the `fx/` contract: styles beside it, `--aui-*` tokens, dark mode by ancestor.
 */

export type EstimateData = {
  id: number
  /** planner, brain, owner or worker */
  source: string
  actor: string
  complexity: number | null
  effort: number | null
  points: number | null
  tokens: number | null
  minutes: number | null
  usage: number
  confidence: string | null
  rationale: string | null
  at: string
}

export const COMPLEXITY = ['', 'mechanical', 'straightforward', 'needs design thought', 'hard or ambiguous', 'unknowns, research']
export const EFFORT = ['', 'up to 30 min', 'up to an hour', 'up to 3 hours', 'up to a day', 'more than a day: split it']

/** The same table as `estimates::points`: the Fibonacci number of complexity + effort. */
export function points(complexity: number, effort: number): number {
  const FIB = [1, 1, 2, 3, 5, 8, 13, 21, 21]
  const c = Math.min(5, Math.max(1, complexity))
  const e = Math.min(5, Math.max(1, effort))
  return FIB[c + e - 2]
}

export function tokensText(n: number | null | undefined): string {
  if (n == null) return '—'
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n >= 10_000_000 ? 0 : 1)}M`
  if (n >= 1_000) return `${Math.round(n / 1_000)}k`
  return String(n)
}

export function minutesText(m: number | null | undefined): string {
  if (m == null) return '—'
  if (m < 60) return `${m} min`
  const h = Math.floor(m / 60)
  const r = m % 60
  return r ? `${h} h ${r}` : `${h} h`
}

const BY: Record<string, string> = { planner: 'the planner', brain: 'the orchestrator', owner: 'you', worker: 'the agent on it' }

/** Who gave an estimate, in words. */
export const byWhom = (e: EstimateData) => BY[e.source] ?? e.actor

/** The estimate in a few lines: what a hover over its points says. */
export function estimateHint(e: EstimateData | null | undefined): string {
  if (!e) return 'Not estimated yet'
  const lines: string[] = []
  if (e.points != null && e.complexity != null && e.effort != null) {
    lines.push(`${e.points} point${e.points === 1 ? '' : 's'}`)
    lines.push(`Complexity ${e.complexity} · ${COMPLEXITY[e.complexity]}`)
    lines.push(`Effort ${e.effort} · ${EFFORT[e.effort]}`)
  }
  const forecast = [e.tokens != null ? `~${tokensText(e.tokens)} tokens` : null, e.minutes != null ? `~${minutesText(e.minutes)} of agent time` : null]
    .filter(Boolean)
    .join(' · ')
  if (forecast) lines.push(forecast)
  lines.push(`${e.usage}% of a five-hour window`)
  lines.push(`By ${byWhom(e)}${e.confidence ? `, ${e.confidence} confidence` : ''}`)
  if (e.rationale) lines.push(e.rationale.split('\n')[0])
  return lines.join('\n')
}

/** What a task's work has taken so far (`progress`), held against its ticket's estimate. */
export type ProgressData = { tokens: number; active_minutes: number | null }

/** The work so far against the forecast, as a line for the estimate's hover: "So far" while the
 *  task goes on, "Used" once it finished. Nothing when there is no task to measure. */
export function progressLines(e: EstimateData | null | undefined, p: ProgressData | null | undefined, finished: boolean): string[] {
  if (!p) return []
  if (p.tokens === 0 && !p.active_minutes) return [finished ? 'Finished with no work measured' : 'No work on it yet']
  const of = (planned: string | null) => (planned ? ` of ~${planned}` : '')
  const parts = [`${tokensText(p.tokens)}${of(e?.tokens != null ? tokensText(e.tokens) : null)} tokens`]
  if (p.active_minutes != null) parts.push(`${minutesText(p.active_minutes)}${of(e?.minutes != null ? minutesText(e.minutes) : null)} of agent time`)
  return [`${finished ? 'Used' : 'So far'}: ${parts.join(' · ')}`]
}

/** The whole estimate in a few lines, and any lines after it (the work so far): what a hover over
 *  the points shows. */
export function EstimateCard({ e, more, ticket }: { e: EstimateData | null | undefined; more?: string[]; /** The ticket's key, above it all */ ticket?: string }) {
  return (
    <div className="fx-est__card">
      <style href="fx-estimate" precedence="default">
        {css}
      </style>
      {ticket && <p data-ticket="">{ticket}</p>}
      {estimateHint(e)
        .split('\n')
        .map((l, i) => (
          <p key={i} data-first={i === 0 ? '' : undefined}>
            {l}
          </p>
        ))}
      {(more ?? []).map((l, i) => (
        <p key={`more-${i}`} data-more={i === 0 ? '' : undefined}>
          {l}
        </p>
      ))}
    </div>
  )
}

/** The points, with the whole estimate (and `more`, such as the work so far) on hover. */
export function EstimateBadge({ e, more }: { e: EstimateData | null | undefined; more?: string[] }) {
  const label = e?.points != null ? `${e.points} pts` : e ? `${e.usage}%` : '—'
  return (
    <>
      <style href="fx-estimate" precedence="default">
        {css}
      </style>
      <HoverCard width={300} content={<EstimateCard e={e} more={more} />}>
        <button type="button" className="fx-est__badge">
          {label}
        </button>
      </HoverCard>
    </>
  )
}

/** A ticket's latest ask for an estimate (`estimates::ask`). */
export type EstimateRequestData = {
  /** asked (being estimated), done, or failed (asked a few times, no answer) */
  state: string
  /** planner, brain, or owner (its project runs under its own Claude account and no planner
   *  serves it, so nobody but the owner estimates it) */
  asked_of: string
  requested_by: string
  attempts: number
  asked_at: string
  answered_at: string | null
}

/** Whether a ticket waits for the owner's own estimate: nobody else was asked, so nothing is in
 *  progress, and no estimate since. */
export function waitsForOwner(e: EstimateData | null | undefined, q: EstimateRequestData | null | undefined): boolean {
  if (q?.state !== 'asked' || q.asked_of !== 'owner') return false
  return !e || new Date(e.at).getTime() < new Date(q.asked_at).getTime()
}

/** Whether a ticket is being estimated now: asked of the planner or the orchestrator, and no
 *  estimate since. One left to the owner is not (`waitsForOwner`). */
export function estimating(e: EstimateData | null | undefined, q: EstimateRequestData | null | undefined): boolean {
  if (q?.state !== 'asked' || q.asked_of === 'owner') return false
  return !e || new Date(e.at).getTime() < new Date(q.asked_at).getTime()
}

function since(at: string, now: number): string {
  const s = Math.max(0, Math.floor((now - new Date(at).getTime()) / 1000))
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, '0')}s`
  return `${Math.floor(m / 60)}h ${m % 60}m`
}

/** How long it has been, ticking every second while shown. */
function Elapsed({ at }: { at: string }) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(t)
  }, [])
  return <span className="fx-est__elapsed">{since(at, now)}</span>
}

/** A ticket's estimate in one place, in one of three states: estimated (its points, the whole
 *  estimate on hover), being estimated (a spinner and how long since it was asked), or not
 *  estimated ("–" and a button that asks for one; also after an ask nobody answered). A ticket
 *  with only a share of a window guessed for it counts as not estimated. */
export function EstimateStatus({
  e,
  request,
  onRequest,
  more,
}: {
  e: EstimateData | null | undefined
  request: EstimateRequestData | null | undefined
  /** Asks for an estimate; true when the ask went out. Absent: no button. */
  onRequest?: () => Promise<boolean>
  /** Lines the points' hover adds after the estimate (the work so far). */
  more?: string[]
}) {
  const [busy, setBusy] = useState(false)
  // After an ask went out, the button stays off until the page shows that ask (a newer one than
  // the ask it had), so a second click cannot send a second one.
  const [sent, setSent] = useState<string | null>(null)
  const lastAsk = request?.asked_at ?? ''
  const waitingForPage = sent !== null && sent === lastAsk
  const who = request?.asked_of === 'planner' ? 'the planner' : 'the orchestrator'
  if (estimating(e, request) && request) {
    return (
      <span
        className="fx-est__status"
        data-state="busy"
        title={`Asked ${who} ${since(request.asked_at, Date.now())} ago${request.attempts > 1 ? ` (ask ${request.attempts})` : ''}`}
      >
        <style href="fx-estimate" precedence="default">
          {css}
        </style>
        <Spinner size={12} label="Being estimated" />
        <Elapsed at={request.asked_at} />
      </span>
    )
  }
  if (e?.points != null) return <EstimateBadge e={e} more={more} />
  const failed = request?.state === 'failed'
  const yours = waitsForOwner(e, request)
  return (
    <span className="fx-est__status" data-state="none">
      <style href="fx-estimate" precedence="default">
        {css}
      </style>
      <span
        className="fx-est__dash"
        data-yours={yours || undefined}
        title={
          yours
            ? 'Its project runs under its own Claude account and no planner serves it, so only you estimate it'
            : failed
              ? `Asked ${who} ${request?.attempts ?? 0} times; no answer`
              : e
                ? `Sized as ${e.usage}% of a window, with no points`
                : 'Not estimated yet'
        }
      >
        {yours ? 'Waits for your estimate' : '–'}
      </span>
      {onRequest && (
        <Button
          size="sm"
          variant="secondary"
          loading={busy}
          disabled={waitingForPage}
          onClick={async (ev) => {
            ev.stopPropagation()
            setBusy(true)
            try {
              if (await onRequest()) setSent(lastAsk)
            } finally {
              setBusy(false)
            }
          }}
        >
          {failed ? 'Ask again' : 'Estimate'}
        </Button>
      )}
    </span>
  )
}

const LEVELS = ['1', '2', '3', '4', '5']

/** A number typed into a field, or null when it is empty or not within [min, max]. */
function within(raw: string, min: number, max: number): number | null | 'bad' {
  if (!raw.trim()) return null
  const n = Number(raw)
  return Number.isFinite(n) && n >= min && n <= max ? n : 'bad'
}

/** The owner's estimate: complexity and effort, the forecast, and a note. Saves as one more
 *  estimate; the points follow from the two measures. Fields are checked against what the
 *  orchestrator takes before anything is sent. */
export function EstimateEditor({
  current,
  onSave,
  footer,
}: {
  current: EstimateData | null | undefined
  onSave: (body: Record<string, unknown>) => Promise<boolean>
  footer?: ReactNode
}) {
  const [c, setC] = useState(String(current?.complexity ?? ''))
  const [e, setE] = useState(String(current?.effort ?? ''))
  const [tokens, setTokens] = useState(current?.tokens != null ? String(Math.round(current.tokens / 1000)) : '')
  const [minutes, setMinutes] = useState(current?.minutes != null ? String(current.minutes) : '')
  const [usage, setUsage] = useState('')
  const [note, setNote] = useState('')
  const [busy, setBusy] = useState(false)
  // A newer estimate (another hand, a reload) shows as it is.
  useEffect(() => {
    setC(String(current?.complexity ?? ''))
    setE(String(current?.effort ?? ''))
    setTokens(current?.tokens != null ? String(Math.round(current.tokens / 1000)) : '')
    setMinutes(current?.minutes != null ? String(current.minutes) : '')
  }, [current?.id, current?.complexity, current?.effort, current?.tokens, current?.minutes])
  // The orchestrator's ranges (`NewEstimate::check`): tokens 1000 to 50 million (typed in
  // thousands), minutes 1 to 10000, a window share 5 to 1000.
  const t = within(tokens, 1, 50_000)
  const m = within(minutes, 1, 10_000)
  const u = within(usage, 5, 1000)
  const bad = t === 'bad' || m === 'bad' || u === 'bad'
  const ready = !!c && !!e && !bad
  const save = async () => {
    if (!ready) return
    setBusy(true)
    const body: Record<string, unknown> = { complexity: Number(c), effort: Number(e) }
    if (typeof t === 'number') body.tokens = Math.round(t * 1000)
    if (typeof m === 'number') body.minutes = Math.max(1, Math.round(m))
    if (typeof u === 'number') body.usage = Math.round(u)
    if (note.trim()) body.note = note.trim()
    try {
      if (await onSave(body)) {
        setNote('')
        setUsage('')
      }
    } finally {
      setBusy(false)
    }
  }
  return (
    <div className="fx-est">
      <style href="fx-estimate" precedence="default">
        {css}
      </style>
      <div className="fx-est__row">
        <span className="fx-est__label">Complexity{c ? ` · ${COMPLEXITY[Number(c)]}` : ''}</span>
        <SegmentedControl<string> size="sm" aria-label="Complexity" value={c} onChange={setC} options={LEVELS.map((v) => ({ value: v, label: v }))} />
      </div>
      <div className="fx-est__row">
        <span className="fx-est__label">Effort{e ? ` · ${EFFORT[Number(e)]}` : ''}</span>
        <SegmentedControl<string> size="sm" aria-label="Effort" value={e} onChange={setE} options={LEVELS.map((v) => ({ value: v, label: v }))} />
      </div>
      <div className="fx-est__fields">
        <label className="fx-est__field" data-bad={t === 'bad' || undefined}>
          <span className="fx-est__label">Tokens (thousands)</span>
          <input type="number" min={1} max={50000} step={50} value={tokens} onChange={(ev) => setTokens(ev.target.value)} />
        </label>
        <label className="fx-est__field" data-bad={m === 'bad' || undefined}>
          <span className="fx-est__label">Agent minutes</span>
          <input type="number" min={1} max={10000} step={15} value={minutes} onChange={(ev) => setMinutes(ev.target.value)} />
        </label>
        <label
          className="fx-est__field"
          data-bad={u === 'bad' || undefined}
          title="The share of a five-hour window the plan gives it, 5 to 1000; left empty, it follows the minutes or the effort"
        >
          <span className="fx-est__label">Window %</span>
          <input
            type="number"
            min={5}
            max={1000}
            step={5}
            placeholder={current ? String(current.usage) : 'auto'}
            value={usage}
            onChange={(ev) => setUsage(ev.target.value)}
          />
        </label>
      </div>
      <input className="fx-est__note" placeholder="Why (optional)" value={note} maxLength={500} onChange={(ev) => setNote(ev.target.value)} />
      <div className="fx-est__foot">
        <Button size="sm" variant="primary" disabled={!ready} loading={busy} onClick={() => void save()}>
          {bad ? 'Check the numbers' : c && e ? `Save · ${points(Number(c), Number(e))} points` : 'Pick complexity and effort'}
        </Button>
        {footer}
      </div>
    </div>
  )
}

const css = /* css */ `
.fx-est { display: flex; flex-direction: column; gap: 10px; min-width: 0; font-size: 12.5px; }
.fx-est__row { display: flex; flex-direction: column; gap: 4px; }
.fx-est__label { font-size: 12px; color: var(--aui-muted, #737373); }
.fx-est__fields { display: flex; flex-wrap: wrap; gap: 8px; }
.fx-est__field { display: flex; flex-direction: column; gap: 4px; }
.fx-est input { box-sizing: border-box; height: 28px; padding: 0 8px; border: 0; border-radius: 8px; box-shadow: inset 0 0 0 1px var(--aui-border-strong, #d4d4d8); background: var(--aui-surface, #ffffff); color: var(--aui-ink, #171717); font: inherit; font-size: 12.5px; font-variant-numeric: tabular-nums; }
.fx-est__field input { width: 104px; }
.fx-est__field[data-bad] input { box-shadow: inset 0 0 0 1.5px var(--aui-danger, #c4320a); }
.fx-est input:focus-visible { outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7)); outline-offset: 1px; }
.fx-est__note { width: 100%; }
.fx-est__foot { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.fx-est__badge { margin: 0; padding: 0; border: 0; background: none; font: inherit; color: var(--aui-ink, #171717); font-weight: 600; font-variant-numeric: tabular-nums; cursor: help; text-decoration: underline dotted; text-underline-offset: 3px; text-decoration-color: var(--aui-border-strong, #d4d4d8); }
.fx-est__badge:focus-visible { outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7)); outline-offset: 2px; border-radius: 4px; }
.fx-est__status { display: inline-flex; align-items: center; gap: 6px; min-width: 0; font-size: 12.5px; font-variant-numeric: tabular-nums; white-space: nowrap; }
.fx-est__status[data-state='busy'] { color: var(--aui-muted, #737373); }
.fx-est__elapsed { font-variant-numeric: tabular-nums; }
.fx-est__dash { color: var(--aui-placeholder, #b5b5b5); }
.fx-est__dash[data-yours] { color: var(--aui-muted, #737373); }
.fx-est__card { display: flex; flex-direction: column; gap: 2px; font-size: 12.5px; line-height: 18px; color: var(--aui-muted, #737373); overflow-wrap: anywhere; }
.fx-est__card > p { margin: 0; }
.fx-est__card > p[data-first] { color: var(--aui-ink, #171717); font-weight: 600; }
.fx-est__card > p[data-ticket] { font-family: var(--aui-font-mono, ui-monospace, monospace); font-size: 11.5px; }
.fx-est__card > p[data-more] { margin-top: 6px; padding-top: 6px; border-top: 1px solid var(--aui-border, #e5e5e5); color: var(--aui-ink, #171717); }
`

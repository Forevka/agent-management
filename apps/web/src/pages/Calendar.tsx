import { useEffect, useMemo, useRef, useState } from 'react'
import { Link, useSearchParams } from 'react-router-dom'
import { Calendar as CalendarView, type CalendarEvent, type CalendarTone, type CalendarView as View } from '@/components/ui/calendar'
import { FilterButton } from '@/components/ui/app-shell'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dialog } from '@/components/ui/dialog'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { TagInput } from '@/components/ui/tag-input'
import { TextArea } from '@/components/ui/text-area'
import { TextField } from '@/components/ui/text-field'
import { Page, PageHeader, Row, Stack, Text } from '@/components/fx/layout'
import { Note } from '@/components/fx/note'
import { Sheet } from '@/components/fx/sheet'
import { ExternalIcon } from '@/components/fx/icons'
import * as api from '../api'
import type { CalendarEventInfo, CalendarInfo, CalendarPage } from '../api'
import { ActionButton, ErrorNote, Loaded, When, useApi } from '../ui'

/*
 * The owner's Google Calendar, from the fleet's copy (`calendar.rs`): affectUI's Calendar (Pro) for
 * the day, week, month and year, a row of the whole-day events above the day and week views (the
 * component draws meetings, which all have a time), and a sheet with an event's details, its
 * invitation answer and the edit form.
 *
 * A change goes to Google first: the page sends the version of the event it showed, and an event
 * someone changed meanwhile is refused and shown as it is now. Whether guests are emailed is asked
 * every time an event has any. Everything an invitation says was written by someone else: shown as
 * text, links only https (the server keeps no other).
 *
 * The view, the day and the open event are in the URL (`?view=month&date=2026-12-01&cal=…&event=…`).
 */

const PATH = '/api/calendar'
const VIEWS: View[] = ['day', 'week', 'month', 'year']

// ---------------------------------------------------------------- days as numbers

const DAY = 86_400_000
const dayNum = (s: string) => Math.round(Date.UTC(+s.slice(0, 4), +s.slice(5, 7) - 1, +s.slice(8, 10)) / DAY)
const isoDay = (n: number) => new Date(n * DAY).toISOString().slice(0, 10)
const monday = (n: number) => n - ((((n + 3) % 7) + 7) % 7)
const monthStart = (n: number) => {
  const d = new Date(n * DAY)
  return Math.round(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1) / DAY)
}
const nextMonth = (n: number) => {
  const d = new Date(n * DAY)
  return Math.round(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 1) / DAY)
}
/** A real day `YYYY-MM-DD`: the 30th of February is not one (the component would show today). */
const isDay = (s: string | null): s is string => !!s && /^\d{4}-\d{2}-\d{2}$/.test(s) && isoDay(dayNum(s)) === s
const fmtDay = (n: number, o: Intl.DateTimeFormatOptions) =>
  new Date(n * DAY).toLocaleDateString('en-GB', { ...o, timeZone: 'UTC' })

/** The days the page asks for: the month around the day shown, with the weeks its grid spills
 *  into (so moving a week within it asks again for nothing), or the whole year. */
function rangeOf(view: View, date: string): [string, string] {
  const n = dayNum(date)
  if (view === 'year') {
    const y = date.slice(0, 4)
    return [`${y}-01-01`, `${y}-12-31`]
  }
  return [isoDay(monday(monthStart(n)) - 7), isoDay(nextMonth(n) + 13)]
}

/** The days a day or week view shows. */
function shownDays(view: View, date: string): number[] {
  const n = dayNum(date)
  if (view === 'day') return [n]
  if (view === 'week') return Array.from({ length: 7 }, (_, i) => monday(n) + i)
  return []
}

// ---------------------------------------------------------------- colours

/** A calendar's colour as one of the component's six tones, by its hue. */
function toneOf(hex: string | null | undefined): CalendarTone {
  const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex ?? '')
  if (!m) return 'blue'
  const [r, g, b] = [m[1], m[2], m[3]].map((x) => parseInt(x, 16) / 255)
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const d = max - min
  if (d < 0.12) return 'gray'
  let h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4
  h = (h * 60 + 360) % 360
  if (h < 18 || h >= 330) return 'red'
  if (h < 65) return 'orange'
  if (h < 190) return 'teal'
  if (h < 255) return 'blue'
  return 'violet'
}

const browserToday = () => {
  const n = new Date()
  return `${n.getFullYear()}-${String(n.getMonth() + 1).padStart(2, '0')}-${String(n.getDate()).padStart(2, '0')}`
}

const keyOf = (e: { calendar: string; id: string }) => `${e.calendar}\u0001${e.id}`

/** The events as the component draws them: a timed event that runs over midnight as a piece per
 *  day, a whole-day one (month and year views only) as a row per day marked all day. Declined
 *  ones are gray. Each piece's id leads back to its event. */
function pieces(events: CalendarEventInfo[], calendars: Map<string, CalendarInfo>, view: View) {
  const out: CalendarEvent[] = []
  const back = new Map<string, CalendarEventInfo>()
  for (const e of events) {
    const key = keyOf(e)
    const tone: CalendarTone = e.my_response === 'declined' ? 'gray' : toneOf(calendars.get(e.calendar)?.color)
    const base = {
      title: e.title || '(No title)',
      tone,
      people: e.attendees.map((a) => ({ name: a.name || a.email })),
      link: e.meet_link ? { label: 'Join meeting', href: e.meet_link } : undefined,
    }
    if (e.all_day) {
      if (view !== 'month' && view !== 'year') continue
      const a = dayNum(e.start)
      const b = Math.min(dayNum(e.end), a + 62)
      for (let d = a; d <= b; d++) {
        const id = `${key}~${d}`
        back.set(id, e)
        out.push({ ...base, id, start: `${isoDay(d)}T00:00`, end: `${isoDay(d)}T00:15`, allDay: true })
      }
      continue
    }
    const sd = dayNum(e.start)
    const ed = dayNum(e.end)
    const endsAtMidnight = e.end.endsWith('T00:00')
    if (sd === ed || (ed === sd + 1 && endsAtMidnight)) {
      back.set(key, e)
      out.push({ ...base, id: key, start: e.start, end: e.end })
      continue
    }
    for (let d = sd; d <= Math.min(ed, sd + 62); d++) {
      if (d === ed && endsAtMidnight) break
      const id = `${key}~${d}`
      back.set(id, e)
      out.push({
        ...base,
        id,
        start: d === sd ? e.start : `${isoDay(d)}T00:00`,
        end: d === ed ? e.end : `${isoDay(d + 1)}T00:00`,
      })
    }
  }
  return { out, back }
}

/** The hours the grid shows: 8 to 19, widened to every timed event of the days on screen. */
function hoursOf(list: CalendarEvent[], days: number[]): [number, number] {
  let h0 = 8
  let h1 = 19
  const set = new Set(days)
  for (const p of list) {
    if (!set.has(dayNum(p.start))) continue
    const a = +p.start.slice(11, 13)
    const sameDay = dayNum(p.end) === dayNum(p.start)
    const b = sameDay ? Math.ceil(+p.end.slice(11, 13) + +p.end.slice(14, 16) / 60) : 24
    h0 = Math.min(h0, a)
    h1 = Math.max(h1, b)
  }
  return [Math.max(0, h0), Math.min(24, h1)]
}

const ANSWERS: Record<string, { label: string; tone: 'neutral' | 'success' | 'warning' | 'danger' }> = {
  accepted: { label: 'Going', tone: 'success' },
  tentative: { label: 'Maybe', tone: 'warning' },
  declined: { label: 'Declined', tone: 'danger' },
  needsAction: { label: 'Not answered', tone: 'neutral' },
}

/** "Thu 18 Dec · 09:00 – 09:15", "24 – 26 Dec · all day". */
function whenOf(e: CalendarEventInfo): string {
  const a = dayNum(e.start)
  const b = dayNum(e.end)
  const date = (n: number) => fmtDay(n, { weekday: 'short', day: 'numeric', month: 'short' })
  if (e.all_day) return a === b ? `${date(a)} · all day` : `${date(a)} – ${date(b)} · all day`
  const t = (s: string) => s.slice(11, 16)
  return a === b ? `${date(a)} · ${t(e.start)} – ${t(e.end)}` : `${date(a)} ${t(e.start)} – ${date(b)} ${t(e.end)}`
}

// ---------------------------------------------------------------- the page

export default function Calendar() {
  const [params, setParams] = useSearchParams()
  const viewParam = params.get('view') as View | null
  const view: View = viewParam && VIEWS.includes(viewParam) ? viewParam : 'week'
  const dateParam = params.get('date')
  // Until the server says what today is in the fleet's zone, the browser's own today.
  const [today, setToday] = useState(() => isoDay(Math.round(Date.UTC(new Date().getFullYear(), new Date().getMonth(), new Date().getDate()) / DAY)))
  const date = isDay(dateParam) ? dateParam : today
  const [from, to] = rangeOf(view, date)
  const state = useApi<CalendarPage>(`${PATH}?from=${from}&to=${to}`, 60_000, { keepPrevious: true })
  const d = state.data
  useEffect(() => {
    if (d?.today) setToday(d.today)
  }, [d?.today])
  // While a read from Google runs, look again soon: the page updates when it is done.
  useEffect(() => {
    if (!d?.syncing) return
    const t = setTimeout(() => void state.reload(), 3000)
    return () => clearTimeout(t)
  }, [d, state])

  // One click can change several things (the month view's day: the view, then the date), each
  // through its own call: they are gathered and written to the URL once, from the URL as it is
  // then, so no change is lost to another made from the same render.
  const pending = useRef<Record<string, string | null> | null>(null)
  const set = (changes: Record<string, string | null>) => {
    const first = pending.current === null
    pending.current = { ...(pending.current ?? {}), ...changes }
    if (!first) return
    queueMicrotask(() => {
      const all = pending.current ?? {}
      pending.current = null
      const next = new URLSearchParams(window.location.search)
      for (const [k, v] of Object.entries(all)) {
        if (v) next.set(k, v)
        else next.delete(k)
      }
      setParams(next, { replace: true })
    })
  }
  const [editing, setEditing] = useState<{ event: CalendarEventInfo | null } | null>(null)

  const open = params.get('event')
  const openCal = params.get('cal')
  const selected = d?.events.find((e) => e.id === open && e.calendar === openCal) ?? null
  const writable = (d?.calendars ?? []).filter((c) => c.chosen && c.writable)

  return (
    <Page>
      <style href="fx-calendar" precedence="default">
        {css}
      </style>
      <PageHeader
        title="Calendar"
        description="Your Google Calendar. The fleet keeps a copy, read every few minutes; what you add or change here is written to Google first."
        action={
          d?.configured ? (
            <Row gap="2">
              <ActionButton op="refresh" path={PATH} onDone={() => void state.reload()}>
                Read now
              </ActionButton>
              <Button size="sm" disabled={writable.length === 0} onClick={() => setEditing({ event: null })}>
                New event
              </Button>
            </Row>
          ) : undefined
        }
      />
      <Loaded state={state}>
        {(data) =>
          !data.configured ? (
            <Note tone="info" title="Connect Google Calendar">
              Set the calendar's Google credential on the <Link to="/integrations?category=Calendar" className="fx-link">Integrations</Link> page:
              an OAuth client and a refresh token with the <Text mono>calendar.events</Text> and{' '}
              <Text mono>calendar.calendarlist.readonly</Text> scopes (or <Text mono>calendar</Text>). This page fills in
              once the first read is done.
            </Note>
          ) : (
            <Body
              d={data}
              view={view}
              date={date}
              reload={() => void state.reload()}
              onView={(v) => set({ view: v === 'week' ? null : v })}
              onDate={(x) => set({ date: x === data.today ? null : x })}
              onOpen={(e) => set({ cal: e?.calendar ?? null, event: e?.id ?? null })}
            />
          )
        }
      </Loaded>
      {selected && !editing && (
        <EventSheet
          e={selected}
          calendar={d?.calendars.find((c) => c.id === selected.calendar)}
          onClose={() => set({ cal: null, event: null })}
          onEdit={() => setEditing({ event: selected })}
          reload={() => void state.reload()}
        />
      )}
      {editing && d && (
        <Editor
          event={editing.event}
          calendars={writable}
          day={date}
          today={d.today}
          hour={d.hour}
          onClose={() => setEditing(null)}
          onSaved={(calendar, id) => {
            setEditing(null)
            if (id) set({ cal: calendar, event: id })
            void state.reload()
          }}
          onStale={() => void state.reload()}
        />
      )}
    </Page>
  )
}

function Body({
  d,
  view,
  date,
  reload,
  onView,
  onDate,
  onOpen,
}: {
  d: CalendarPage
  view: View
  date: string
  reload: () => void
  onView: (v: View) => void
  onDate: (d: string) => void
  onOpen: (e: CalendarEventInfo | null) => void
}) {
  const calendars = useMemo(() => new Map(d.calendars.map((c) => [c.id, c])), [d.calendars])
  const { out, back } = useMemo(() => pieces(d.events, calendars, view), [d.events, calendars, view])
  const days = shownDays(view, date)
  const [h0, h1] = hoursOf(out, days)
  const allDay = days.length
    ? d.events.filter((e) => e.all_day && dayNum(e.start) <= days[days.length - 1] && dayNum(e.end) >= days[0])
    : []
  const [choosing, setChoosing] = useState<string | null>(null)
  const choose = async (next: string[]) => {
    const changed = d.calendars.filter((c) => c.chosen !== next.includes(c.id))
    setChoosing(null)
    try {
      for (const c of changed) await api.act(PATH, 'choose', { calendar: c.id, chosen: !c.chosen })
    } catch (e) {
      setChoosing(e instanceof Error ? e.message : String(e))
    }
    reload()
  }
  return (
    <Stack gap="3">
      <Row gap="2" justify="between">
        <SyncLine d={d} />
        <FilterButton
          label="Calendars"
          groups={[
            {
              id: 'cal',
              label: 'Calendars',
              options: d.calendars.map((c) => ({ id: c.id, label: c.name, color: c.color ?? undefined })),
            },
          ]}
          value={{ cal: d.calendars.filter((c) => c.chosen).map((c) => c.id) }}
          onChange={(v) => void choose(v.cal ?? [])}
        />
      </Row>
      {choosing && <ErrorNote>{choosing}</ErrorNote>}
      {allDay.length > 0 && (
        <AllDay
          days={days}
          events={allDay}
          calendars={calendars}
          onOpen={onOpen}
        />
      )}
      <div className="fx-cal-view">
        <CalendarView
          events={out}
          view={view}
          onViewChange={onView}
          date={date}
          onDateChange={onDate}
          // The component takes a `today` that is not the browser's own for a demonstration, and
          // draws its now line at a fixed hour: it gets the fleet's today only when they agree.
          today={d.today === browserToday() ? d.today : undefined}
          startHour={h0}
          endHour={h1}
          onEventClick={(p) => onOpen(back.get(p.id) ?? null)}
        />
      </div>
      <Text size="1" tone="muted">
        Times are in {d.timezone}.
      </Text>
    </Stack>
  )
}

function SyncLine({ d }: { d: CalendarPage }) {
  const failing = d.calendars.filter((c) => c.chosen && c.error)
  return (
    <Stack gap="1">
      <Row gap="2">
        <Badge tone={d.sync.error ? 'danger' : 'success'} dot>
          {d.account ?? 'Google Calendar'}
        </Badge>
        <Text size="1" tone="muted">
          {d.syncing ? 'reading now…' : <>read <When at={d.sync.at} /></>}
        </Text>
      </Row>
      {d.sync.error && (
        <Text size="1" tone="danger" breakAll>
          {d.sync.error}
        </Text>
      )}
      {!d.sync.error &&
        failing.map((c) => (
          <Text key={c.id} size="1" tone="danger" breakAll>
            {c.name}: {c.error}
          </Text>
        ))}
    </Stack>
  )
}

/** The whole-day events of the days on screen, in columns under the grid's own. */
function AllDay({
  days,
  events,
  calendars,
  onOpen,
}: {
  days: number[]
  events: CalendarEventInfo[]
  calendars: Map<string, CalendarInfo>
  onOpen: (e: CalendarEventInfo) => void
}) {
  return (
    <div className="fx-cal-allday" style={{ '--fx-cal-days': days.length } as React.CSSProperties}>
      <span className="fx-cal-allday__label">All day</span>
      {days.map((n) => (
        <div key={n} className="fx-cal-allday__day" aria-label={fmtDay(n, { weekday: 'long', day: 'numeric', month: 'long' })}>
          {events
            .filter((e) => dayNum(e.start) <= n && dayNum(e.end) >= n)
            .map((e) => (
              <button
                key={keyOf(e)}
                type="button"
                className="fx-cal-chip"
                data-tone={e.my_response === 'declined' ? 'gray' : toneOf(calendars.get(e.calendar)?.color)}
                onClick={() => onOpen(e)}
                title={e.title}
              >
                <bdi>{e.title || '(No title)'}</bdi>
              </button>
            ))}
        </div>
      ))}
    </div>
  )
}

// ---------------------------------------------------------------- questions before a change

type Choice = { label: string; value: string; variant?: 'primary' | 'secondary' | 'destructive' }
type Ask = { title: string; description: string; choices: Choice[]; then: (value: string) => void }

function AskDialog({ ask, onClose }: { ask: Ask | null; onClose: () => void }) {
  return (
    <Dialog
      open={!!ask}
      onOpenChange={(o) => !o && onClose()}
      title={ask?.title ?? ''}
      description={ask?.description}
      size="sm"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          {ask?.choices.map((c) => (
            <Button
              key={c.value}
              variant={c.variant ?? 'secondary'}
              onClick={() => {
                onClose()
                ask.then(c.value)
              }}
            >
              {c.label}
            </Button>
          ))}
        </>
      }
    />
  )
}

/** Asks whether the other guests are emailed, when there are any; `run` gets the answer. */
function notifyAsk(guests: number, what: string, run: (notify: boolean) => void): Ask | null {
  if (guests === 0) {
    run(false)
    return null
  }
  return {
    title: 'Email the guests?',
    description: `${what} The event has ${guests} other guest${guests === 1 ? '' : 's'}.`,
    choices: [
      { label: "Don't send", value: 'no' },
      { label: 'Send', value: 'yes', variant: 'primary' },
    ],
    then: (v) => run(v === 'yes'),
  }
}

// ---------------------------------------------------------------- an event

function EventSheet({
  e,
  calendar,
  onClose,
  onEdit,
  reload,
}: {
  e: CalendarEventInfo
  calendar: CalendarInfo | undefined
  onClose: () => void
  onEdit: () => void
  reload: () => void
}) {
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [ask, setAsk] = useState<Ask | null>(null)
  const others = e.attendees.filter((a) => !a.self)
  const run = async (key: string, op: string, body: Record<string, unknown>, after?: () => void) => {
    setBusy(key)
    setError(null)
    try {
      await api.act(PATH, op, { calendar: e.calendar, event: e.id, ...body })
      after?.()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(null)
      reload()
    }
  }
  const answer = (response: string) => {
    const organizer = e.attendees.find((a) => a.organizer && !a.self)
    if (!organizer) return void run(response, 'rsvp', { response, notify: false })
    setAsk({
      title: 'Tell the organizer?',
      description: `Send your answer to ${organizer.name || organizer.email} by email, or only change it in your calendar.`,
      choices: [
        { label: 'Only in my calendar', value: 'no' },
        { label: 'Send', value: 'yes', variant: 'primary' },
      ],
      then: (v) => void run(response, 'rsvp', { response, notify: v === 'yes' }),
    })
  }
  const remove = () => {
    const go = (scope: string) =>
      setAsk(
        notifyAsk(others.length, 'Tell them it is cancelled, or only take it off your calendar.', (notify) =>
          void run('delete', 'delete', { etag: e.etag, scope, notify }, onClose),
        ),
      )
    if (e.series) {
      setAsk({
        title: 'Delete a recurring event',
        description: 'Delete only this occurrence, or every event of the series?',
        choices: [
          { label: 'Whole series', value: 'series', variant: 'destructive' },
          { label: 'This event', value: 'this', variant: 'destructive' },
        ],
        then: go,
      })
    } else {
      setAsk({
        title: 'Delete this event?',
        description: 'It is deleted from Google Calendar.',
        choices: [{ label: 'Delete', value: 'this', variant: 'destructive' }],
        then: go,
      })
    }
  }
  return (
    <Sheet
      label="Event details"
      title={<bdi>{e.title || '(No title)'}</bdi>}
      meta={calendar?.name}
      onClose={onClose}
      footer={
        calendar?.writable ? (
          <>
            {/* Someone else's invitation: Google lets its guests change almost nothing. */}
            {e.organizer_self && (
              <Button size="sm" variant="secondary" onClick={onEdit}>
                Edit
              </Button>
            )}
            <Button size="sm" variant="ghost" loading={busy === 'delete'} onClick={remove}>
              Delete
            </Button>
          </>
        ) : undefined
      }
    >
      <Stack gap="4">
        <Stack gap="1">
          <Row gap="2">
            <span className="fx-cal-dot" data-tone={toneOf(calendar?.color)} aria-hidden="true" />
            <Text size="2" weight="medium">
              {whenOf(e)}
            </Text>
          </Row>
          {e.series && (
            <Text size="1" tone="muted">
              Part of a recurring series
            </Text>
          )}
          {e.location && (
            <Text size="2" breakAll>
              {e.location}
            </Text>
          )}
        </Stack>
        {(e.meet_link || e.html_link) && (
          <Row gap="2">
            {e.meet_link && (
              <a className="fx-cal-linkbtn" data-primary="" href={e.meet_link} target="_blank" rel="noopener noreferrer">
                Join meeting
              </a>
            )}
            {e.html_link && (
              <a className="fx-cal-linkbtn" href={e.html_link} target="_blank" rel="noopener noreferrer">
                Open in Google Calendar <ExternalIcon />
              </a>
            )}
          </Row>
        )}
        {e.my_response && (
          <Stack gap="2">
            <Text size="1" tone="muted">
              Your answer: {ANSWERS[e.my_response]?.label ?? e.my_response}
            </Text>
            <Row gap="2">
              {(['accepted', 'tentative', 'declined'] as const).map((r) => (
                <Button
                  key={r}
                  size="sm"
                  variant={e.my_response === r ? 'primary' : 'secondary'}
                  loading={busy === r}
                  disabled={!!busy}
                  onClick={() => answer(r)}
                >
                  {r === 'accepted' ? 'Yes' : r === 'tentative' ? 'Maybe' : 'No'}
                </Button>
              ))}
            </Row>
          </Stack>
        )}
        {e.description && <div className="fx-cal-notes">{e.description}</div>}
        {e.attendees.length > 0 && (
          <Stack gap="2">
            <Text size="1" tone="muted">
              {e.attendees.length} guest{e.attendees.length === 1 ? '' : 's'}
            </Text>
            <ul className="fx-cal-guests">
              {e.attendees.map((a) => (
                <li key={a.email}>
                  <Text size="2" breakAll>
                    {a.name || a.email}
                    {a.self ? ' (you)' : ''}
                    {a.organizer ? ' · organizer' : ''}
                  </Text>
                  <Badge tone={ANSWERS[a.response]?.tone ?? 'neutral'}>{ANSWERS[a.response]?.label ?? a.response}</Badge>
                </li>
              ))}
            </ul>
          </Stack>
        )}
        {error && <ErrorNote>{error}</ErrorNote>}
      </Stack>
      <AskDialog ask={ask} onClose={() => setAsk(null)} />
    </Sheet>
  )
}

// ---------------------------------------------------------------- the form

const pad = (n: number) => String(n).padStart(2, '0')

/** What a new event starts as on `day`: the next whole hour today, else 09:00, an hour long, in
 *  the fleet's zone (`today` and `hour` are the server's). */
function freshTimes(day: string, today: string, hour: number) {
  const h = day === today ? Math.min(22, hour + 1) : 9
  return { date: day, start: `${pad(h)}:00`, endDate: day, end: `${pad(h + 1)}:00` }
}

function Editor({
  event,
  calendars,
  day,
  today,
  hour,
  onClose,
  onSaved,
  onStale,
}: {
  event: CalendarEventInfo | null
  calendars: CalendarInfo[]
  day: string
  today: string
  hour: number
  onClose: () => void
  onSaved: (calendar: string, id: string | null) => void
  onStale: () => void
}) {
  const fresh = freshTimes(day, today, hour)
  const [calendar, setCalendar] = useState(event?.calendar ?? calendars[0]?.id ?? '')
  const [title, setTitle] = useState(event?.title ?? '')
  const [allDay, setAllDay] = useState(event?.all_day ?? false)
  const [startDate, setStartDate] = useState(event ? event.start.slice(0, 10) : fresh.date)
  const [startTime, setStartTime] = useState(event && !event.all_day ? event.start.slice(11, 16) : fresh.start)
  const [endDate, setEndDate] = useState(event ? event.end.slice(0, 10) : fresh.endDate)
  const [endTime, setEndTime] = useState(event && !event.all_day ? event.end.slice(11, 16) : fresh.end)
  const [location, setLocation] = useState(event?.location ?? '')
  const [notes, setNotes] = useState(event?.description ?? '')
  const startGuests = (event?.attendees ?? []).filter((a) => !a.self).map((a) => a.email)
  const [guests, setGuests] = useState<string[]>(startGuests)
  const [scope, setScope] = useState<'this' | 'series'>('this')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [ask, setAsk] = useState<Ask | null>(null)
  const series = scope === 'series'

  const start = allDay ? startDate : `${startDate}T${startTime}`
  const end = allDay ? endDate : `${endDate}T${endTime}`
  const timesChanged = !event || start !== event.start || end !== event.end || allDay !== event.all_day
  const guestsChanged = guests.join(',') !== startGuests.join(',')

  // Only what the owner changed is sent: the notes the page shows are a text copy of Google's,
  // which may hold formatting and links that sending the copy back would lose.
  const changed = {
    title: !event || title.trim() !== event.title,
    location: !event || location.trim() !== (event.location ?? ''),
    description: !event || notes.trim() !== (event.description ?? ''),
  }
  const save = (notify: boolean) => {
    const body: Record<string, unknown> = { calendar, notify }
    if (changed.title) body.title = title.trim()
    if (changed.location) body.location = location.trim()
    if (changed.description) body.description = notes.trim()
    if (!series && timesChanged) Object.assign(body, { start, end })
    if (!series && (guestsChanged || !event)) body.guests = guests
    if (event) Object.assign(body, { event: event.id, etag: event.etag, scope })
    setSaving(true)
    setError(null)
    api
      .act<{ id?: string | null }>(PATH, event ? 'update' : 'create', body)
      .then((r) => onSaved(calendar, r.id ?? event?.id ?? null))
      .catch((err) => {
        const message = err instanceof Error ? err.message : String(err)
        setError(message)
        if (message.includes('since you opened it')) onStale()
      })
      .finally(() => setSaving(false))
  }

  const submit = () => {
    if (!title.trim()) return setError('The event needs a title.')
    const nothing =
      event && !changed.title && !changed.location && !changed.description && (series || (!timesChanged && !guestsChanged))
    if (nothing) return onClose()
    if (!allDay && end <= start) return setError('The event ends before it starts.')
    if (allDay && endDate < startDate) return setError('The event ends before it starts.')
    const others = new Set([...guests, ...startGuests]).size
    setAsk(notifyAsk(others, event ? 'Tell them about the change, or only change it in your calendar.' : 'Send them the invitation.', save))
  }

  return (
    <Sheet
      label={event ? 'Edit event' : 'New event'}
      title={event ? 'Edit event' : 'New event'}
      onClose={onClose}
      footer={
        <>
          <Button size="sm" loading={saving} onClick={submit}>
            {event ? 'Save' : 'Add to calendar'}
          </Button>
          <Button size="sm" variant="ghost" onClick={onClose}>
            Cancel
          </Button>
        </>
      }
    >
      <form
        onSubmit={(ev) => {
          ev.preventDefault()
          submit()
        }}
      >
        <Stack gap="3">
          {event?.series && (
            <SegmentedControl
              size="sm"
              value={scope}
              onChange={(v) => setScope(v)}
              options={[
                { value: 'this', label: 'This event' },
                { value: 'series', label: 'Whole series' },
              ]}
            />
          )}
          {series && (
            <Text size="1" tone="muted">
              The series' title, place and notes change here; its times and guests change one occurrence at a time, or in
              Google Calendar.
            </Text>
          )}
          {!event && calendars.length > 1 && (
            <Select
              label="Calendar"
              size="sm"
              value={calendar}
              onChange={(v) => setCalendar(v)}
              options={calendars.map((c) => ({ value: c.id, label: c.name }))}
            />
          )}
          <TextField label="Title" size="sm" value={title} onChange={(ev) => setTitle(ev.currentTarget.value)} required autoFocus />
          {!series && (
            <>
              <Switch label="All day" checked={allDay} onChange={(ev) => setAllDay(ev.currentTarget.checked)} />
              <Row gap="2" align="end" wrap={false}>
                <TextField
                  label="Starts"
                  size="sm"
                  type="date"
                  value={startDate}
                  onChange={(ev) => {
                    const v = ev.currentTarget.value
                    // Moving the start moves the end with it, keeping the length.
                    if (v && startDate && endDate) setEndDate(isoDay(dayNum(endDate) + dayNum(v) - dayNum(startDate)))
                    setStartDate(v)
                  }}
                />
                {!allDay && (
                  <TextField aria-label="Start time" size="sm" type="time" value={startTime} onChange={(ev) => setStartTime(ev.currentTarget.value)} />
                )}
              </Row>
              <Row gap="2" align="end" wrap={false}>
                <TextField label="Ends" size="sm" type="date" value={endDate} onChange={(ev) => setEndDate(ev.currentTarget.value)} />
                {!allDay && (
                  <TextField aria-label="End time" size="sm" type="time" value={endTime} onChange={(ev) => setEndTime(ev.currentTarget.value)} />
                )}
              </Row>
            </>
          )}
          <TextField label="Place" size="sm" optional value={location} onChange={(ev) => setLocation(ev.currentTarget.value)} />
          <TextArea
            label="Notes"
            optional
            value={notes}
            minRows={3}
            onChange={(ev) => setNotes(ev.currentTarget.value)}
            hint={
              event?.description_lossy
                ? 'Shown as plain text. Leave them as they are and their formatting and links stay in Google; a change here replaces them with this text.'
                : undefined
            }
          />
          {!series && (
            <TagInput
              label="Guests"
              hint="Their email addresses. Enter or comma adds one."
              value={guests}
              onChange={setGuests}
              normalize={(g) => g.trim().toLowerCase()}
              max={100}
            />
          )}
          {error && <ErrorNote>{error}</ErrorNote>}
        </Stack>
      </form>
      <AskDialog ask={ask} onClose={() => setAsk(null)} />
    </Sheet>
  )
}

const css = /* css */ `
.fx-cal-view { --ui-cal-height: max(480px, calc(100dvh - 330px)); --ui-cal-month-height: max(520px, calc(100dvh - 300px)); }
.fx-cal-allday {
  display: grid;
  grid-template-columns: 80px repeat(var(--fx-cal-days), minmax(0, 1fr));
  align-items: start;
  gap: 0;
  padding: 6px 5px;
  border-radius: var(--aui-radius-lg, 16px);
  background: var(--aui-subtle, #f0f0f0);
  font-size: 12px;
  line-height: 16px;
}
.fx-cal-allday__label { padding: 4px 0 0 11px; color: var(--aui-muted, #737373); }
.fx-cal-allday__day { display: flex; flex-direction: column; gap: 3px; min-width: 0; padding: 0 3px; }
.fx-cal-chip {
  display: block;
  min-width: 0;
  margin: 0;
  padding: 3px 8px;
  overflow: hidden;
  border: 0;
  border-radius: 7px;
  background: var(--fx-cal-tone);
  color: var(--aui-ink, #171717);
  font: inherit;
  font-weight: 500;
  text-align: left;
  white-space: nowrap;
  text-overflow: ellipsis;
  cursor: pointer;
  box-shadow: inset 3px 0 0 var(--fx-cal-bar);
}
.fx-cal-chip:hover { filter: brightness(0.97); }
.fx-cal-chip:focus-visible { outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7)); outline-offset: 1px; }
.fx-cal-dot { display: inline-block; flex: none; width: 8px; height: 8px; border-radius: 50%; background: var(--fx-cal-bar); }
.fx-cal-chip, .fx-cal-dot { --fx-cal-tone: color-mix(in srgb, var(--fx-cal-bar) 13%, transparent); }
:is(.fx-cal-chip, .fx-cal-dot)[data-tone="blue"] { --fx-cal-bar: var(--aui-blue, #0190fe); }
:is(.fx-cal-chip, .fx-cal-dot)[data-tone="orange"] { --fx-cal-bar: var(--aui-orange, #f07324); }
:is(.fx-cal-chip, .fx-cal-dot)[data-tone="teal"] { --fx-cal-bar: var(--aui-teal, #13b3a0); }
:is(.fx-cal-chip, .fx-cal-dot)[data-tone="red"] { --fx-cal-bar: var(--aui-red, #e53e58); }
:is(.fx-cal-chip, .fx-cal-dot)[data-tone="violet"] { --fx-cal-bar: var(--aui-violet, #7c5cf0); }
:is(.fx-cal-chip, .fx-cal-dot)[data-tone="gray"] { --fx-cal-bar: var(--aui-muted, #737373); }
:where(.dark, [data-theme="dark"]) .fx-cal-allday { background: var(--aui-subtle, #19191c); }
:where(.dark, [data-theme="dark"]) .fx-cal-chip { --fx-cal-tone: color-mix(in srgb, var(--fx-cal-bar) 28%, transparent); color: var(--aui-ink, #ededed); }
.fx-cal-notes {
  padding: 10px 12px;
  border-radius: var(--aui-radius, 10px);
  background: var(--aui-subtle, #f4f4f5);
  font-size: 13px;
  line-height: 20px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
:where(.dark, [data-theme="dark"]) .fx-cal-notes { background: var(--aui-subtle, #232326); }
.fx-cal-guests { display: flex; flex-direction: column; gap: 6px; margin: 0; padding: 0; list-style: none; }
.fx-cal-guests li { display: flex; align-items: center; justify-content: space-between; gap: 8px; min-width: 0; }
.fx-cal-linkbtn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 28px;
  padding: 0 10px;
  border-radius: 8px;
  box-shadow: 0 0 0 1px var(--aui-border, #e6e6e8);
  color: var(--aui-ink, #171717);
  font-size: 12px;
  font-weight: 500;
  text-decoration: none;
}
.fx-cal-linkbtn[data-primary] { background: var(--aui-primary, #171717); color: var(--aui-on-primary, #ffffff); box-shadow: none; }
.fx-cal-linkbtn:hover { filter: brightness(0.96); }
.fx-cal-linkbtn:focus-visible { outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7)); outline-offset: 2px; }
.fx-cal-linkbtn > svg { width: 12px; height: 12px; }
:where(.dark, [data-theme="dark"]) .fx-cal-linkbtn { color: var(--aui-ink, #ededed); }
@media (prefers-reduced-motion: reduce) { .fx-cal-chip { transition: none; } }
`

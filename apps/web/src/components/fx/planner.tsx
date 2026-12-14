import { createPortal } from 'react-dom'
import { useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode, type Ref } from 'react'

/*
 * Planner – the next days' Claude usage windows, and the tickets that fill them.
 *
 * Built to the look of affectUI's Rate Limit Planner (its head with a verdict badge and a quiet
 * "Spread out" button, the load drawn over the same axis as one lane per run, the bars you drag
 * along it, the sentence underneath), but on the fleet's own clock: not a day of tokens per
 * minute but days of usage windows, each able to take 100% (`limit`). So the chart is one
 * column per window, stacked from the pieces in it, with the limit as a dashed line and anything
 * above it hatched red; and a ticket's bar covers the windows the plan poured it into.
 *
 * The plan itself is the orchestrator's (`roadmap.rs`): this only shows it, and says where the
 * owner wants a ticket. Dragging a bar (or the arrow keys on it) asks `onMove` to start the ticket
 * in another window; the bar stays where it was dropped until the next plan arrives. What started
 * is history and never moves, nor does anything into a window that has already passed. A ticket
 * dragged in from beside the planner (`incoming`) gets a dashed lane where it would start, and the
 * dragging side asks `dropRef` where its release landed.
 *
 * Ours, to the same contract as everything in `fx/`: one file, styles injected beside it, `data-*`
 * for states, colours from `--aui-*` tokens and the project hues, dark mode by ancestor, reduced
 * motion honoured.
 */

export type PlannerPiece = { cell: number; usage: number }

export type PlannerItem = {
  id: string
  /** Short and unique: the ticket's key. */
  label: string
  /** The ticket's title, as text. */
  title?: string
  /** A project colour name (`--fx-hue-*`): the bar and its share of the chart take it. */
  hue?: string
  /** The whole estimate, in percent of one window. */
  usage: number
  /** Where the plan puts it; empty when the days shown have no room for it. */
  pieces: PlannerPiece[]
  /** Started: it stays where it ran. */
  locked?: boolean
  /** Placed by hand. */
  pinned?: boolean
  /** How many days its own project plans ahead; the plan never puts it past them. */
  horizon?: number
  /** The day the owner placed it on, when that is past its horizon (so it shows no piece). */
  placedOn?: string
  /** One line on how it stands ("running · F-12"). */
  status?: string
  /** Its page outside the fleet (the Jira ticket). */
  href?: string
  /** Its size in a few characters ("5 pts"), shown in place of its share of a window. */
  size?: string
  /** What its size is made of, on hover. */
  sizeHint?: string
}

export type PlannerProps = {
  title: string
  /** Under the title, e.g. how many days it covers. */
  note?: string
  days: { name: string; date: string }[]
  /** Each day's window starts, e.g. ["07:00", "12:00", "17:00"]. */
  sessions: string[]
  items: PlannerItem[]
  /** What one window takes (default 100). */
  limit?: number
  /** The window open now, or next to open, as a cell; windows before it are past. Null: none are. */
  now?: number | null
  selected?: string | null
  onSelect?: (id: string | null) => void
  /** Start this ticket in `cell` (its first piece goes there). False: it did not move, and the
   *  bar goes back to where the plan has it. */
  onMove?: (id: string, cell: number) => Promise<boolean> | void
  /** Back to wherever the plan puts it. */
  onAuto?: (id: string) => void
  /** Off the plan. */
  onRemove?: (id: string) => void
  onEstimate?: (id: string, usage: number) => void
  /** Every ticket placed by hand back to where the plan puts it. */
  onSpread?: () => void
  /** More for a ticket's details: its task, say. */
  details?: (item: PlannerItem) => ReactNode
  /** Next to the sentence at the bottom. */
  footer?: ReactNode
  empty?: ReactNode
  className?: string
  /** A ticket dragged in from outside (a list beside the planner), with the pointer's place on
   *  the screen: the planner shows where it would start. Only where `dropRef` is given. */
  incoming?: PlannerIncoming | null
  /** What the dragging side asks on release: where a pointer at (x, y) drops onto this planner. */
  dropRef?: Ref<PlannerDropTarget>
}

export type PlannerIncoming = { label: string; title?: string; hue?: string; usage: number; x: number; y: number }

/** Where a drop lands: `cell` is the window it starts in, or null over the names, where the plan
 *  places it. Null as a whole: not over the planner. */
export type PlannerDrop = { cell: number | null } | null
export type PlannerDropTarget = { at: (x: number, y: number) => PlannerDrop }

/** How far above the limit the chart reaches, so an overflow has room to show. */
const HEADROOM = 1.3
/** The narrowest a window gets before the plan scrolls sideways: still a target for a drop. */
const CELL_MIN = 24

export function Planner({
  title,
  note,
  days,
  sessions,
  items,
  limit = 100,
  now = null,
  selected: selectedProp,
  onSelect,
  onMove,
  onAuto,
  onRemove,
  onEstimate,
  onSpread,
  details,
  footer,
  empty,
  className,
  incoming,
  dropRef,
}: PlannerProps) {
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, '')
  const per = Math.max(1, sessions.length)
  const cells = Math.max(1, days.length * per)
  const from = now === null ? 0 : Math.min(Math.max(0, now), cells)
  const when = (cell: number) => {
    const d = days[Math.floor(cell / per)]
    return d ? `${d.name} ${d.date} ${sessions[cell % per] ?? ''}`.trim() : ''
  }
  /** The same, for a narrow column: "Tue 12:00". */
  const short = (cell: number) => `${days[Math.floor(cell / per)]?.name ?? ''} ${sessions[cell % per] ?? ''}`.trim()

  // A bar dropped somewhere shows there until the plan that follows from it arrives.
  const [pending, setPending] = useState<{ id: string; cell: number } | null>(null)
  const sig = items.map((i) => `${i.id}:${i.pieces.map((p) => `${p.cell}/${p.usage}`).join(',')}`).join(';')
  useEffect(() => setPending(null), [sig])

  const [innerSel, setInnerSel] = useState<string | null>(null)
  const selectedRaw = selectedProp !== undefined ? selectedProp : innerSel
  const selected = items.some((i) => i.id === selectedRaw) ? selectedRaw : null
  const select = (id: string | null) => {
    setInnerSel(id)
    onSelect?.(id)
  }

  /** An item's pieces as shown: moved along by a drop that is still on its way. */
  const shown = (i: PlannerItem): PlannerPiece[] => {
    if (!pending || pending.id !== i.id || !i.pieces.length) return i.pieces
    const by = pending.cell - i.pieces[0].cell
    return i.pieces.map((p) => ({ ...p, cell: Math.min(cells - 1, p.cell + by) }))
  }

  const load = useMemo(() => {
    const used = new Array<number>(cells).fill(0)
    const count = new Array<number>(cells).fill(0)
    for (const i of items) for (const p of shown(i)) if (p.cell < cells) (used[p.cell] += p.usage), (count[p.cell] += 1)
    return { used, count }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [items, pending, cells])
  const over = load.used.map((u, c) => (u > limit && c >= from ? c : -1)).filter((c) => c >= 0)
  const peak = Math.max(0, ...load.used.slice(from))
  /** Why a ticket has no window: no room in its days, or placed by hand past them. */
  const noRoomText = (i: PlannerItem) =>
    i.placedOn
      ? `Placed on ${i.placedOn}, past the next ${i.horizon ?? days.length} days`
      : `No room in the next ${i.horizon ?? days.length} days`
  const unplaced = items.filter((i) => !i.locked && i.pieces.length === 0)
  const busy = load.used.filter((u, c) => u > 0 && c >= from).length

  /** Where a ticket would fit, by the plan's own rule, if it were not where it is. */
  const fitFor = (it: PlannerItem): number | null => {
    const used = load.used.slice()
    const count = load.count.slice()
    for (const p of shown(it)) (used[p.cell] -= p.usage), (count[p.cell] -= 1)
    const whole = it.usage <= limit
    // The server plans a ticket only within its own project's days; so does this.
    const end = it.horizon != null ? Math.min(cells, it.horizon * per) : cells
    for (let c = from; c < end; c++) {
      if (count[c] >= 2) continue
      const free = limit - used[c]
      if (whole ? free >= it.usage : free >= Math.min(15, it.usage)) return c
    }
    return null
  }
  // The verdict is about one ticket: the selected one if it is in the overflow, else the last one
  // placed by hand there (the plan never overfills a window on its own).
  const culprit = over.length
    ? (items.find((i) => i.id === selected && !i.locked && shown(i).some((p) => over.includes(p.cell))) ??
      [...items].reverse().find((i) => !i.locked && shown(i).some((p) => over.includes(p.cell))) ??
      null)
    : null
  const fit = culprit ? fitFor(culprit) : null

  // The track's width, for turning a drag into windows.
  const track = useRef<HTMLDivElement>(null)
  const [cellW, setCellW] = useState(CELL_MIN)
  useLayoutEffect(() => {
    const el = track.current
    if (!el) return
    const measure = () => setCellW(el.clientWidth / cells || CELL_MIN)
    measure()
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [cells])

  // Opens on now, so a long plan starts where the work is.
  const scroller = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const el = scroller.current
    if (!el || now === null) return
    el.scrollLeft = Math.max(0, (from - per) * cellW)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [days.length, per])

  /* ---------- A ticket dragged in from outside ---------- */
  const root = useRef<HTMLDivElement>(null)
  /** Read from the layout at the moment it is asked, so a release right after a move lands where
   *  the pointer is, not where the last render thought it was. */
  const dropAt = (x: number, y: number): PlannerDrop => {
    // Over the days themselves (the chart, the days, the lanes), not its head or its foot.
    const box = scroller.current?.getBoundingClientRect()
    const lane = track.current?.getBoundingClientRect()
    if (!box || !lane || x < box.left || x > box.right || y < box.top || y > box.bottom) return null
    // The names stay put over the days scrolled beneath them: a drop there is not on a window.
    const names = root.current?.querySelector('.fx-planner__row--axis > .fx-planner__corner')?.getBoundingClientRect()
    if (names && x < names.right) return { cell: null }
    return { cell: clampCell(Math.floor((x - lane.left) / (lane.width / cells))) }
  }
  useImperativeHandle(dropRef, () => ({ at: dropAt }))
  const [drop, setDrop] = useState<PlannerDrop>(null)
  useLayoutEffect(() => {
    setDrop(incoming && dropRef ? dropAt(incoming.x, incoming.y) : null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [incoming?.x, incoming?.y, !!dropRef, cells, from])
  const dropSpan = incoming ? Math.max(1, Math.ceil(incoming.usage / limit)) : 1

  /* ---------- Dragging and keys ---------- */
  const grab = useRef<{ id: string; x: number; start: number; cell: number; moved: boolean } | null>(null)
  const [dragging, setDragging] = useState<string | null>(null)
  const clampCell = (c: number) => Math.max(from, Math.min(cells - 1, c))
  const movable = (i: PlannerItem) => !!onMove && !i.locked && i.pieces.length > 0 && shown(i)[0].cell >= from
  const onDown = (i: PlannerItem) => (e: PointerEvent<HTMLButtonElement>) => {
    select(i.id)
    if (e.button !== 0 || !movable(i)) return
    grab.current = { id: i.id, x: e.clientX, start: shown(i)[0].cell, cell: shown(i)[0].cell, moved: false }
    setDragging(i.id)
    e.currentTarget.setPointerCapture(e.pointerId)
  }
  const onDrag = (e: PointerEvent<HTMLButtonElement>) => {
    const g = grab.current
    if (!g) return
    const cell = clampCell(g.start + Math.round((e.clientX - g.x) / Math.max(1, cellW)))
    if (cell !== g.start || g.moved) {
      g.moved = true
      g.cell = cell
      setPending({ id: g.id, cell })
    }
  }
  const onUp = () => {
    const g = grab.current
    grab.current = null
    setDragging(null)
    if (!g || !g.moved) return
    // The cell is read from the drag itself: the last move's render may not have happened yet.
    commit(g.id, g.cell)
  }
  /** Asks for a ticket to start in `cell`; the bar goes back if that did not happen. */
  const commit = (id: string, cell: number) => {
    const item = items.find((i) => i.id === id)
    if (!item || !item.pieces[0] || cell === item.pieces[0].cell) return setPending(null)
    void Promise.resolve(onMove?.(id, cell)).then((ok) => {
      if (ok === false) setPending((p) => (p?.id === id ? null : p))
    })
  }
  // Keys move a bar at once on screen and ask for it once they stop, not on every press.
  const keyTimer = useRef(0)
  const keyed = useRef<{ id: string; cell: number } | null>(null)
  useEffect(() => () => window.clearTimeout(keyTimer.current), [])
  const onKey = (i: PlannerItem) => (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault()
      return setEditing(i.id)
    }
    if ((e.key === 'Delete' || e.key === 'Backspace') && onRemove && !i.locked) {
      e.preventDefault()
      return onRemove(i.id)
    }
    if (!movable(i)) return
    const at = shown(i)[0].cell
    const k = e.key
    const step = e.shiftKey ? per : 1
    const to =
      k === 'ArrowRight' ? at + step
      : k === 'ArrowLeft' ? at - step
      : k === 'PageDown' ? at + per
      : k === 'PageUp' ? at - per
      : k === 'Home' ? from
      : k === 'End' ? cells - 1
      : null
    if (to === null) return
    e.preventDefault()
    const cell = clampCell(to)
    window.clearTimeout(keyTimer.current)
    // Another bar's keys still waiting: that move is asked for now, not dropped.
    if (keyed.current && keyed.current.id !== i.id) commit(keyed.current.id, keyed.current.cell)
    keyed.current = { id: i.id, cell }
    setPending({ id: i.id, cell })
    keyTimer.current = window.setTimeout(() => {
      keyed.current = null
      commit(i.id, cell)
    }, 700)
  }

  /* ---------- A ticket's details, in a small window under its row ---------- */
  const [editing, setEditing] = useState<string | null>(null)
  const editor = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!editing) return
    editor.current?.querySelector<HTMLInputElement>('input')?.focus()
    const away = (e: globalThis.PointerEvent) => {
      const t = e.target as Element | null
      if (editor.current?.contains(t) || t?.closest?.('[data-more]')) return
      setEditing(null)
    }
    document.addEventListener('pointerdown', away)
    return () => document.removeEventListener('pointerdown', away)
  }, [editing])

  /* ---------- Hover anywhere over the plan: one window, top to bottom ---------- */
  // The window under the pointer, over the chart or any ticket's lane, is marked down the whole
  // planner and named above it: without that, where a window starts could only be read off a
  // ticket being dragged in.
  const [hover, setHover] = useState<number | null>(null)
  const hoverAt = (x: number): number | null => {
    const lane = track.current?.getBoundingClientRect()
    const names = root.current?.querySelector('.fx-planner__row--axis > .fx-planner__corner')?.getBoundingClientRect()
    if (!lane || lane.width <= 0 || (names && x < names.right) || x < lane.left || x >= lane.right) return null
    return Math.min(cells - 1, Math.max(0, Math.floor((x - lane.left) / (lane.width / cells))))
  }
  const pct = (c: number) => `${(c / cells) * 100}%`
  /** A window's start as its tick says it: "07:00" where there is room, "07" where there is not. */
  const tick = (c: number) => {
    const s = sessions[c % per] ?? ''
    return cellW >= 38 ? s : s.replace(/:00$/, '')
  }
  /** Every other day shaded, so a window's day reads at a glance across the lanes. */
  const bands = days.map((_, k) => k).filter((k) => k % 2 === 1)
  /** The window marked down the planner: where a dragged bar would start, else the one under the
   *  pointer. (The pointer is not the bar's start: the bar was grabbed somewhere along it.) */
  const moving = !!dragging && pending?.id === dragging
  const marked = moving && pending ? pending.cell : hover
  const H = (v: number) => `${(Math.min(v, limit * HEADROOM) / (limit * HEADROOM)) * 100}%`

  const state = over.length ? 'over' : unplaced.length ? 'close' : 'ok'
  const badge = over.length
    ? `Over limit · ${when(over[0])}`
    : unplaced.length
      ? `No room for ${unplaced.length}`
      : `Under limit · peak ${Math.round(peak)}%`
  const verdict = culprit ? (
    <>
      {culprit.label} takes {when(over[0])} over the limit.{fit !== null ? <> It fits from {when(fit)}.</> : null}
    </>
  ) : unplaced.length ? (
    <>
      No room in the next {days.length} days for {unplaced.map((i) => i.label).join(', ')}
    </>
  ) : busy ? (
    <>
      Everything fits · {busy} window{busy === 1 ? '' : 's'} with work
    </>
  ) : (
    <>Nothing planned from now on</>
  )

  const total = items.reduce((a, i) => a + (i.locked ? 0 : i.usage), 0)
  const style = { '--fx-pl-cells': cells, '--fx-pl-min': `${cells * CELL_MIN}px` } as CSSProperties

  return (
    <div
      ref={root}
      className={['fx-planner', className].filter(Boolean).join(' ')}
      data-over={over.length ? '' : undefined}
      data-drop={drop ? (drop.cell === null ? 'plan' : 'cell') : incoming && dropRef ? 'near' : undefined}
      style={style}
    >
      <style href="fx-planner" precedence="default">
        {css}
      </style>

      <header className="fx-planner__head">
        <div className="fx-planner__heading">
          <h3 className="fx-planner__title">{title}</h3>
          <p className="fx-planner__sub">
            {items.length} ticket{items.length === 1 ? '' : 's'} · {total}% to run{note ? ` · ${note}` : ''}
          </p>
        </div>
        <div className="fx-planner__head-end">
          <span className="fx-planner__badge" data-state={state}>
            {badge}
          </span>
          {onSpread && (
            <button
              type="button"
              className="fx-planner__btn"
              onClick={onSpread}
              disabled={!items.some((i) => i.pinned && !i.locked)}
              title="Every ticket you placed by hand back to where the plan puts it"
            >
              <SpreadIcon />
              Spread out
            </button>
          )}
        </div>
      </header>

      <div ref={scroller} className="fx-planner__scroll">
        <div
          className="fx-planner__body"
          onPointerMove={(e) => {
            const c = hoverAt(e.clientX)
            setHover((h) => (h === c ? h : c))
          }}
          onPointerLeave={() => setHover(null)}
        >
          {/* The load: one column per window, stacked from the tickets in it */}
          <div className="fx-planner__row fx-planner__row--chart">
            <div className="fx-planner__scale" aria-hidden="true">
              <span style={{ bottom: H(limit) }} data-limit="">
                {limit}%
              </span>
              <span style={{ bottom: H(limit / 2) }}>{limit / 2}%</span>
            </div>
            <div className="fx-planner__chart">
              {bands.map((k) => (
                <i key={k} className="fx-planner__band" style={{ left: pct(k * per), width: pct(per) }} aria-hidden="true" />
              ))}
              <i className="fx-planner__limit" style={{ bottom: H(limit) }} aria-hidden="true" />
              {from > 0 && <i className="fx-planner__past" style={{ width: pct(from) }} aria-hidden="true" />}
              {Array.from({ length: cells }, (_, c) => {
                const inCell = items.flatMap((i) => shown(i).filter((p) => p.cell === c).map((p) => ({ i, p })))
                const used = load.used[c]
                return (
                  <div
                    key={c}
                    className="fx-planner__col"
                    style={{ left: pct(c), width: pct(1) }}
                    data-day-start={c % per === 0 ? '' : undefined}
                    data-hover={marked === c ? '' : undefined}
                  >
                    <div className="fx-planner__stack" style={{ height: H(used) }}>
                      {inCell.map(({ i, p }) => (
                        <i
                          key={i.id}
                          className="fx-planner__seg"
                          data-project={i.hue}
                          data-on={i.id === selected ? '' : undefined}
                          data-locked={i.locked ? '' : undefined}
                          style={{ flexGrow: p.usage }}
                        />
                      ))}
                    </div>
                    {used > limit && <i className="fx-planner__overflow" style={{ bottom: H(limit), height: `calc(${H(used)} - ${H(limit)})` }} />}
                  </div>
                )
              })}
              {now !== null && from < cells && (
                <span className="fx-planner__now" style={{ left: pct(from) }} aria-hidden="true">
                  <b>Now</b>
                </span>
              )}
              {drop?.cell != null && (
                <i
                  className="fx-planner__drop-col"
                  style={{ left: pct(drop.cell), width: pct(Math.min(dropSpan, cells - drop.cell)) }}
                  data-project={incoming?.hue}
                  aria-hidden="true"
                />
              )}
              {marked !== null && !drop && (
                <span className="fx-planner__tip" data-side={marked > cells * 0.7 ? 'left' : undefined} style={{ left: pct(marked + 0.5) }} aria-hidden="true">
                  {moving ? 'Starts ' : ''}
                  {when(marked)} · {Math.round(load.used[marked])}%
                  {items
                    .filter((i) => shown(i).some((p) => p.cell === marked))
                    .map((i) => ` · ${i.label}`)
                    .join('')}
                </span>
              )}
            </div>
          </div>

          {/* The days, and under each the windows it opens, by their start */}
          <div className="fx-planner__row fx-planner__row--axis" aria-hidden="true">
            <span className="fx-planner__corner">
              <span className="fx-planner__axis-key">Windows start</span>
            </span>
            <div className="fx-planner__axis">
              {days.map((d, k) => (
                <span key={k} className="fx-planner__day" style={{ left: pct(k * per), width: pct(per) }} data-past={(k + 1) * per <= from ? '' : undefined}>
                  <b>{d.name}</b> {d.date}
                </span>
              ))}
              {Array.from({ length: cells }, (_, c) => (
                <span
                  key={`t${c}`}
                  className="fx-planner__tick"
                  style={{ left: pct(c), width: pct(1) }}
                  data-day-start={c % per === 0 ? '' : undefined}
                  data-past={c < from ? '' : undefined}
                  data-now={now !== null && c === from ? '' : undefined}
                  data-hover={marked === c ? '' : undefined}
                >
                  {tick(c)}
                </span>
              ))}
            </div>
          </div>

          {/* One lane per ticket */}
          <div className="fx-planner__lanes" role="group" aria-label={`${title}: tickets`}>
            <div className="fx-planner__row fx-planner__grid" aria-hidden="true">
              <span className="fx-planner__corner" />
              <div ref={track} className="fx-planner__grid-track">
                {bands.map((k) => (
                  <i key={`b${k}`} className="fx-planner__band" style={{ left: pct(k * per), width: pct(per) }} />
                ))}
                {/* A line where every window starts, firmer where a day does */}
                {Array.from({ length: cells - 1 }, (_, k) => k + 1).map((c) => (
                  <i key={c} className="fx-planner__vline" data-minor={c % per ? '' : undefined} style={{ left: pct(c) }} />
                ))}
                {from > 0 && from < cells && <i className="fx-planner__vline" data-now="" style={{ left: pct(from) }} />}
                {marked !== null && <i className="fx-planner__hover-col" style={{ left: pct(marked), width: pct(1) }} />}
              </div>
            </div>
            {items.map((i) => {
              const ps = shown(i)
              const on = i.id === selected
              const first = ps[0]?.cell
              const last = ps.length ? ps[ps.length - 1].cell : undefined
              return (
                <div
                  key={i.id}
                  className="fx-planner__row fx-planner__lane"
                  data-on={on ? '' : undefined}
                  data-locked={i.locked ? '' : undefined}
                  data-editing={editing === i.id ? '' : undefined}
                  data-project={i.hue}
                  onPointerDown={() => select(i.id)}
                >
                  <div className="fx-planner__who">
                    <span className="fx-planner__dot" aria-hidden="true" />
                    <span className="fx-planner__name">
                      <b title={i.title ? `${i.label} · ${i.title}` : i.label}>{i.label}</b>
                      {i.title && <span title={i.title}>{i.title}</span>}
                    </span>
                    <span className="fx-planner__at">
                      <span>{i.locked ? (i.status ?? 'Started') : first === undefined ? 'No room' : short(first)}</span>
                      <span title={i.sizeHint ?? `${i.usage}% of a window`}>{i.size ? `${i.size} · ${i.usage}%` : `${i.usage}%`}</span>
                    </span>
                  </div>
                  <div className="fx-planner__slot">
                    {first !== undefined && last !== undefined ? (
                      <button
                        type="button"
                        role="slider"
                        className="fx-planner__bar"
                        data-drag={dragging === i.id ? '' : undefined}
                        data-pinned={i.pinned ? '' : undefined}
                        style={{ left: pct(first), width: pct(last - first + 1) }}
                        aria-label={i.label}
                        aria-valuemin={from}
                        aria-valuemax={cells - 1}
                        aria-valuenow={first}
                        aria-valuetext={`${i.label} starts ${when(first)}, ${i.usage}% of a window${i.locked ? ', started' : ''}${i.pinned ? ', placed by you' : ''}`}
                        aria-disabled={!movable(i) || undefined}
                        aria-describedby={`${uid}-verdict`}
                        onPointerDown={onDown(i)}
                        onPointerMove={onDrag}
                        onPointerUp={onUp}
                        onPointerCancel={onUp}
                        onFocus={() => select(i.id)}
                        onKeyDown={onKey(i)}
                      >
                        {ps.map((p) => (
                          <span
                            key={p.cell}
                            className="fx-planner__piece"
                            data-over={over.includes(p.cell) ? '' : undefined}
                            style={{ left: `${((p.cell - first) / (last - first + 1)) * 100}%`, width: `${100 / (last - first + 1)}%` }}
                          >
                            <i style={{ height: `${Math.min(100, (p.usage / limit) * 100)}%` }} />
                          </span>
                        ))}
                        {(last - first + 1) * cellW >= 44 && <span className="fx-planner__bar-label">{i.usage}%</span>}
                      </button>
                    ) : (
                      <span className="fx-planner__none">{i.locked ? (i.status ?? 'started') : noRoomText(i)}</span>
                    )}
                    {(onRemove || onEstimate || onAuto || details || i.href) && (
                      <span className="fx-planner__tools">
                        {onRemove && !i.locked && (
                          <button type="button" className="fx-planner__square" aria-label={`Take ${i.label} off the plan`} title="Off the plan" onClick={() => onRemove(i.id)}>
                            <CloseIcon />
                          </button>
                        )}
                        <button
                          type="button"
                          className="fx-planner__square"
                          data-more={i.id}
                          aria-label={`${i.label}: details`}
                          aria-haspopup="dialog"
                          aria-expanded={editing === i.id}
                          title="Details"
                          onClick={() => setEditing((x) => (x === i.id ? null : i.id))}
                        >
                          <MoreIcon />
                        </button>
                      </span>
                    )}
                  </div>
                </div>
              )
            })}
            {/* The ticket being dragged in, as the lane it would get */}
            {incoming && dropRef && (
              <div className="fx-planner__row fx-planner__lane fx-planner__ghost" data-project={incoming.hue} data-on={drop ? '' : undefined} aria-hidden="true">
                <div className="fx-planner__who">
                  <span className="fx-planner__dot" />
                  <span className="fx-planner__name">
                    <b>{incoming.label}</b>
                    {incoming.title && <span>{incoming.title}</span>}
                  </span>
                  <span className="fx-planner__at">
                    <span>{drop ? (drop.cell === null ? 'Where it fits' : short(drop.cell)) : 'Drop here'}</span>
                    <span>{incoming.usage}%</span>
                  </span>
                </div>
                <div className="fx-planner__slot">
                  {drop?.cell != null ? (
                    <span
                      className="fx-planner__bar fx-planner__bar--ghost"
                      style={{ left: pct(drop.cell), width: pct(Math.min(dropSpan, cells - drop.cell)) }}
                    />
                  ) : (
                    <span className="fx-planner__none">
                      {drop ? 'The plan puts it where it fits' : 'Drop on a window to start it there'}
                    </span>
                  )}
                </div>
              </div>
            )}
            {!items.length && !(incoming && dropRef) && (
              <div className="fx-planner__row fx-planner__lane fx-planner__empty">
                <span className="fx-planner__corner" />
                <p>{empty ?? 'Nothing planned yet'}</p>
              </div>
            )}
          </div>
        </div>
      </div>

      {/* A ticket's details open under the plan, outside the part that scrolls sideways, so
          they are never cut off and opening them never scrolls the plan away. */}
      {(() => {
        const it = items.find((x) => x.id === editing)
        if (!it) return null
        const ps = shown(it)
        return (
          <Details
            key={it.id}
            ref={editor}
            item={it}
            start={ps.length ? when(ps[0].cell) : null}
            noRoom={noRoomText(it)}
            onClose={() => {
              const back = editor.current?.closest('.fx-planner')?.querySelector<HTMLElement>(`[data-more="${CSS.escape(it.id)}"]`)
              setEditing(null)
              if (back) window.requestAnimationFrame(() => back.focus({ preventScroll: true }))
            }}
            onEstimate={onEstimate}
            onAuto={onAuto}
            extra={details?.(it)}
          />
        )
      })()}

      <footer className="fx-planner__foot">
        <p id={`${uid}-verdict`} className="fx-planner__verdict" aria-live="polite">
          {verdict}
        </p>
        <div className="fx-planner__foot-end">
          {culprit && fit !== null && onMove && (
            <button type="button" className="fx-planner__fix" onClick={() => void onMove(culprit.id, fit)}>
              Move to {when(fit)}
            </button>
          )}
          {footer}
        </div>
      </footer>
    </div>
  )
}

function Details({
  ref,
  item,
  start,
  noRoom,
  onClose,
  onEstimate,
  onAuto,
  extra,
}: {
  ref: Ref<HTMLDivElement>
  item: PlannerItem
  start: string | null
  noRoom: string
  onClose: () => void
  onEstimate?: (id: string, usage: number) => void
  onAuto?: (id: string) => void
  extra?: ReactNode
}) {
  const [value, setValue] = useState(String(item.usage))
  const save = () => {
    const n = Math.round(Number(value))
    if (Number.isFinite(n) && n !== item.usage && n >= 5 && n <= 1000) onEstimate?.(item.id, n)
  }
  return (
    <div
      ref={ref}
      className="fx-planner__details"
      role="dialog"
      aria-label={`${item.label}: details`}
      onPointerDown={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.stopPropagation()
          onClose()
        }
      }}
    >
      <p className="fx-planner__details-title">
        {item.href ? (
          <a href={item.href} target="_blank" rel="noopener noreferrer">
            {item.label}
          </a>
        ) : (
          item.label
        )}
        {item.title ? <span> · {item.title}</span> : null}
      </p>
      <p className="fx-planner__details-line">
        {item.locked ? (item.status ?? 'Started') : start ? `Starts ${start}${item.pinned ? ', where you put it' : ''}` : noRoom}
        {!item.locked && item.status ? ` · ${item.status}` : ''}
      </p>
      {onEstimate && !item.locked && (
        <label className="fx-planner__field">
          <span>Estimate</span>
          <span className="fx-planner__unit">
            <input
              type="number"
              min={5}
              max={1000}
              step={5}
              value={value}
              onChange={(e) => setValue(e.target.value)}
              onBlur={save}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault()
                  save()
                }
              }}
            />
            <i>% of a window</i>
          </span>
        </label>
      )}
      {extra}
      <div className="fx-planner__details-foot">
        {onAuto && item.pinned && !item.locked && (
          <button type="button" className="fx-planner__link" onClick={() => onAuto(item.id)}>
            Let the plan place it
          </button>
        )}
        <button type="button" className="fx-planner__done" onClick={onClose}>
          Done
        </button>
      </div>
    </div>
  )
}

/** What follows the pointer while a ticket is dragged onto a planner from beside it. On the body,
 *  so no scrolling or clipping ancestor holds it back. */
export function PlannerChip({ incoming, hint }: { incoming: PlannerIncoming; hint?: string }) {
  return createPortal(
    <div className="fx-planner-chip" data-project={incoming.hue} style={{ left: incoming.x, top: incoming.y }} aria-hidden="true">
      <style href="fx-planner" precedence="default">
        {css}
      </style>
      <i />
      <b>{incoming.label}</b>
      {incoming.title && <span>{incoming.title}</span>}
      {hint && <em>{hint}</em>}
    </div>,
    document.body,
  )
}

const CloseIcon = () => (
  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
    <path d="m4.5 4.5 7 7m0-7-7 7" />
  </svg>
)
const MoreIcon = () => (
  <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <circle cx="3.5" cy="8" r="1.25" />
    <circle cx="8" cy="8" r="1.25" />
    <circle cx="12.5" cy="8" r="1.25" />
  </svg>
)
const SpreadIcon = () => (
  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M2.5 12.5h2v-3h2v-4h3v4h2v3h2" />
  </svg>
)

const css = /* css */ `
.fx-planner {
  --fx-pl-card: var(--aui-surface, #ffffff);
  --fx-pl-ink: var(--aui-ink, #171717);
  --fx-pl-muted: var(--aui-muted, #737373);
  --fx-pl-faint: var(--aui-placeholder, #b5b5b5);
  --fx-pl-line: var(--aui-border, #e6e6e8);
  --fx-pl-hair: var(--aui-border-strong, #d4d4d8);
  --fx-pl-subtle: var(--aui-subtle, #f4f4f5);
  --fx-pl-warn: var(--aui-red, #f04438);
  --fx-pl-warn-ink: var(--aui-danger, #c4320a);
  --fx-pl-warn-bg: var(--aui-danger-soft, rgba(240, 68, 56, 0.1));
  --fx-pl-hatch: color-mix(in srgb, var(--aui-red, #f04438) 32%, transparent);
  --fx-pl-ok: var(--aui-success, #1e8a4f);
  --fx-pl-ok-bg: var(--aui-success-soft, rgba(95, 200, 138, 0.14));
  --fx-pl-close: var(--aui-warning, #b25e00);
  --fx-pl-close-bg: var(--aui-warning-soft, rgba(242, 138, 46, 0.12));
  --fx-pl-tip: var(--aui-ink, #171717);
  --fx-pl-tip-text: var(--aui-surface, #ffffff);
  --fx-pl-focus: var(--aui-focus, rgba(0, 96, 226, 0.7));
  --fx-pl-pop: var(--aui-overlay, #ffffff);
  --fx-pl-shadow: var(--aui-shadow-card, 0 0 0 1px #ececec, 0 1px 2px rgba(0, 0, 0, 0.04));
  --fx-pl-shadow-pop: var(--aui-shadow-popover, 0 0 0 1px rgba(0, 0, 0, 0.06), 0 18px 40px -12px rgba(0, 0, 0, 0.18));
  --fx-pl-who: 232px;
  container: fx-planner / inline-size;
  box-sizing: border-box;
  width: 100%;
  min-width: 0;
  border-radius: calc(var(--aui-radius-lg, 12px) + 4px);
  background: var(--fx-pl-card);
  box-shadow: var(--fx-pl-shadow);
  font-size: 13px;
  line-height: 20px;
  color: var(--fx-pl-muted);
}
:where(.dark, [data-theme='dark']) .fx-planner {
  --fx-pl-card: var(--aui-surface, #19191b);
  --fx-pl-ink: var(--aui-ink, #ededed);
  --fx-pl-muted: var(--aui-muted, #8b8b92);
  --fx-pl-faint: var(--aui-placeholder, #5c5c63);
  --fx-pl-line: var(--aui-border, #2a2a2e);
  --fx-pl-hair: var(--aui-border-strong, #3a3a40);
  --fx-pl-subtle: var(--aui-subtle, #111113);
  --fx-pl-hatch: color-mix(in srgb, var(--aui-red, #ff6b5f) 36%, transparent);
  --fx-pl-tip: var(--aui-ink, #ededed);
  --fx-pl-tip-text: var(--aui-surface, #19191b);
  --fx-pl-pop: var(--aui-overlay, #19191b);
  --fx-pl-shadow: var(--aui-shadow-card, 0 0 0 1px #2a2a2e, 0 1px 2px rgba(0, 0, 0, 0.2));
}
.fx-planner *, .fx-planner *::before, .fx-planner *::after { box-sizing: border-box; }
.fx-planner :where(h3, p) { margin: 0; }
.fx-planner :where(button) { margin: 0; padding: 0; border: 0; background: none; font: inherit; color: inherit; cursor: pointer; }
.fx-planner button:focus-visible, .fx-planner a:focus-visible { outline: 2px solid var(--fx-pl-focus); outline-offset: 2px; }
.fx-planner svg { display: block; }

.fx-planner__head { display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; padding: 16px 16px 0; flex-wrap: wrap; }
.fx-planner__heading { min-width: 0; }
.fx-planner__title { font-size: 16px; font-weight: 600; line-height: 24px; letter-spacing: -0.01em; color: var(--fx-pl-ink); }
.fx-planner__sub { margin-top: 2px; font-size: 12px; line-height: 18px; font-variant-numeric: tabular-nums; }
.fx-planner__head-end { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; justify-content: flex-end; }
.fx-planner__badge { display: inline-flex; align-items: center; height: 22px; padding: 0 10px; border-radius: 999px; background: var(--fx-pl-ok-bg); color: var(--fx-pl-ok); font-size: 12px; font-weight: 500; white-space: nowrap; font-variant-numeric: tabular-nums; transition: background-color 200ms ease, color 200ms ease; }
.fx-planner__badge[data-state='close'] { background: var(--fx-pl-close-bg); color: var(--fx-pl-close); }
.fx-planner__badge[data-state='over'] { background: var(--fx-pl-warn-bg); color: var(--fx-pl-warn-ink); }
.fx-planner__btn { display: inline-flex; align-items: center; gap: 6px; height: 28px; padding: 0 10px 0 8px; border-radius: var(--aui-radius, 10px); background: var(--fx-pl-card); box-shadow: var(--fx-pl-shadow); font-size: 12.5px; font-weight: 500; color: var(--fx-pl-ink); transition: box-shadow 160ms ease, opacity 160ms ease; }
.fx-planner__btn > svg { width: 16px; height: 16px; color: var(--fx-pl-muted); }
.fx-planner__btn:hover:not(:disabled) { box-shadow: 0 0 0 0.5px var(--fx-pl-hair), 0 1px 3px rgba(0, 0, 0, 0.08); }
.fx-planner__btn:disabled { opacity: 0.45; cursor: default; }

/* The body scrolls sideways when the sprint is wider than the card; the names stay put. */
.fx-planner__scroll { overflow-x: auto; overscroll-behavior-x: contain; scrollbar-width: thin; scrollbar-color: var(--fx-pl-hair) transparent; }
.fx-planner__body { position: relative; padding: 30px 16px 4px 0; min-width: calc(var(--fx-pl-who) + var(--fx-pl-min) + 16px); }
.fx-planner__row { display: grid; grid-template-columns: var(--fx-pl-who) minmax(0, 1fr); }
.fx-planner__row > :first-child { position: sticky; left: 0; z-index: 2; background: var(--fx-pl-card); }
.fx-planner__row--chart { height: 120px; }
.fx-planner__scale { position: relative; }
.fx-planner__scale > span { position: absolute; right: 10px; margin-bottom: -8px; font-size: 11px; line-height: 16px; color: var(--fx-pl-faint); font-variant-numeric: tabular-nums; }
.fx-planner__scale > span[data-limit] { color: var(--fx-pl-warn-ink); }
.fx-planner__chart { position: relative; min-width: 0; border-bottom: 1px solid var(--fx-pl-line); }
.fx-planner__limit { position: absolute; left: 0; right: 0; height: 0; border-top: 1px dashed var(--fx-pl-warn); opacity: 0.6; z-index: 1; pointer-events: none; }
.fx-planner__past { position: absolute; top: 0; bottom: 0; left: 0; background: var(--fx-pl-subtle); opacity: 0.6; pointer-events: none; }
.fx-planner__col { position: absolute; top: 0; bottom: 0; display: flex; align-items: flex-end; justify-content: center; padding: 0 1px; }
.fx-planner__col[data-day-start]::before { content: ''; position: absolute; left: 0; top: 0; bottom: 0; border-left: 1px solid var(--fx-pl-line); opacity: 0.7; }
.fx-planner__col[data-hover] { background: color-mix(in srgb, var(--fx-pl-ink) 5%, transparent); }
/* Every other day, shaded across the chart and the lanes. */
.fx-planner__band { position: absolute; top: 0; bottom: 0; background: color-mix(in srgb, var(--fx-pl-ink) 2.5%, transparent); pointer-events: none; }
.fx-planner__stack { position: relative; width: 100%; max-width: 18px; display: flex; flex-direction: column-reverse; gap: 1px; border-radius: 3px 3px 0 0; overflow: hidden; transition: height 260ms var(--aui-ease, cubic-bezier(0.22, 1, 0.36, 1)); }
.fx-planner__seg { display: block; min-height: 2px; flex-basis: 0; background: color-mix(in srgb, var(--fx-project, var(--fx-pl-hair)) 45%, var(--fx-pl-card)); transition: background-color 160ms ease; }
.fx-planner__seg[data-on] { background: var(--fx-project, var(--fx-pl-muted)); }
.fx-planner__seg[data-locked] { background: var(--fx-pl-hair); }
.fx-planner__overflow { position: absolute; left: 1px; right: 1px; max-width: 18px; margin: 0 auto; background: repeating-linear-gradient(135deg, var(--fx-pl-hatch) 0 1.5px, transparent 1.5px 5px); border-radius: 3px 3px 0 0; box-shadow: inset 0 0 0 1px var(--fx-pl-warn); pointer-events: none; }
.fx-planner__now { position: absolute; top: 0; bottom: 0; border-left: 1px solid var(--fx-pl-muted); pointer-events: none; z-index: 1; }
.fx-planner__now > b { position: absolute; top: -20px; left: 0; transform: translateX(-50%); font-size: 11px; font-weight: 500; line-height: 16px; color: var(--fx-pl-muted); white-space: nowrap; }
.fx-planner__tip { position: absolute; top: -26px; z-index: 3; margin-left: 8px; padding: 2px 6px; border-radius: var(--aui-radius-sm, 7px); background: var(--fx-pl-tip); color: var(--fx-pl-tip-text); font-size: 11px; line-height: 16px; white-space: nowrap; font-variant-numeric: tabular-nums; pointer-events: none; }
.fx-planner__tip[data-side='left'] { margin-left: -8px; transform: translateX(-100%); }

.fx-planner__row--axis { height: 42px; }
.fx-planner__axis { position: relative; }
.fx-planner__day { position: absolute; top: 4px; padding-left: 4px; overflow: hidden; font-size: 11px; line-height: 16px; color: var(--fx-pl-faint); white-space: nowrap; text-overflow: clip; font-variant-numeric: tabular-nums; }
.fx-planner__day > b { font-weight: 500; color: var(--fx-pl-muted); }
.fx-planner__day[data-past] { opacity: 0.6; }
/* Each window's start under its day, on a small tick: what the owner looks for when placing work. */
.fx-planner__tick { position: absolute; top: 22px; height: 18px; padding: 1px 0 0 4px; overflow: hidden; font-size: 10.5px; line-height: 16px; color: var(--fx-pl-faint); white-space: nowrap; text-overflow: clip; font-variant-numeric: tabular-nums; border-radius: 4px; transition: background-color 120ms ease, color 120ms ease; }
.fx-planner__tick::before { content: ''; position: absolute; left: 0; top: 0; height: 6px; border-left: 1px solid var(--fx-pl-line); }
.fx-planner__tick[data-day-start]::before { height: 100%; border-left-color: var(--fx-pl-hair); }
.fx-planner__tick[data-past] { opacity: 0.55; }
.fx-planner__tick[data-now] { color: var(--fx-pl-ink); font-weight: 600; }
.fx-planner__tick[data-hover] { color: var(--fx-pl-ink); background: color-mix(in srgb, var(--fx-pl-ink) 7%, transparent); opacity: 1; }
.fx-planner__axis-key { display: block; padding: 23px 10px 0 0; text-align: right; font-size: 10.5px; line-height: 16px; color: var(--fx-pl-faint); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }

.fx-planner__lanes { position: relative; }
.fx-planner__grid { position: absolute; inset: 0; pointer-events: none; }
.fx-planner__grid > :first-child { background: transparent; }
.fx-planner__grid-track { position: relative; }
.fx-planner__vline { position: absolute; top: 0; bottom: 0; border-left: 1px solid var(--fx-pl-line); opacity: 0.6; }
.fx-planner__vline[data-minor] { border-left-style: dashed; opacity: 0.4; }
.fx-planner__vline[data-now] { border-left-style: solid; border-left-color: var(--fx-pl-muted); opacity: 0.5; }
/* The window under the pointer (or where a dragged bar would start), down every lane. */
.fx-planner__hover-col { position: absolute; top: 0; bottom: 0; background: color-mix(in srgb, var(--fx-pl-ink) 4%, transparent); box-shadow: inset 1px 0 0 color-mix(in srgb, var(--fx-pl-ink) 14%, transparent), inset -1px 0 0 color-mix(in srgb, var(--fx-pl-ink) 14%, transparent); pointer-events: none; }
.fx-planner__lane { position: relative; height: 44px; border-radius: 8px; }
.fx-planner__lane:hover > :first-child, .fx-planner__lane[data-on] > :first-child { background: color-mix(in srgb, var(--fx-pl-ink) 3%, var(--fx-pl-card)); }
.fx-planner__lane[data-on] { background: color-mix(in srgb, var(--fx-pl-ink) 3%, transparent); }
.fx-planner__who { display: flex; align-items: center; gap: 8px; min-width: 0; padding: 0 10px 0 14px; border-radius: 8px 0 0 8px; }
.fx-planner__dot { flex: none; width: 8px; height: 8px; border-radius: 999px; background: var(--fx-project, var(--fx-pl-hair)); }
.fx-planner__name { display: flex; flex-direction: column; min-width: 0; flex: 1; line-height: 16px; }
.fx-planner__name > b { font-weight: 500; font-size: 12.5px; color: var(--fx-pl-ink); font-family: var(--aui-font-mono, ui-monospace, SFMono-Regular, Menlo, monospace); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.fx-planner__name > span { font-size: 11.5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.fx-planner__at { flex: none; display: flex; flex-direction: column; align-items: flex-end; font-size: 11.5px; line-height: 16px; font-variant-numeric: tabular-nums; white-space: nowrap; }
.fx-planner__at > :last-child { color: var(--fx-pl-faint); }
.fx-planner__lane[data-locked] .fx-planner__at { color: var(--fx-pl-ok); }
.fx-planner__slot { position: relative; min-width: 0; }
.fx-planner__bar { position: absolute; top: 9px; bottom: 9px; min-width: 14px; border-radius: 7px; background: color-mix(in srgb, var(--fx-project, var(--fx-pl-hair)) 14%, var(--fx-pl-card)); box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--fx-project, var(--fx-pl-hair)) 55%, transparent); cursor: grab; touch-action: none; overflow: hidden; transition: left 220ms var(--aui-ease, cubic-bezier(0.22, 1, 0.36, 1)), width 220ms var(--aui-ease, cubic-bezier(0.22, 1, 0.36, 1)), box-shadow 160ms ease; }
.fx-planner__bar[data-drag] { cursor: grabbing; transition: none; box-shadow: inset 0 0 0 1.5px var(--fx-project, var(--fx-pl-muted)), 0 6px 16px -6px rgba(0, 0, 0, 0.25); }
.fx-planner__bar[data-pinned] { box-shadow: inset 0 0 0 1.5px var(--fx-project, var(--fx-pl-muted)); }
.fx-planner__bar[aria-disabled] { cursor: default; }
.fx-planner__lane[data-locked] .fx-planner__bar { background: var(--fx-pl-subtle); box-shadow: inset 0 0 0 0.5px var(--fx-pl-hair); }
.fx-planner__piece { position: absolute; top: 0; bottom: 0; display: flex; align-items: flex-end; padding: 0 1px; }
.fx-planner__piece > i { display: block; width: 100%; min-height: 3px; border-radius: 3px; background: color-mix(in srgb, var(--fx-project, var(--fx-pl-muted)) 70%, transparent); }
.fx-planner__lane[data-on] .fx-planner__piece > i { background: var(--fx-project, var(--fx-pl-muted)); }
.fx-planner__lane[data-locked] .fx-planner__piece > i { background: var(--fx-pl-hair); }
.fx-planner__piece[data-over] > i { background: repeating-linear-gradient(135deg, var(--fx-pl-warn) 0 1.5px, transparent 1.5px 4px); }
.fx-planner__bar-label { position: relative; z-index: 1; display: block; padding: 0 6px; font-size: 11px; font-weight: 600; line-height: 26px; color: var(--fx-pl-ink); text-align: left; white-space: nowrap; font-variant-numeric: tabular-nums; text-shadow: 0 0 3px var(--fx-pl-card); pointer-events: none; }
.fx-planner__none { position: absolute; left: 8px; top: 12px; font-size: 12px; color: var(--fx-pl-close); }
.fx-planner__lane[data-locked] .fx-planner__none { color: var(--fx-pl-muted); }
.fx-planner__tools { position: absolute; right: 4px; top: 10px; display: flex; gap: 4px; opacity: 0; transition: opacity 140ms ease; z-index: 2; }
.fx-planner__lane:hover .fx-planner__tools, .fx-planner__lane:focus-within .fx-planner__tools, .fx-planner__lane[data-editing] .fx-planner__tools { opacity: 1; }
.fx-planner__square { display: grid; place-items: center; width: 24px; height: 24px; border-radius: 6px; background: color-mix(in srgb, var(--fx-pl-card) 82%, transparent); box-shadow: 0 0 0 0.5px var(--fx-pl-hair); color: var(--fx-pl-muted); backdrop-filter: blur(4px); }
.fx-planner__square:hover { color: var(--fx-pl-ink); }
.fx-planner__square > svg { width: 14px; height: 14px; }
.fx-planner__empty { height: 64px; }

/* A ticket dragged in from beside the planner: the card says it takes it, a column and a dashed
   lane show where it would start. */
.fx-planner { transition: box-shadow 160ms ease; }
.fx-planner[data-drop] { box-shadow: var(--fx-pl-shadow), 0 0 0 1.5px color-mix(in srgb, var(--fx-pl-focus) 35%, transparent); }
.fx-planner[data-drop='cell'], .fx-planner[data-drop='plan'] { box-shadow: var(--fx-pl-shadow), 0 0 0 2px var(--fx-pl-focus); }
.fx-planner__drop-col { position: absolute; top: 0; bottom: 0; z-index: 2; border-radius: 4px; background: color-mix(in srgb, var(--fx-project, var(--fx-pl-focus)) 16%, transparent); box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--fx-project, var(--fx-pl-focus)) 60%, transparent); pointer-events: none; }
.fx-planner__ghost { animation: fx-planner-open 140ms var(--aui-ease, cubic-bezier(0.22, 1, 0.36, 1)); }
.fx-planner__ghost .fx-planner__none { color: var(--fx-pl-muted); }
.fx-planner__bar--ghost { cursor: inherit; background: color-mix(in srgb, var(--fx-project, var(--fx-pl-focus)) 12%, transparent); box-shadow: none; outline: 1.5px dashed var(--fx-project, var(--fx-pl-focus)); outline-offset: -1.5px; transition: left 90ms ease, width 90ms ease; }

/* While a ticket is dragged in, the whole window grabs it and selects nothing (the dragging side
   sets the attribute on the root). */
:root[data-fx-dragging], :root[data-fx-dragging] * { cursor: grabbing !important; user-select: none !important; }

/* What follows the pointer while a ticket is dragged (see PlannerChip). */
.fx-planner-chip { position: fixed; z-index: 1000; display: flex; align-items: center; gap: 8px; max-width: 320px; padding: 6px 10px 6px 8px; border-radius: var(--aui-radius, 10px); background: var(--aui-overlay, #ffffff); box-shadow: var(--aui-shadow-popover, 0 0 0 1px rgba(0, 0, 0, 0.06), 0 18px 40px -12px rgba(0, 0, 0, 0.18)); color: var(--aui-ink, #171717); font-size: 12.5px; line-height: 18px; pointer-events: none; transform: translate(14px, 10px) rotate(-1.5deg); }
:where(.dark, [data-theme='dark']) .fx-planner-chip { background: var(--aui-overlay, #19191b); color: var(--aui-ink, #ededed); }
.fx-planner-chip > i { flex: none; width: 8px; height: 8px; border-radius: 999px; background: var(--fx-project, var(--aui-border-strong, #d4d4d8)); }
.fx-planner-chip > b { flex: none; font-weight: 600; font-family: var(--aui-font-mono, ui-monospace, SFMono-Regular, Menlo, monospace); }
.fx-planner-chip > span { min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; color: var(--aui-muted, #737373); }
.fx-planner-chip > em { flex: none; font-style: normal; font-size: 11.5px; color: var(--aui-muted, #737373); }
.fx-planner__empty > p { align-self: center; padding-left: 8px; font-size: 12.5px; }

.fx-planner__details { margin: 4px 16px 12px; padding: 12px 14px; border-radius: var(--aui-radius-lg, 12px); background: var(--fx-pl-pop); box-shadow: var(--fx-pl-shadow-pop); display: flex; flex-direction: column; gap: 8px; color: var(--fx-pl-muted); animation: fx-planner-open 160ms var(--aui-ease, cubic-bezier(0.22, 1, 0.36, 1)); }
@keyframes fx-planner-open { from { opacity: 0; transform: translateY(-4px); } }
.fx-planner__details-title { font-size: 12.5px; line-height: 18px; color: var(--fx-pl-ink); overflow-wrap: anywhere; }
.fx-planner__details-title > a { font-weight: 600; color: var(--fx-pl-ink); text-decoration: underline; text-underline-offset: 2px; text-decoration-color: var(--fx-pl-hair); }
.fx-planner__details-line { font-size: 12px; line-height: 18px; }
.fx-planner__field { display: flex; flex-direction: column; gap: 4px; font-size: 12px; }
.fx-planner__unit { display: flex; align-items: center; gap: 6px; }
.fx-planner__unit > i { font-style: normal; font-size: 12px; }
.fx-planner__unit > input { width: 84px; height: 28px; padding: 0 8px; border-radius: 8px; border: 0; box-shadow: inset 0 0 0 1px var(--fx-pl-hair); background: var(--fx-pl-card); color: var(--fx-pl-ink); font: inherit; font-variant-numeric: tabular-nums; }
.fx-planner__unit > input:focus-visible { outline: 2px solid var(--fx-pl-focus); outline-offset: 1px; }
.fx-planner__details-foot { display: flex; justify-content: flex-end; gap: 8px; padding-top: 2px; }
.fx-planner__link { font-size: 12.5px; color: var(--fx-pl-ink); text-decoration: underline; text-underline-offset: 2px; text-decoration-color: var(--fx-pl-hair); }
.fx-planner__done { height: 28px; padding: 0 12px; border-radius: var(--aui-radius, 10px); background: var(--aui-primary, #171717); color: var(--aui-on-primary, #ffffff); font-size: 12.5px; font-weight: 500; }

.fx-planner__foot { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap; padding: 10px 16px 14px; border-top: 1px solid var(--fx-pl-line); }
.fx-planner__verdict { font-size: 12.5px; line-height: 18px; color: var(--fx-pl-ink); }
.fx-planner[data-over] .fx-planner__verdict { color: var(--fx-pl-warn-ink); }
.fx-planner__foot-end { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.fx-planner__fix { height: 28px; padding: 0 12px; border-radius: var(--aui-radius, 10px); background: var(--aui-primary, #171717); color: var(--aui-on-primary, #ffffff); font-size: 12.5px; font-weight: 500; white-space: nowrap; }

@container (max-width: 520px) { .fx-planner { --fx-pl-who: 150px; } }
@media (max-width: 640px) { .fx-planner { --fx-pl-who: 128px; } .fx-planner__name > span, .fx-planner__at { display: none; } }
@media (prefers-reduced-motion: reduce) {
  .fx-planner__bar, .fx-planner__stack, .fx-planner__seg, .fx-planner__badge, .fx-planner__tools, .fx-planner__tick { transition: none; }
  .fx-planner__details, .fx-planner__ghost { animation: none; }
  .fx-planner, .fx-planner__bar--ghost { transition: none; }
}
`

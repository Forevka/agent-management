import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type DragEvent as ReactDragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'
import { IconButton } from '@/components/ui/icon-button'
import { SegmentedControl } from '@/components/ui/segmented-control'

/*
 * Canvas – a free board of cards: the owner lays things out where they think about them, draws
 * areas round what belongs together, and drops files where they mean them to be.
 *
 * affectUI has no canvas, and the app takes no outside UI library, so this is ours, to the `fx/`
 * contract: one file, styles injected beside it, colour from `--aui-*` tokens, dark mode by
 * ancestor, reduced motion honoured. It knows nothing of what a card is: the page draws each one
 * (`render`), and hears what the owner did with them (`onMove`, `onOpen`, `onRemove`,
 * `onDropFiles`).
 *
 * - Cards sit in world coordinates (pixels at zoom 1). Dragging the background pans, and so does
 *   any drag with Space held; Ctrl/⌘ and the wheel zoom around the pointer, the wheel alone pans,
 *   and the bar has −, + and Fit.
 * - A card is dragged with pointer events (captured once the drag starts, so a click on a link
 *   inside a card is still a click). A move is shown at once and reported once, when the drag
 *   ends; the page decides how often to save. Until the page's data agrees, what was moved stays
 *   where it was put.
 * - An area is a frame with a title bar: dragging the title moves it with every card in it, the
 *   corner resizes it, and a card dropped inside it belongs to it from then on.
 * - Every card takes the focus: the arrow keys move it (Shift, further), Enter or Space opens it,
 *   Delete removes it when the page allows that (it asks first).
 * - The List view shows the same cards grouped by area, and is what a narrow container gets
 *   unless the page says otherwise: a canvas is no place for a phone.
 */

export type CanvasItem = {
  id: number
  x: number
  y: number
  w: number
  h: number
  /** The area it sits in. */
  area: number | null
  /** An area: a frame that carries the cards inside it. */
  frame?: boolean
  /** How a screen reader names it ("BIOINS-6250, a ticket: …"). */
  label: string
  /** Delete removes it (the page asks first). */
  removable?: boolean
}

export type CanvasMove = { id: number; x: number; y: number; w?: number; h?: number; area: number | null }
export type CanvasPoint = { x: number; y: number }
export type CanvasView = 'canvas' | 'list'
/** What the page's own buttons may ask of the canvas: where its middle is, and to fit. */
export type CanvasTools = { center: () => CanvasPoint; fit: () => void; view: CanvasView }
export type CanvasRenderContext = { mode: CanvasView; dragging: boolean }

export type CanvasProps<T extends CanvasItem> = {
  /** Its accessible name, e.g. "Refinement board". */
  label: string
  items: T[]
  render: (item: T, ctx: CanvasRenderContext) => ReactNode
  onMove: (moves: CanvasMove[]) => void
  onOpen: (item: T) => void
  onRemove?: (item: T) => void
  /** Files dropped from the desktop, and the world point they were dropped at. */
  onDropFiles?: (files: File[], at: CanvasPoint) => void
  /** Left out: the list under a narrow container, the canvas otherwise. */
  view?: CanvasView
  onViewChange?: (view: CanvasView) => void
  /** The page's own buttons, at the start of the bar. */
  toolbar?: (tools: CanvasTools) => ReactNode
  /** What the list says in place of an empty group of loose cards. */
  looseTitle?: string
  /** Shown over an empty canvas. */
  empty?: ReactNode
  /** Read only: it pans, zooms and opens cards, and nothing moves, goes or is dropped. */
  locked?: boolean
  className?: string
}

/** Narrower than this, the canvas is the list unless the page asks for the canvas. */
const NARROW = 560
const MIN_K = 0.2
const MAX_K = 2
/** How far a press must travel before it is a drag rather than a click. */
const SLOP = 4
const MIN_FRAME = { w: 200, h: 120 }
/** A move the page's data has not caught up with is shown for this long at most. */
const HOLD_MS = 15_000

type Cam = { x: number; y: number; k: number }
type Placed = { x: number; y: number; w: number; h: number; area: number | null }
type Held = Placed & { at: number }
type Live = { kind: 'move'; ids: number[]; dx: number; dy: number } | { kind: 'resize'; id: number; w: number; h: number }
type Gesture =
  | { type: 'pan'; pointer: number; sx: number; sy: number; cx: number; cy: number }
  | { type: 'move'; pointer: number; sx: number; sy: number; ids: number[]; lead: number; moved: boolean }
  | { type: 'resize'; pointer: number; sx: number; sy: number; id: number; w0: number; h0: number; moved: boolean }

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v))
const near = (a: number, b: number) => Math.abs(a - b) < 0.5
const INTERACTIVE = 'input, textarea, select, button, a, [contenteditable="true"], [data-canvas-skip]'

/** The area whose frame holds a point: the smallest one, so an area drawn inside another wins. */
export function areaAt(items: readonly CanvasItem[], x: number, y: number, except?: number): number | null {
  let best: CanvasItem | null = null
  for (const i of items) {
    if (!i.frame || i.id === except) continue
    if (x >= i.x && x <= i.x + i.w && y >= i.y && y <= i.y + i.h) {
      if (!best || i.w * i.h < best.w * best.h) best = i
    }
  }
  return best ? best.id : null
}

export function Canvas<T extends CanvasItem>({
  label,
  items,
  render,
  onMove,
  onOpen,
  onRemove,
  onDropFiles,
  view,
  onViewChange,
  toolbar,
  looseTitle = 'Not in an area',
  empty,
  locked,
  className,
}: CanvasProps<T>) {
  const rootRef = useRef<HTMLDivElement>(null)
  const portRef = useRef<HTMLDivElement>(null)
  const helpId = useId()
  const [cam, setCam] = useState<Cam>({ x: 40, y: 40, k: 1 })
  const camRef = useRef(cam)
  camRef.current = cam
  const [held, setHeld] = useState<Map<number, Held>>(() => new Map())
  const [live, setLive] = useState<Live | null>(null)
  const gesture = useRef<Gesture | null>(null)
  const swallowClick = useRef(false)
  const [space, setSpace] = useState(false)
  const [panning, setPanning] = useState(false)
  const hovering = useRef(false)
  const [dropping, setDropping] = useState(false)
  const [width, setWidth] = useState<number | null>(null)
  const fitted = useRef(false)

  const shown: CanvasView = view ?? (width !== null && width < NARROW ? 'list' : 'canvas')

  // Where each card is now: the page's data, or a move it has not caught up with yet.
  const placed = useMemo(
    () => items.map((i) => (held.has(i.id) ? { ...i, ...held.get(i.id)! } : i)),
    [items, held],
  )
  const placedRef = useRef(placed)
  placedRef.current = placed

  // A held move is let go once the page's data agrees with it, or after a while (a save the
  // server refused must not keep a card somewhere it is not).
  useEffect(() => {
    setHeld((prev) => {
      if (!prev.size) return prev
      const next = new Map(prev)
      let changed = false
      for (const [id, p] of prev) {
        const i = items.find((x) => x.id === id)
        const agrees = i && near(i.x, p.x) && near(i.y, p.y) && near(i.w, p.w) && near(i.h, p.h) && i.area === p.area
        if (!i || agrees || Date.now() - p.at > HOLD_MS) {
          next.delete(id)
          changed = true
        }
      }
      return changed ? next : prev
    })
  }, [items])

  // The container's width decides the default view.
  useEffect(() => {
    const el = rootRef.current
    if (!el) return
    const ro = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const fit = useCallback(() => {
    const port = portRef.current
    const list = placedRef.current
    if (!port) return
    const { width: pw, height: ph } = port.getBoundingClientRect()
    if (!list.length || pw === 0 || ph === 0) {
      setCam({ x: 40, y: 40, k: 1 })
      return
    }
    const minX = Math.min(...list.map((i) => i.x))
    const minY = Math.min(...list.map((i) => i.y))
    const maxX = Math.max(...list.map((i) => i.x + i.w))
    const maxY = Math.max(...list.map((i) => i.y + i.h))
    const pad = 48
    const k = clamp(Math.min((pw - pad * 2) / Math.max(1, maxX - minX), (ph - pad * 2) / Math.max(1, maxY - minY)), MIN_K, 1)
    setCam({ k, x: (pw - (maxX - minX) * k) / 2 - minX * k, y: (ph - (maxY - minY) * k) / 2 - minY * k })
  }, [])

  // The first time there is something to show, it is all shown.
  useEffect(() => {
    if (fitted.current || shown !== 'canvas' || !items.length) return
    fitted.current = true
    fit()
  }, [items.length, shown, fit])

  const toWorld = useCallback((clientX: number, clientY: number): CanvasPoint => {
    const r = portRef.current?.getBoundingClientRect()
    const c = camRef.current
    return { x: (clientX - (r?.left ?? 0) - c.x) / c.k, y: (clientY - (r?.top ?? 0) - c.y) / c.k }
  }, [])

  const center = useCallback((): CanvasPoint => {
    const r = portRef.current?.getBoundingClientRect()
    if (r && r.width > 0) return toWorld(r.left + r.width / 2, r.top + r.height / 2)
    // The list: right of everything there is, so a new card lands somewhere empty.
    const list = placedRef.current
    if (!list.length) return { x: 40, y: 40 }
    return { x: Math.max(...list.map((i) => i.x + i.w)) + 40, y: Math.min(...list.map((i) => i.y)) }
  }, [toWorld])

  const zoomAt = useCallback((k: number, px: number, py: number) => {
    setCam((c) => {
      const nk = clamp(k, MIN_K, MAX_K)
      const wx = (px - c.x) / c.k
      const wy = (py - c.y) / c.k
      return { k: nk, x: px - wx * nk, y: py - wy * nk }
    })
  }, [])

  const zoomBy = (f: number) => {
    const r = portRef.current?.getBoundingClientRect()
    zoomAt(camRef.current.k * f, (r?.width ?? 0) / 2, (r?.height ?? 0) / 2)
  }

  // The wheel belongs to the canvas: it pans, and zooms with Ctrl/⌘ (a pinch on a trackpad arrives
  // as a wheel with Ctrl). Native and not passive, or the page would scroll and zoom as well.
  useEffect(() => {
    const port = portRef.current
    if (!port) return
    const wheel = (e: WheelEvent) => {
      e.preventDefault()
      if (e.ctrlKey || e.metaKey) {
        const r = port.getBoundingClientRect()
        zoomAt(camRef.current.k * Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top)
      } else {
        const dx = e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX
        const dy = e.shiftKey && !e.deltaX ? 0 : e.deltaY
        setCam((c) => ({ ...c, x: c.x - dx, y: c.y - dy }))
      }
    }
    port.addEventListener('wheel', wheel, { passive: false })
    return () => port.removeEventListener('wheel', wheel)
  }, [shown, zoomAt])

  // Space held over the canvas turns any drag into a pan, as in every drawing tool.
  useEffect(() => {
    const editing = (t: EventTarget | null) => t instanceof Element && !!t.closest('input, textarea, select, [contenteditable="true"]')
    const down = (e: KeyboardEvent) => {
      if (e.code !== 'Space' || e.defaultPrevented || !hovering.current || editing(e.target)) return
      e.preventDefault()
      setSpace(true)
    }
    const up = (e: KeyboardEvent) => e.code === 'Space' && setSpace(false)
    const off = () => setSpace(false)
    window.addEventListener('keydown', down)
    window.addEventListener('keyup', up)
    window.addEventListener('blur', off)
    return () => {
      window.removeEventListener('keydown', down)
      window.removeEventListener('keyup', up)
      window.removeEventListener('blur', off)
    }
  }, [])

  /** The ids a drag of `id` carries: an area takes every card in it along. */
  const carried = (id: number): number[] => {
    const it = placedRef.current.find((i) => i.id === id)
    if (!it?.frame) return [id]
    return [id, ...placedRef.current.filter((i) => i.area === id && !i.frame).map((i) => i.id)]
  }

  /** Puts the moved cards where they now are, and tells the page once. */
  const commit = (ids: number[], dx: number, dy: number, lead: number) => {
    const list = placedRef.current
    const moves: CanvasMove[] = []
    for (const id of ids) {
      const it = list.find((i) => i.id === id)
      if (!it) continue
      const x = Math.round(it.x + dx)
      const y = Math.round(it.y + dy)
      // The card dropped decides its area by where its middle is; what an area carries keeps its own.
      const area = id === lead && !it.frame ? areaAt(list, x + it.w / 2, y + it.h / 2, id) : it.area
      moves.push({ id, x, y, area })
    }
    if (!moves.length) return
    setHeld((prev) => {
      const next = new Map(prev)
      for (const m of moves) {
        const it = list.find((i) => i.id === m.id)!
        next.set(m.id, { x: m.x, y: m.y, w: it.w, h: it.h, area: m.area, at: Date.now() })
      }
      return next
    })
    onMove(moves)
  }

  const commitSize = (id: number, w: number, h: number) => {
    const it = placedRef.current.find((i) => i.id === id)
    if (!it) return
    const size = { w: Math.round(w), h: Math.round(h) }
    setHeld((prev) => new Map(prev).set(id, { x: it.x, y: it.y, ...size, area: it.area, at: Date.now() }))
    onMove([{ id, x: it.x, y: it.y, ...size, area: it.area }])
  }

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (gesture.current) return
    const panButton = e.button === 1 || (e.button === 0 && space)
    if (e.button !== 0 && !panButton) return
    const target = e.target as Element
    const node = target.closest<HTMLElement>('[data-canvas-item]')
    const part = target.closest<HTMLElement>('[data-canvas-part]')?.dataset.canvasPart
    const start = { pointer: e.pointerId, sx: e.clientX, sy: e.clientY }
    if (panButton || !node || part === 'body') {
      gesture.current = { type: 'pan', ...start, cx: camRef.current.x, cy: camRef.current.y }
      e.currentTarget.setPointerCapture(e.pointerId)
      setPanning(true)
      return
    }
    // Locked, a press on a card is a click on it, never a move.
    if (locked) return
    // A link, a button or a field inside a card is the card's own business.
    if (part !== 'resize' && target.closest(INTERACTIVE) && node.contains(target.closest(INTERACTIVE))) return
    const id = Number(node.dataset.canvasItem)
    const it = placedRef.current.find((i) => i.id === id)
    if (!it) return
    if (part === 'resize' && it.frame) {
      gesture.current = { type: 'resize', ...start, id, w0: it.w, h0: it.h, moved: false }
      e.currentTarget.setPointerCapture(e.pointerId)
      e.preventDefault()
      return
    }
    gesture.current = { type: 'move', ...start, ids: carried(id), lead: id, moved: false }
  }

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const g = gesture.current
    if (!g || g.pointer !== e.pointerId) return
    const k = camRef.current.k
    if (g.type === 'pan') {
      setCam((c) => ({ ...c, x: g.cx + (e.clientX - g.sx), y: g.cy + (e.clientY - g.sy) }))
      return
    }
    if (!g.moved && Math.hypot(e.clientX - g.sx, e.clientY - g.sy) < SLOP) return
    if (!g.moved) {
      g.moved = true
      // Captured only now: before this the press may still be a click on something in the card.
      e.currentTarget.setPointerCapture(e.pointerId)
    }
    const dx = (e.clientX - g.sx) / k
    const dy = (e.clientY - g.sy) / k
    if (g.type === 'move') setLive({ kind: 'move', ids: g.ids, dx, dy })
    else setLive({ kind: 'resize', id: g.id, w: Math.max(MIN_FRAME.w, g.w0 + dx), h: Math.max(MIN_FRAME.h, g.h0 + dy) })
  }

  const endGesture = (e: ReactPointerEvent<HTMLDivElement>, cancelled: boolean) => {
    const g = gesture.current
    if (!g || g.pointer !== e.pointerId) return
    gesture.current = null
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId)
    setLive(null)
    setPanning(false)
    if (g.type === 'pan' || !g.moved) return
    // The click that follows a drag is not a click on the card.
    swallowClick.current = true
    window.setTimeout(() => (swallowClick.current = false), 0)
    if (cancelled) return
    const k = camRef.current.k
    const dx = (e.clientX - g.sx) / k
    const dy = (e.clientY - g.sy) / k
    if (g.type === 'move') commit(g.ids, dx, dy, g.lead)
    else commitSize(g.id, Math.max(MIN_FRAME.w, g.w0 + dx), Math.max(MIN_FRAME.h, g.h0 + dy))
  }

  const onItemKey = (e: ReactKeyboardEvent<HTMLElement>, it: T) => {
    if (e.target !== e.currentTarget) return
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      onOpen(it)
      return
    }
    if ((e.key === 'Delete' || e.key === 'Backspace') && it.removable && onRemove && !locked) {
      e.preventDefault()
      onRemove(it)
      return
    }
    if (shown !== 'canvas' || locked) return
    const step = e.shiftKey ? 40 : 8
    const d: Record<string, [number, number]> = {
      ArrowLeft: [-step, 0],
      ArrowRight: [step, 0],
      ArrowUp: [0, -step],
      ArrowDown: [0, step],
    }
    const by = d[e.key]
    if (!by) return
    e.preventDefault()
    commit(carried(it.id), by[0], by[1], it.id)
  }

  const onItemClick = (e: ReactMouseEvent<HTMLElement>, it: T) => {
    if (swallowClick.current) return
    const target = e.target as Element
    if (target.closest(INTERACTIVE) && e.currentTarget.contains(target.closest(INTERACTIVE))) return
    // An area opens from its title; a click on its body is a click on the canvas.
    if (it.frame && !target.closest('[data-canvas-part="title"]')) return
    onOpen(it)
  }

  const hasFiles = (e: ReactDragEvent) => !!onDropFiles && !locked && Array.from(e.dataTransfer.types).includes('Files')
  const onDragOver = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!hasFiles(e)) return
    e.preventDefault()
    e.dataTransfer.dropEffect = 'copy'
    if (!dropping) setDropping(true)
  }
  const onDragLeave = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropping(false)
  }
  const onDrop = (e: ReactDragEvent<HTMLDivElement>) => {
    if (!hasFiles(e)) return
    e.preventDefault()
    setDropping(false)
    const files = Array.from(e.dataTransfer.files)
    if (files.length) onDropFiles?.(files, toWorld(e.clientX, e.clientY))
  }

  /** Where an item is drawn this moment: placed, plus the drag in progress. */
  const at = (it: T): Placed => {
    if (live?.kind === 'move' && live.ids.includes(it.id)) return { ...it, x: it.x + live.dx, y: it.y + live.dy }
    if (live?.kind === 'resize' && live.id === it.id) return { ...it, w: live.w, h: live.h }
    return it
  }
  const dragging = (it: T) => (live?.kind === 'move' && live.ids.includes(it.id)) || (live?.kind === 'resize' && live.id === it.id)

  const frames = placed.filter((i) => i.frame)
  const cards = placed.filter((i) => !i.frame)
  const tools: CanvasTools = { center, fit, view: shown }

  return (
    <div ref={rootRef} className={['fx-canvas', className].filter(Boolean).join(' ')} data-view={shown}>
      <style href="fx-canvas" precedence="default">
        {css}
      </style>
      <div className="fx-canvas__bar" role="toolbar" aria-label={`${label}: tools`}>
        <div className="fx-canvas__tools">{toolbar?.(tools)}</div>
        <div className="fx-canvas__controls">
          {shown === 'canvas' && (
            <div className="fx-canvas__zoom" role="group" aria-label="Zoom">
              <IconButton size="sm" icon={<MinusGlyph />} label="Zoom out" onClick={() => zoomBy(1 / 1.25)} />
              <button
                type="button"
                className="fx-canvas__pct"
                title="Back to 100%"
                aria-label={`Zoom ${Math.round(cam.k * 100)}%, back to 100%`}
                onClick={() => {
                  const r = portRef.current?.getBoundingClientRect()
                  zoomAt(1, (r?.width ?? 0) / 2, (r?.height ?? 0) / 2)
                }}
              >
                {Math.round(cam.k * 100)}%
              </button>
              <IconButton size="sm" icon={<PlusGlyph />} label="Zoom in" onClick={() => zoomBy(1.25)} />
              <IconButton size="sm" icon={<FitGlyph />} label="Fit everything in view" onClick={fit} />
            </div>
          )}
          <SegmentedControl<CanvasView>
            size="sm"
            aria-label="View"
            value={shown}
            onChange={(v) => {
              if (v === 'canvas') fitted.current = false
              onViewChange?.(v)
            }}
            options={[
              { value: 'canvas', label: 'Canvas' },
              { value: 'list', label: 'List' },
            ]}
          />
        </div>
      </div>

      {shown === 'canvas' ? (
        <div
          ref={portRef}
          className="fx-canvas__port"
          role="region"
          aria-label={label}
          aria-describedby={helpId}
          data-space={space || undefined}
          data-panning={panning || undefined}
          data-dropping={dropping || undefined}
          data-locked={locked || undefined}
          style={{
            ['--fx-canvas-x' as string]: `${cam.x}px`,
            ['--fx-canvas-y' as string]: `${cam.y}px`,
            ['--fx-canvas-k' as string]: String(cam.k),
          }}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={(e) => endGesture(e, false)}
          onPointerCancel={(e) => endGesture(e, true)}
          onPointerEnter={() => (hovering.current = true)}
          onPointerLeave={() => (hovering.current = false)}
          onDragOver={onDragOver}
          onDragLeave={onDragLeave}
          onDrop={onDrop}
        >
          <p id={helpId} className="fx-canvas__help">
            Drag a card to move it, or its area's title to move the area with everything in it. Arrow keys move the
            focused card, Shift for a bigger step; Enter opens it; Delete removes a note or an area. Drag the
            background, or hold Space, to pan; Ctrl and the wheel zoom.
          </p>
          <div className="fx-canvas__world">
            {frames.map((it) => {
              const p = at(it)
              return (
                <div
                  key={it.id}
                  className="fx-canvas__frame"
                  data-canvas-item={it.id}
                  data-dragging={dragging(it) || undefined}
                  tabIndex={0}
                  role="group"
                  aria-roledescription="area"
                  aria-label={it.label}
                  style={{ left: p.x, top: p.y, width: p.w, height: p.h }}
                  onKeyDown={(e) => onItemKey(e, it)}
                  onClick={(e) => onItemClick(e, it)}
                >
                  <div className="fx-canvas__frame-title" data-canvas-part="title">
                    {render(it, { mode: 'canvas', dragging: dragging(it) })}
                  </div>
                  <div className="fx-canvas__frame-body" data-canvas-part="body" />
                  <span className="fx-canvas__resize" data-canvas-part="resize" aria-hidden="true" title="Drag to resize" />
                </div>
              )
            })}
            {cards.map((it) => {
              const p = at(it)
              return (
                <div
                  key={it.id}
                  className="fx-canvas__card"
                  data-canvas-item={it.id}
                  data-dragging={dragging(it) || undefined}
                  tabIndex={0}
                  role="group"
                  aria-roledescription="card"
                  aria-label={it.label}
                  style={{ left: p.x, top: p.y, width: p.w, height: p.h }}
                  onKeyDown={(e) => onItemKey(e, it)}
                  onClick={(e) => onItemClick(e, it)}
                >
                  {render(it, { mode: 'canvas', dragging: dragging(it) })}
                </div>
              )
            })}
          </div>
          {!items.length && empty && <div className="fx-canvas__empty">{empty}</div>}
          {dropping && <div className="fx-canvas__drop">Drop to add the file here</div>}
        </div>
      ) : (
        <CanvasList
          label={label}
          frames={frames}
          cards={cards}
          looseTitle={looseTitle}
          render={render}
          onKey={onItemKey}
          onOpen={onOpen}
          empty={empty}
        />
      )}
    </div>
  )
}

/** The same cards as a list, grouped by area, in reading order (top to bottom, then left to right). */
function CanvasList<T extends CanvasItem>({
  label,
  frames,
  cards,
  looseTitle,
  render,
  onKey,
  onOpen,
  empty,
}: {
  label: string
  frames: T[]
  cards: T[]
  looseTitle: string
  render: (item: T, ctx: CanvasRenderContext) => ReactNode
  onKey: (e: ReactKeyboardEvent<HTMLElement>, it: T) => void
  onOpen: (it: T) => void
  empty?: ReactNode
}) {
  const order = (a: CanvasItem, b: CanvasItem) => a.y - b.y || a.x - b.x
  const known = new Set(frames.map((f) => f.id))
  const groups: { frame: T | null; cards: T[] }[] = [
    ...[...frames].sort(order).map((f) => ({ frame: f, cards: cards.filter((c) => c.area === f.id).sort(order) })),
    { frame: null, cards: cards.filter((c) => c.area === null || !known.has(c.area)).sort(order) },
  ]
  const open = (e: ReactMouseEvent<HTMLElement>, it: T) => {
    const target = e.target as Element
    if (target.closest(INTERACTIVE) && e.currentTarget.contains(target.closest(INTERACTIVE))) return
    onOpen(it)
  }
  if (!frames.length && !cards.length) return <div className="fx-canvas__list">{empty}</div>
  return (
    <div className="fx-canvas__list" role="region" aria-label={`${label}, as a list`}>
      {groups
        .filter((g) => g.frame || g.cards.length)
        .map((g) => (
          <section key={g.frame?.id ?? 'loose'} className="fx-canvas__group">
            {g.frame ? (
              <div
                className="fx-canvas__group-head"
                tabIndex={0}
                role="group"
                aria-roledescription="area"
                aria-label={g.frame.label}
                onKeyDown={(e) => onKey(e, g.frame!)}
                onClick={(e) => open(e, g.frame!)}
              >
                {render(g.frame, { mode: 'list', dragging: false })}
              </div>
            ) : (
              <h3 className="fx-canvas__group-loose">{looseTitle}</h3>
            )}
            <ul className="fx-canvas__rows">
              {g.cards.map((c) => (
                <li
                  key={c.id}
                  className="fx-canvas__row"
                  tabIndex={0}
                  aria-label={c.label}
                  onKeyDown={(e) => onKey(e, c)}
                  onClick={(e) => open(e, c)}
                >
                  {render(c, { mode: 'list', dragging: false })}
                </li>
              ))}
              {!g.cards.length && <li className="fx-canvas__none">Nothing in it yet.</li>}
            </ul>
          </section>
        ))}
    </div>
  )
}

const Glyph = ({ d }: { d: string }) => (
  <svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
    <path d={d} />
  </svg>
)
const MinusGlyph = () => <Glyph d="M3.5 8h9" />
const PlusGlyph = () => <Glyph d="M8 3.5v9M3.5 8h9" />
const FitGlyph = () => <Glyph d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" />

const css = /* css */ `
.fx-canvas {
  --fx-canvas-ink: var(--aui-ink, #171717);
  --fx-canvas-muted: var(--aui-muted, #737373);
  --fx-canvas-line: var(--aui-border, #e5e5e5);
  --fx-canvas-line-strong: var(--aui-border-strong, #d4d4d8);
  --fx-canvas-surface: var(--aui-surface, #ffffff);
  --fx-canvas-ground: var(--aui-subtle, #f0f0f0);
  --fx-canvas-dot: color-mix(in srgb, var(--aui-ink, #171717) 14%, transparent);
  --fx-canvas-frame: color-mix(in srgb, var(--aui-ink, #171717) 3%, transparent);
  --fx-canvas-focus: var(--aui-focus, rgba(0, 96, 226, 0.7));
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  height: 100%;
  color: var(--fx-canvas-ink);
  font-size: 13px;
  line-height: 18px;
}
:where(.dark, [data-theme="dark"]) .fx-canvas {
  --fx-canvas-ink: var(--aui-ink, #ededed);
  --fx-canvas-muted: var(--aui-muted, #8b8b92);
  --fx-canvas-line: var(--aui-border, #2a2a2e);
  --fx-canvas-line-strong: var(--aui-border-strong, #3a3a40);
  --fx-canvas-surface: var(--aui-surface, #19191b);
  --fx-canvas-ground: var(--aui-subtle, #111113);
  --fx-canvas-dot: color-mix(in srgb, var(--aui-ink, #ededed) 16%, transparent);
  --fx-canvas-frame: color-mix(in srgb, var(--aui-ink, #ededed) 4%, transparent);
}
.fx-canvas *, .fx-canvas *::before, .fx-canvas *::after { box-sizing: border-box; }
.fx-canvas__bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
  padding: 8px 10px;
  border-bottom: 1px solid var(--fx-canvas-line);
}
.fx-canvas__tools, .fx-canvas__controls, .fx-canvas__zoom { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; min-width: 0; }
.fx-canvas__zoom { gap: 2px; }
.fx-canvas__pct {
  min-width: 48px;
  height: 28px;
  padding: 0 6px;
  border: 0;
  border-radius: 8px;
  background: none;
  color: var(--fx-canvas-muted);
  font: inherit;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  cursor: pointer;
}
.fx-canvas__pct:hover { background: var(--fx-canvas-ground); color: var(--fx-canvas-ink); }
.fx-canvas__pct:focus-visible { outline: 2px solid var(--fx-canvas-focus); outline-offset: 1px; }

.fx-canvas__port {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow: hidden;
  touch-action: none;
  cursor: default;
  background-color: var(--fx-canvas-ground);
  background-image: radial-gradient(var(--fx-canvas-dot) 1px, transparent 1.2px);
  background-size: calc(24px * var(--fx-canvas-k, 1)) calc(24px * var(--fx-canvas-k, 1));
  background-position: var(--fx-canvas-x, 0) var(--fx-canvas-y, 0);
  outline: none;
}
.fx-canvas__port[data-space] { cursor: grab; }
.fx-canvas__port[data-panning] { cursor: grabbing; }
.fx-canvas__port[data-dropping] { box-shadow: inset 0 0 0 2px var(--fx-canvas-focus); }
.fx-canvas__help {
  position: absolute;
  width: 1px;
  height: 1px;
  margin: -1px;
  overflow: hidden;
  clip: rect(0 0 0 0);
  white-space: nowrap;
}
.fx-canvas__world {
  position: absolute;
  left: 0;
  top: 0;
  width: 0;
  height: 0;
  transform-origin: 0 0;
  transform: translate(var(--fx-canvas-x, 0), var(--fx-canvas-y, 0)) scale(var(--fx-canvas-k, 1));
}
.fx-canvas__card, .fx-canvas__frame { position: absolute; user-select: none; -webkit-user-select: none; }
.fx-canvas__card {
  z-index: 2;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border-radius: var(--aui-radius, 10px);
  cursor: grab;
  transition: box-shadow 140ms ease, transform 140ms var(--aui-ease, ease);
}
.fx-canvas__card:focus-visible, .fx-canvas__frame:focus-visible {
  outline: 2px solid var(--fx-canvas-focus);
  outline-offset: 2px;
}
.fx-canvas__card[data-dragging] {
  z-index: 4;
  cursor: grabbing;
  transform: scale(1.015);
  box-shadow: var(--aui-shadow-popover, 0 12px 32px rgba(0, 0, 0, 0.12));
}
.fx-canvas__frame {
  z-index: 1;
  display: flex;
  flex-direction: column;
  border: 1px dashed var(--fx-canvas-line-strong);
  border-radius: calc(var(--aui-radius, 10px) + 4px);
  background: var(--fx-canvas-frame);
}
.fx-canvas__frame[data-dragging] { z-index: 3; border-style: solid; }
.fx-canvas__frame-title {
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 34px;
  padding: 6px 12px;
  border-bottom: 1px dashed var(--fx-canvas-line-strong);
  cursor: grab;
}
.fx-canvas__frame[data-dragging] .fx-canvas__frame-title { cursor: grabbing; }
.fx-canvas__port[data-locked] :is(.fx-canvas__card, .fx-canvas__frame-title) { cursor: pointer; }
.fx-canvas__port[data-locked] .fx-canvas__resize { display: none; }
.fx-canvas__frame-body { flex: 1; min-height: 0; }
.fx-canvas__resize {
  position: absolute;
  right: 2px;
  bottom: 2px;
  width: 14px;
  height: 14px;
  cursor: nwse-resize;
  border-right: 2px solid var(--fx-canvas-line-strong);
  border-bottom: 2px solid var(--fx-canvas-line-strong);
  border-bottom-right-radius: 6px;
}
.fx-canvas__frame:hover .fx-canvas__resize { border-color: var(--fx-canvas-muted); }
.fx-canvas__empty {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  padding: 24px;
  text-align: center;
  color: var(--fx-canvas-muted);
  pointer-events: none;
}
.fx-canvas__drop {
  position: absolute;
  left: 50%;
  top: 14px;
  transform: translateX(-50%);
  padding: 6px 12px;
  border-radius: 999px;
  background: var(--aui-primary, #171717);
  color: var(--aui-on-primary, #ffffff);
  font-size: 12.5px;
  pointer-events: none;
}

.fx-canvas__list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 12px;
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.fx-canvas__group { display: flex; flex-direction: column; gap: 6px; }
.fx-canvas__group-head { display: flex; align-items: center; gap: 8px; padding: 2px 4px; border-radius: 8px; cursor: pointer; }
.fx-canvas__group-loose { margin: 0; padding: 2px 4px; font-size: 12.5px; font-weight: 500; color: var(--fx-canvas-muted); }
.fx-canvas__rows { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
.fx-canvas__row {
  border-radius: var(--aui-radius, 10px);
  cursor: pointer;
}
.fx-canvas__row:focus-visible, .fx-canvas__group-head:focus-visible { outline: 2px solid var(--fx-canvas-focus); outline-offset: 2px; }
.fx-canvas__none { padding: 2px 4px; font-size: 12.5px; color: var(--fx-canvas-muted); }

@media (prefers-reduced-motion: reduce) {
  .fx-canvas__card { transition: none; }
  .fx-canvas__card[data-dragging] { transform: none; }
}
`

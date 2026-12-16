import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Link, useLocation, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { SegmentedControl } from '@/components/ui/segmented-control'
import { Spinner } from '@/components/ui/spinner'
import { TextArea } from '@/components/ui/text-area'
import { TextField } from '@/components/ui/text-field'
import { useViewLink } from '@/components/fx/attachment-viewer'
import { uploadFile } from '@/components/fx/attachments'
import { Canvas, areaAt, type CanvasItem, type CanvasMove, type CanvasPoint, type CanvasView } from '@/components/fx/canvas'
import { ArrowLeftIcon, ExternalIcon, FileIcon } from '@/components/fx/icons'
import { Heading, Page, Row, Stack, Text } from '@/components/fx/layout'
import { MentionInput, type Mention } from '@/components/fx/mention-input'
import { Note } from '@/components/fx/note'
import { Questionnaire } from '@/components/fx/questionnaire'
import { RefCode, RefText } from '@/components/fx/refs'
import { Sheet } from '@/components/fx/sheet'
import { Facts } from '@/components/fx/table'
import * as api from '../api'
import type { Decision, Refine as RefineT, RefineCard } from '../api'
import { ErrorNote, Loaded, When, useApi } from '../ui'
import { Description } from './Roadmap'

/*
 * A refinement board (see the orchestrator's `refine`): where the owner and a feature owner (or
 * any task's agent, once asked for) build the context of a piece of work before the agent asks
 * anything. The canvas in the middle holds the work's tickets, files, questions and decisions as
 * cards, with the owner's notes and areas; the dock on the right is the chat with the agent, the
 * round's questionnaire and the decisions so far. Start refinement hands the agent the board and
 * it answers with one questionnaire, whose answers become decisions.
 *
 * Everything on it but the owner's own notes and messages is someone else's text (Jira's, an
 * agent's, a file's name), shown as text; codes in it are links.
 */

type Tab = 'chat' | 'questions' | 'decisions'
const TABS: Tab[] = ['chat', 'questions', 'decisions']

/** A card being written that is not on the server yet: a new note, or a new area's title. */
type Draft = { kind: 'note' | 'area'; x: number; y: number; w: number; h: number; area: number | null; text: string }
const DRAFT_ID = -1

type BoardItem = CanvasItem & { card: RefineCard | null }

const KIND_WORD: Record<string, string> = {
  ticket: 'ticket',
  attachment: 'file',
  item: 'question',
  decision: 'decision',
  note: 'note',
  area: 'area',
}

/** How a moved card is saved: every move within this long goes in one request. */
const SAVE_MS = 400
/** How often the board is read again: often while the agent works or a round runs. */
const FAST_MS = 4000
const SLOW_MS = 20_000

const NOTE_SIZE = { w: 220, h: 160 }
const AREA_SIZE = { w: 520, h: 360 }

/** What a note is called in a list: its first line. */
const firstLine = (s: string | null) => (s ?? '').split('\n').find((l) => l.trim())?.trim() ?? ''

/** Keyed by the task, so nothing written on one board carries over to the next. */
export default function Refine() {
  const { id = '' } = useParams()
  return <RefinePage key={id} id={id} />
}

function RefinePage({ id }: { id: string }) {
  const path = `/api/refine/${encodeURIComponent(id)}`
  const [fast, setFast] = useState(false)
  const state = useApi<RefineT>(path, fast ? FAST_MS : SLOW_MS)
  const d = state.data
  const last = d?.rounds[d.rounds.length - 1]
  // A round is under way while its agent works on it: one that ended its turn without a
  // questionnaire (nothing to ask, or it failed) leaves Start to the owner again.
  // The first two minutes count too: the agent's turn may not show yet (its text still on the way).
  const fresh = !!last && Date.now() - new Date(last.started_at).getTime() < 120_000
  const refining =
    !!d && d.board?.state === 'open' && (d.task.working || fresh) && !!last && last.item === null && last.finished_at === null
  useEffect(() => {
    setFast(!!d && (d.task.working || refining))
  }, [d, refining])
  return (
    <Page fill wide className="fx-refine-page">
      <style href="fx-refine" precedence="default">
        {css}
      </style>
      <Loaded state={state}>{(r) => <Board r={r} path={path} reload={state.reload} refining={refining} />}</Loaded>
    </Page>
  )
}

function Board({ r, path, reload, refining }: { r: RefineT; path: string; reload: () => Promise<void>; refining: boolean }) {
  const navigate = useNavigate()
  const { pathname } = useLocation()
  const [params, setParams] = useSearchParams()
  const viewLink = useViewLink()
  const feature = pathname.startsWith('/features/')
  const back = feature ? `/features/${encodeURIComponent(r.task.id)}` : `/tasks/${encodeURIComponent(r.task.id)}`
  const attachPath = `/api/tasks/${encodeURIComponent(r.task.id)}/attachments`
  const open = r.board?.state === 'open'

  const tab: Tab = TABS.includes(params.get('tab') as Tab) ? (params.get('tab') as Tab) : 'chat'
  const viewParam = params.get('view')
  const view: CanvasView | undefined = viewParam === 'list' || viewParam === 'canvas' ? viewParam : undefined
  const setParam = (key: string, value: string | null) => {
    const next = new URLSearchParams(params)
    if (value === null) next.delete(key)
    else next.set(key, value)
    setParams(next, { replace: true })
  }

  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [said, setSaid] = useState<string | null>(null)
  // What the last action said is shown for a moment, not for good: it takes room from the board.
  useEffect(() => {
    if (!said) return
    const t = window.setTimeout(() => setSaid(null), 5000)
    return () => window.clearTimeout(t)
  }, [said])
  const [draft, setDraft] = useState<Draft | null>(null)
  const [editing, setEditing] = useState<number | null>(null)
  const [inspect, setInspect] = useState<RefineCard | null>(null)
  const [changing, setChanging] = useState<Decision | null>(null)
  const [uploading, setUploading] = useState<string | null>(null)
  const fileInput = useRef<HTMLInputElement>(null)
  const uploadAt = useRef<CanvasPoint>({ x: 40, y: 40 })

  /** One board action: its answer shown, the board read again. */
  const run = async (op: string, body: Record<string, unknown> = {}): Promise<Record<string, unknown> | null> => {
    setBusy(op)
    setError(null)
    try {
      const res = await api.act<Record<string, unknown>>(path, op, body)
      if (typeof res.done === 'string') setSaid(res.done)
      await reload()
      return res
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
      return null
    } finally {
      setBusy(null)
    }
  }

  // Moves are saved together a moment after the last one, so a drag or a run of arrow keys is
  // one request.
  const pending = useRef(new Map<number, CanvasMove>())
  const timer = useRef(0)
  const flush = async () => {
    window.clearTimeout(timer.current)
    const cards = [...pending.current.values()]
    pending.current.clear()
    if (!cards.length) return
    try {
      await api.act(path, 'move', { cards })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    }
    await reload()
  }
  const flushRef = useRef(flush)
  flushRef.current = flush
  useEffect(() => () => {
    void flushRef.current()
  }, [])

  const onMove = (moves: CanvasMove[]) => {
    for (const m of moves) {
      if (m.id === DRAFT_ID) {
        setDraft((dr) => (dr ? { ...dr, x: m.x, y: m.y, area: dr.kind === 'note' ? m.area : null } : dr))
        continue
      }
      pending.current.set(m.id, { ...pending.current.get(m.id), ...m })
    }
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => void flushRef.current(), SAVE_MS)
  }

  const items: BoardItem[] = r.cards.map((c) => ({
    id: c.id,
    x: c.x,
    y: c.y,
    w: c.w,
    h: c.h,
    area: c.area,
    frame: c.kind === 'area',
    label: `${c.ref ?? KIND_WORD[c.kind] ?? c.kind}: ${c.kind === 'note' ? firstLine(c.body) || 'empty note' : c.title}`,
    removable: open && (c.kind === 'note' || c.kind === 'area'),
    card: c,
  }))
  if (draft) {
    items.push({ id: DRAFT_ID, x: draft.x, y: draft.y, w: draft.w, h: draft.h, area: draft.area, frame: draft.kind === 'area', label: `New ${draft.kind}`, card: null })
  }

  const newDraft = (kind: 'note' | 'area', at: CanvasPoint) => {
    const size = kind === 'note' ? NOTE_SIZE : AREA_SIZE
    const x = Math.round(at.x - size.w / 2)
    const y = Math.round(at.y - size.h / 2)
    setEditing(null)
    setDraft({ kind, x, y, ...size, area: kind === 'note' ? areaAt(items, at.x, at.y) : null, text: '' })
  }

  const saveDraft = async (text: string) => {
    if (!draft) return
    const t = text.trim()
    if (!t) {
      setDraft(null)
      return
    }
    const ok =
      draft.kind === 'note'
        ? await run('note', { text: t, x: draft.x, y: draft.y, ...(draft.area !== null ? { area: draft.area } : {}) })
        : await run('area', { title: t, x: draft.x, y: draft.y, w: draft.w, h: draft.h })
    if (ok) setDraft(null)
  }

  const saveEdit = async (c: RefineCard, text: string) => {
    const t = text.trim()
    if (!t || t === (c.kind === 'note' ? (c.body ?? '').trim() : c.title.trim())) {
      setEditing(null)
      return
    }
    const ok = c.kind === 'note' ? await run('note', { id: c.id, text: t }) : await run('area', { id: c.id, title: t })
    if (ok) setEditing(null)
  }

  const remove = (it: BoardItem) => {
    const c = it.card
    if (!c) return
    const ask =
      c.kind === 'area'
        ? `Remove the area “${c.title}”? The cards in it stay on the board.`
        : `Remove this note${firstLine(c.body) ? ` (“${firstLine(c.body).slice(0, 60)}”)` : ''}? This cannot be undone.`
    if (window.confirm(ask)) void run('remove', { id: c.id })
  }

  const openCard = (it: BoardItem) => {
    if (it.id === DRAFT_ID) return
    const c = it.card
    if (!c) return
    if (c.kind === 'note' || c.kind === 'area') {
      if (open) setEditing(c.id)
      return
    }
    if (c.kind === 'attachment' && c.ref) {
      navigate(viewLink(c.ref))
      return
    }
    if (c.kind === 'item' && c.ref) {
      navigate(`/items/${encodeURIComponent(c.ref.replace(/^Q-/i, ''))}`)
      return
    }
    setInspect(c)
  }

  /** Files dropped (or picked) go up one after another, each placed a little below the last. */
  const upload = async (files: File[], at: CanvasPoint) => {
    setError(null)
    for (const [n, file] of files.entries()) {
      try {
        const a = await uploadFile(attachPath, file, file.name, (step) => setUploading(`${file.name}: ${step}`))
        setUploading(`${file.name}: placing it…`)
        await api.act(path, 'place', { ref: a.ref, x: Math.round(at.x + n * 24), y: Math.round(at.y + n * 24) })
      } catch (e) {
        setError(`${file.name}: ${e instanceof Error ? e.message : String(e)}`)
        break
      }
    }
    setUploading(null)
    await reload()
  }

  const mentions: Mention[] = r.cards
    .filter((c) => c.kind !== 'area')
    .map((c) => ({
      code: c.ref ?? `note:${c.id}`,
      label: c.kind === 'note' ? firstLine(c.body) || 'empty note' : c.title,
      kind: KIND_WORD[c.kind] ?? c.kind,
    }))

  const decisionsOpen = r.decisions.filter((x) => x.superseded_by === null).length
  const questionsOpen = r.questionnaire?.state === 'open'
  const roundText = r.board && r.board.round > 0 ? `Round ${r.board.round}` : null

  return (
    <div className="fx-refine">
      <header className="fx-refine__head">
        <div className="fx-refine__titles">
          <Link to={back} className="fx-link fx-refine__back" data-muted="">
            <ArrowLeftIcon /> {feature ? 'The feature' : 'The task'}
          </Link>
          <Heading as="h1" size="2">
            Refine {r.task.key} · <RefText text={r.task.title} />
          </Heading>
          <Row gap="2">
            {!r.board ? (
              <Badge tone="neutral">No board yet</Badge>
            ) : open ? (
              <Badge tone="info" dot>
                Open
              </Badge>
            ) : (
              <Badge tone="neutral" dot>
                Finished
              </Badge>
            )}
            {roundText && <Text size="1" tone="muted">{roundText}</Text>}
            {r.task.agent && (
              <Text size="1" tone="muted">
                with {r.task.agent}
              </Text>
            )}
            {r.task.working && (
              <Badge tone="success" live>
                working
              </Badge>
            )}
          </Row>
        </div>
        <div className="fx-refine__actions">
          {!r.board && (
            <Button onClick={() => void run('open')} loading={busy === 'open'}>
              Open board
            </Button>
          )}
          {r.board?.state === 'closed' && (
            <Button variant="secondary" onClick={() => void run('open')} loading={busy === 'open'}>
              Open it again
            </Button>
          )}
          {open &&
            (refining ? (
              <Button disabled loading>
                Refining…
              </Button>
            ) : (
              <Button onClick={() => void run('start')} loading={busy === 'start'}>
                {r.rounds.length ? `Start round ${r.rounds.length + 1}` : 'Start refinement'}
              </Button>
            ))}
          {open && (
            <Button
              variant="secondary"
              loading={busy === 'finish'}
              onClick={() => {
                if (window.confirm('Finish the refinement? The board closes and stays readable; you can open it again.')) void run('finish')
              }}
            >
              Finish
            </Button>
          )}
        </div>
      </header>

      {(error || said || uploading) && (
        <div className="fx-refine__notes">
          {error && <ErrorNote>{error}</ErrorNote>}
          {uploading && (
            <Text size="1" tone="muted" aria-live="polite">
              {uploading}
            </Text>
          )}
          {said && !error && !uploading && (
            <Text size="1" tone="success" aria-live="polite">
              {said}
            </Text>
          )}
        </div>
      )}

      <div className="fx-refine__body">
        <div className="fx-refine__board">
          {!r.board ? (
            <div className="fx-refine__empty">
              <Stack gap="3" align="center">
                <Heading as="h2" size="1">
                  No board yet
                </Heading>
                <Text as="p" size="2" tone="muted" style={{ maxWidth: '46ch', textAlign: 'center', margin: 0 }}>
                  Open one and it starts with the work's tickets, files, questions and decisions. Drop the meeting's
                  transcript or the client's material on it, write notes, group them in areas, and talk them over with the
                  agent before it asks you anything.
                </Text>
                <Button onClick={() => void run('open')} loading={busy === 'open'}>
                  Open board
                </Button>
              </Stack>
            </div>
          ) : (
            <Canvas<BoardItem>
              label={`Refinement board of ${r.task.key}`}
              items={items}
              locked={!open}
              view={view}
              onViewChange={(v) => setParam('view', v)}
              onMove={onMove}
              onOpen={openCard}
              onRemove={remove}
              onDropFiles={(files, at) => void upload(files, at)}
              looseTitle="On the board, in no area"
              empty={open ? 'Drop files here, or add a note.' : 'Nothing was put on this board.'}
              toolbar={(tools) =>
                open ? (
                  <>
                    <Button size="sm" variant="secondary" onClick={() => newDraft('note', tools.center())} disabled={!!draft}>
                      Add note
                    </Button>
                    <Button size="sm" variant="secondary" onClick={() => newDraft('area', tools.center())} disabled={!!draft}>
                      Add area
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      loading={uploading !== null}
                      onClick={() => {
                        uploadAt.current = tools.center()
                        fileInput.current?.click()
                      }}
                    >
                      Upload file
                    </Button>
                    <input
                      ref={fileInput}
                      type="file"
                      multiple
                      hidden
                      onChange={(e) => {
                        const files = Array.from(e.currentTarget.files ?? [])
                        e.currentTarget.value = ''
                        if (files.length) void upload(files, uploadAt.current)
                      }}
                    />
                  </>
                ) : (
                  <Text size="1" tone="muted">
                    Finished: read only.
                  </Text>
                )
              }
              render={(it, ctx) =>
                it.card ? (
                  <CardFace
                    card={it.card}
                    mode={ctx.mode}
                    editing={editing === it.card.id}
                    onSave={(text) => void saveEdit(it.card!, text)}
                    onCancel={() => setEditing(null)}
                  />
                ) : draft ? (
                  <DraftFace draft={draft} mode={ctx.mode} onSave={(text) => void saveDraft(text)} onCancel={() => setDraft(null)} />
                ) : null
              }
            />
          )}
        </div>

        <aside className="fx-refine__dock" aria-label="Chat, questions and decisions">
          <div className="fx-refine__tabs">
          <SegmentedControl<Tab>
            kind="tabs"
            variant="underline"
            size="sm"
            fullWidth
            aria-label="Dock"
            value={tab}
            onChange={(t) => setParam('tab', t === 'chat' ? null : t)}
            options={[
              { value: 'chat', label: 'Chat', controls: 'fx-refine-panel' },
              { value: 'questions', label: 'Questions', count: questionsOpen ? 1 : undefined, controls: 'fx-refine-panel' },
              { value: 'decisions', label: 'Decisions', count: decisionsOpen || undefined, controls: 'fx-refine-panel' },
            ]}
          />
          </div>
          <div className="fx-refine__panel" id="fx-refine-panel" role="tabpanel" aria-label={tab}>
            {tab === 'chat' && <Chat r={r} path={path} mentions={mentions} reload={reload} open={open} />}
            {tab === 'questions' &&
              (r.questionnaire ? (
                <Stack gap="3">
                  <Row gap="2" justify="between">
                    <Heading as="h2" size="1">
                      <RefText text={r.questionnaire.payload.title} />
                    </Heading>
                    <Link to={`/items/${r.questionnaire.id}`} className="fx-link">
                      <Text size="1">Q-{r.questionnaire.id}</Text>
                    </Link>
                  </Row>
                  <Questionnaire
                    key={`${r.questionnaire.id}:${r.questionnaire.state}`}
                    item={r.questionnaire}
                    onAnswered={() => void reload()}
                  />
                </Stack>
              ) : (
                <Text as="p" size="2" tone="muted" style={{ margin: 0 }}>
                  {refining
                    ? 'The agent is reading the board; its questions come here as one questionnaire.'
                    : 'No questions yet. Start refinement and the agent answers with one questionnaire, in sections.'}
                </Text>
              ))}
            {tab === 'decisions' && <Decisions decisions={r.decisions} open={open} onChange={setChanging} />}
          </div>
        </aside>
      </div>

      {inspect?.kind === 'ticket' && <TicketSheet card={inspect} project={inspect.project ?? r.task.project} onClose={() => setInspect(null)} />}
      {inspect?.kind === 'decision' && (
        <DecisionSheet
          decision={r.decisions.find((x) => `D-${x.id}` === inspect.ref) ?? null}
          card={inspect}
          open={open}
          onChange={(x) => {
            setInspect(null)
            setChanging(x)
          }}
          onClose={() => setInspect(null)}
        />
      )}
      {changing && (
        <ChangeDecision
          decision={changing}
          onClose={() => setChanging(null)}
          onSave={async (answer, note) => {
            const ok = await run('decision', { id: changing.id, answer, ...(note.trim() ? { note } : {}) })
            if (ok) setChanging(null)
          }}
          busy={busy === 'decision'}
        />
      )}
    </div>
  )
}

/** How one card looks, by kind. Everything but a note of the owner's is someone else's text. */
function CardFace({
  card: c,
  mode,
  editing,
  onSave,
  onCancel,
}: {
  card: RefineCard
  mode: CanvasView
  editing: boolean
  onSave: (text: string) => void
  onCancel: () => void
}) {
  const byAgent = c.by === 'agent'
  const agentMark = byAgent && (
    <Badge tone="purple" size="sm" title="Put here by the agent">
      agent
    </Badge>
  )
  if (c.kind === 'area') {
    return (
      <div className="fx-rarea" data-mode={mode}>
        {editing ? (
          <TitleEditor initial={c.title} label="Area title" onSave={onSave} onCancel={onCancel} />
        ) : (
          <>
            <span className="fx-rarea__title">
              <RefText text={c.title} />
            </span>
            {agentMark}
          </>
        )}
      </div>
    )
  }
  if (c.kind === 'note') {
    return (
      <div className="fx-rcard fx-rcard--note" data-mode={mode} data-by={c.by}>
        {editing ? (
          <NoteEditor initial={c.body ?? ''} onSave={onSave} onCancel={onCancel} />
        ) : (
          <>
            {agentMark && <div className="fx-rcard__top">{agentMark}</div>}
            <div className="fx-rcard__note">{c.body ? <RefText text={c.body} /> : <span className="fx-rcard__muted">Empty note</span>}</div>
          </>
        )}
      </div>
    )
  }
  const superseded = c.kind === 'decision' && c.state === 'superseded'
  return (
    <div className="fx-rcard" data-mode={mode} data-kind={c.kind} data-superseded={superseded || undefined}>
      <div className="fx-rcard__top">
        {c.kind === 'attachment' && (
          <span className="fx-rcard__icon" aria-hidden="true">
            {c.state === 'url' ? <ExternalIcon /> : <FileIcon />}
          </span>
        )}
        <span className="fx-rcard__ref">{c.ref}</span>
        {c.kind === 'ticket' && c.state && (
          <Badge tone="neutral" size="sm">
            {c.state}
          </Badge>
        )}
        {c.kind === 'item' && c.state && (
          <Badge tone={c.state === 'open' ? 'warning' : 'neutral'} size="sm" dot>
            {c.state}
          </Badge>
        )}
        {c.kind === 'attachment' && <span className="fx-rcard__muted">{c.state === 'url' ? 'link' : 'file'}</span>}
        {superseded && (
          <Badge tone="neutral" size="sm">
            superseded
          </Badge>
        )}
        {agentMark}
      </div>
      {c.kind === 'decision' ? (
        <>
          <div className="fx-rcard__sub">{c.title}</div>
          {c.body && <div className="fx-rcard__title">{c.body}</div>}
        </>
      ) : (
        <div className="fx-rcard__title">{c.title}</div>
      )}
    </div>
  )
}

/** A card being written: a new note, or the title of a new area. */
function DraftFace({ draft, mode, onSave, onCancel }: { draft: Draft; mode: CanvasView; onSave: (text: string) => void; onCancel: () => void }) {
  if (draft.kind === 'area') {
    return (
      <div className="fx-rarea" data-mode={mode}>
        <TitleEditor initial="" label="New area's title" onSave={onSave} onCancel={onCancel} />
      </div>
    )
  }
  return (
    <div className="fx-rcard fx-rcard--note" data-mode={mode}>
      <NoteEditor initial="" onSave={onSave} onCancel={onCancel} />
    </div>
  )
}

/** A note written in place: Ctrl/⌘+Enter or Save keeps it, Escape leaves it as it was. */
function NoteEditor({ initial, onSave, onCancel }: { initial: string; onSave: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState(initial)
  return (
    <div className="fx-rcard__edit" data-canvas-skip="">
      <textarea
        className="fx-rcard__textarea"
        aria-label="Note"
        placeholder="Write the note…"
        autoFocus
        value={text}
        onChange={(e) => setText(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.preventDefault()
            onCancel()
          } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
            e.preventDefault()
            onSave(text)
          }
        }}
      />
      <Row gap="1">
        <Button size="sm" onClick={() => onSave(text)}>
          Save
        </Button>
        <Button size="sm" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
      </Row>
    </div>
  )
}

/** An area's title, written in place: Enter keeps it, Escape leaves it. */
function TitleEditor({ initial, label, onSave, onCancel }: { initial: string; label: string; onSave: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState(initial)
  return (
    <form
      className="fx-rarea__edit"
      data-canvas-skip=""
      onSubmit={(e) => {
        e.preventDefault()
        onSave(text)
      }}
    >
      <input
        className="fx-rarea__input"
        aria-label={label}
        placeholder="What goes here"
        autoFocus
        value={text}
        onChange={(e) => setText(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.preventDefault()
            onCancel()
          }
        }}
      />
      <Button size="sm" type="submit">
        Save
      </Button>
      <Button size="sm" variant="ghost" type="button" onClick={onCancel}>
        Cancel
      </Button>
    </form>
  )
}

/** The chat with the agent: the owner's words on the right, the agent's on the left. */
function Chat({
  r,
  path,
  mentions,
  reload,
  open,
}: {
  r: RefineT
  path: string
  mentions: Mention[]
  reload: () => Promise<void>
  open: boolean
}) {
  const [text, setText] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const thread = useRef<HTMLOListElement>(null)
  const count = r.messages.length
  // The newest message in view whenever one arrives: the thread scrolls, never the page around it.
  useEffect(() => {
    const el = thread.current
    if (el) el.scrollTop = el.scrollHeight
  }, [count, r.task.working])

  const send = async (t: string) => {
    setBusy(true)
    setError(null)
    try {
      await api.act(path, 'say', { text: t.trim() })
      setText('')
      await reload()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="fx-refine__chat">
      <ol ref={thread} className="fx-refine__thread" aria-label="Messages">
        {!count && (
          <li className="fx-refine__hint">
            {open
              ? `Tell ${r.task.agent ?? 'the agent'} what the board is about. Type @ to name a card.`
              : 'No messages on this board.'}
          </li>
        )}
        {r.messages.map((m, i) => {
          const newRound = i === 0 || r.messages[i - 1].round !== m.round
          return (
            <li key={m.id} className="fx-refine__msgrow" data-owner={m.from_owner || undefined}>
              {newRound && m.round > 0 && <div className="fx-refine__round">Round {m.round}</div>}
              <div className="fx-refine__msg">
                <div className="fx-refine__msgtext">
                  <RefText text={m.text} />
                </div>
                <div className="fx-refine__msgmeta">
                  {m.from_owner ? 'You' : (r.task.agent ?? 'The agent')} · <When at={m.at} />
                </div>
              </div>
            </li>
          )
        })}
        {r.task.working && (
          <li className="fx-refine__msgrow">
            <div className="fx-refine__working" role="status">
              <Spinner size={12} /> {r.task.agent ?? 'The agent'} is working…
            </div>
          </li>
        )}
      </ol>
      {error && (
        <Text size="1" tone="danger" breakAll>
          {error}
        </Text>
      )}
      <MentionInput
        value={text}
        onChange={setText}
        mentions={mentions}
        onSend={(t) => void send(t)}
        disabled={!open || busy}
        placeholder={open ? 'Message the agent. @ names a card; Enter sends, Shift+Enter a new line.' : 'The board is finished.'}
        minRows={2}
      />
    </div>
  )
}

/** The decisions so far, newest first: a superseded one struck through, a current one changeable. */
function Decisions({ decisions, open, onChange }: { decisions: Decision[]; open: boolean; onChange: (d: Decision) => void }) {
  if (!decisions.length) {
    return (
      <Text as="p" size="2" tone="muted" style={{ margin: 0 }}>
        No decisions yet. Every answer to a questionnaire becomes one.
      </Text>
    )
  }
  return (
    <ol className="fx-refine__decisions">
      {decisions.map((x) => {
        const old = x.superseded_by !== null
        return (
          <li key={x.id} className="fx-refine__decision" data-superseded={old || undefined}>
            <Row gap="2" justify="between" wrap={false}>
              <Row gap="2">
                <Text size="1" weight="medium" mono>
                  D-{x.id}
                </Text>
                {old && (
                  <Text size="1" tone="muted">
                    superseded by <RefCode code={`D-${x.superseded_by}`} />
                  </Text>
                )}
                {x.recommended && !old && (
                  <Badge tone="info" size="sm">
                    recommended
                  </Badge>
                )}
              </Row>
              {!old && open && (
                <Button size="sm" variant="ghost" onClick={() => onChange(x)}>
                  Change…
                </Button>
              )}
            </Row>
            <Text size="1" tone="muted" as="div" breakAll className="fx-refine__dq">
              <RefText text={x.question} />
            </Text>
            <Text size="2" weight="medium" as="div" breakAll className="fx-refine__da">
              <RefText text={x.answer} />
            </Text>
            {x.note && (
              <Text size="1" tone="muted" as="div" breakAll>
                Note: <RefText text={x.note} />
              </Text>
            )}
            <Text size="1" tone="muted" as="div">
              {x.by === 'owner' ? 'You' : x.by}
              {x.round !== null ? ` · round ${x.round}` : ''}
              {x.item !== null && (
                <>
                  {' · '}
                  <RefCode code={`Q-${x.item}`} />
                </>
              )}
              {' · '}
              <When at={x.at} />
            </Text>
          </li>
        )
      })}
    </ol>
  )
}

/** A ticket on the board, in the sheet the roadmap uses: its status and its description from Jira. */
function TicketSheet({ card: c, project, onClose }: { card: RefineCard; project: string; onClose: () => void }) {
  const key = c.ref ?? ''
  return (
    <Sheet
      label="Ticket details"
      title={
        c.url ? (
          <a href={c.url} target="_blank" rel="noopener noreferrer" className="fx-link">
            <Text mono weight="medium">
              {key}
            </Text>
          </a>
        ) : (
          <Text mono weight="medium">
            {key}
          </Text>
        )
      }
      onClose={onClose}
      footer={
        c.url ? (
          <a href={c.url} target="_blank" rel="noopener noreferrer" className="fx-link">
            <Text size="1">Open in Jira</Text>
          </a>
        ) : undefined
      }
    >
      <Stack gap="4">
        <Stack gap="2">
          <Text as="p" size="3" weight="medium" breakAll style={{ margin: 0 }}>
            {c.title}
          </Text>
          {c.state && (
            <Row>
              <Badge tone="neutral" dot>
                {c.state}
              </Badge>
            </Row>
          )}
        </Stack>
        {key && <Description key={key} project={project} jiraKey={key} issueUrl={c.url ?? ''} />}
      </Stack>
    </Sheet>
  )
}

/** A decision in full: what was asked, what was decided, by whom and when. */
function DecisionSheet({
  decision: x,
  card,
  open,
  onChange,
  onClose,
}: {
  decision: Decision | null
  card: RefineCard
  open: boolean
  onChange: (d: Decision) => void
  onClose: () => void
}) {
  return (
    <Sheet
      label="Decision"
      title={
        <Text mono weight="medium">
          {card.ref}
        </Text>
      }
      meta={x?.superseded_by ? 'superseded' : undefined}
      onClose={onClose}
      footer={
        x && x.superseded_by === null && open ? (
          <Button size="sm" variant="secondary" onClick={() => onChange(x)}>
            Change…
          </Button>
        ) : undefined
      }
    >
      {x ? (
        <Stack gap="4">
          <Stack gap="1">
            <Text size="1" tone="muted" weight="medium">
              Question
            </Text>
            <Text as="p" size="2" breakAll style={{ margin: 0 }}>
              <RefText text={x.question} />
            </Text>
          </Stack>
          <Stack gap="1">
            <Text size="1" tone="muted" weight="medium">
              Decided
            </Text>
            <Text as="p" size="3" weight="medium" breakAll style={{ margin: 0, whiteSpace: 'pre-wrap' }}>
              <RefText text={x.answer} />
            </Text>
          </Stack>
          <Facts
            items={
              [
                ['Option', x.option ?? 'In your own words'],
                ['Recommended', x.recommended ? 'Yes, the agent’s recommendation' : 'No'],
                ['By', x.by === 'owner' ? 'You' : x.by],
                ['When', <When at={x.at} />],
                ...(x.round !== null ? [['Round', String(x.round)]] : []),
                ...(x.item !== null ? [['Asked in', <RefCode code={`Q-${x.item}`} />]] : []),
                ...(x.superseded_by !== null ? [['Superseded by', <RefCode code={`D-${x.superseded_by}`} />]] : []),
                ...(x.note ? [['Note', <RefText text={x.note} />]] : []),
              ] as [ReactNode, ReactNode][]
            }
          />
        </Stack>
      ) : (
        <Stack gap="2">
          <Text as="p" size="2" style={{ margin: 0 }}>
            {card.title}
          </Text>
          {card.body && (
            <Text as="p" size="2" weight="medium" style={{ margin: 0 }}>
              {card.body}
            </Text>
          )}
        </Stack>
      )}
    </Sheet>
  )
}

/** Changing a decision: a new one supersedes it, and the agent is told. */
function ChangeDecision({
  decision: x,
  onSave,
  onClose,
  busy,
}: {
  decision: Decision
  onSave: (answer: string, note: string) => Promise<void>
  onClose: () => void
  busy: boolean
}) {
  const [answer, setAnswer] = useState(x.answer)
  const [note, setNote] = useState('')
  return (
    <Sheet
      label="Change a decision"
      title={<Text weight="medium">Change D-{x.id}</Text>}
      onClose={onClose}
      footer={
        <>
          <Button size="sm" loading={busy} disabled={!answer.trim() || answer.trim() === x.answer.trim()} onClick={() => void onSave(answer.trim(), note)}>
            Save as a new decision
          </Button>
          <Button size="sm" variant="ghost" onClick={onClose}>
            Cancel
          </Button>
        </>
      }
    >
      <Stack gap="3">
        <Text as="p" size="2" breakAll style={{ margin: 0 }}>
          <RefText text={x.question} />
        </Text>
        <TextArea label="The decision" value={answer} onChange={(e) => setAnswer(e.currentTarget.value)} minRows={3} />
        <TextField label="Why it changed (optional)" value={note} onChange={(e) => setNote(e.currentTarget.value)} />
        <Note tone="info">D-{x.id} stays on record as superseded, and the agent is told of the change.</Note>
      </Stack>
    </Sheet>
  )
}

const css = /* css */ `
.fx-refine-page.fx-page { gap: 0; padding-top: 16px; padding-bottom: 12px; }
.fx-refine {
  display: flex;
  flex-direction: column;
  gap: 12px;
  flex: 1;
  min-height: 0;
}
.fx-refine__head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 12px 16px;
  flex-wrap: wrap;
}
.fx-refine__titles { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; min-width: 0; font-size: 12.5px; }
.fx-refine__back { display: inline-flex; align-items: center; gap: 4px; }
/* The questionnaire's Send bar sits on the panel's bottom edge, over its padding. */
.fx-refine__panel .fx-qn__foot { bottom: -14px; padding-bottom: 14px; }
.fx-refine__actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.fx-refine__notes { display: flex; flex-direction: column; gap: 6px; }
.fx-refine__body {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(320px, 400px);
  gap: 12px;
}
.fx-refine__board, .fx-refine__dock {
  min-height: 0;
  min-width: 0;
  overflow: hidden;
  border: 1px solid var(--aui-border, #e5e5e5);
  border-radius: calc(var(--aui-radius, 10px) + 4px);
  background: var(--aui-surface, #ffffff);
}
.fx-refine__dock { display: flex; flex-direction: column; }
.fx-refine__tabs { flex: none; padding: 0 8px; }
.fx-refine__panel { flex: 1; min-height: 0; overflow-y: auto; padding: 14px; display: flex; flex-direction: column; }
.fx-refine__empty { height: 100%; display: grid; place-items: center; padding: 24px; }
@container (max-width: 900px) {
  .fx-refine-page.fx-page[data-fill] { height: auto; }
  .fx-refine__body { grid-template-columns: minmax(0, 1fr); }
  .fx-refine__board { height: 62vh; }
  .fx-refine__dock { height: 75vh; min-height: 420px; }
}

/* Cards on the board */
.fx-rcard {
  --fx-rcard-line: var(--aui-border, #e5e5e5);
  display: flex;
  flex-direction: column;
  gap: 6px;
  width: 100%;
  height: 100%;
  min-height: 0;
  padding: 10px 12px;
  overflow: hidden;
  border: 1px solid var(--fx-rcard-line);
  border-radius: var(--aui-radius, 10px);
  background: var(--aui-surface, #ffffff);
  box-shadow: var(--aui-shadow-card, 0 1px 2px rgba(0, 0, 0, 0.06));
  color: var(--aui-ink, #171717);
  font-size: 13px;
  line-height: 18px;
}
.fx-rcard[data-mode="list"] { height: auto; }
.fx-rcard__top { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; min-width: 0; }
.fx-rcard__icon { display: inline-grid; place-items: center; color: var(--aui-muted, #737373); font-size: 14px; }
.fx-rcard__ref { font-family: var(--aui-font-mono, ui-monospace, Menlo, Consolas, monospace); font-size: 12px; font-weight: 600; }
.fx-rcard__muted { color: var(--aui-muted, #737373); font-size: 12px; }
.fx-rcard__title, .fx-rcard__sub {
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.fx-rcard__title { font-weight: 500; -webkit-line-clamp: 4; }
.fx-rcard__sub { color: var(--aui-muted, #737373); font-size: 12px; -webkit-line-clamp: 2; }
.fx-rcard[data-mode="list"] :is(.fx-rcard__title, .fx-rcard__sub) { -webkit-line-clamp: unset; }
.fx-rcard[data-kind="decision"] { border-left: 3px solid var(--aui-success, #1e8a4f); }
.fx-rcard[data-kind="item"] { border-left: 3px solid var(--aui-warning, #b25e00); }
.fx-rcard[data-superseded] { border-left-color: var(--aui-border-strong, #d4d4d8); }
.fx-rcard[data-superseded] .fx-rcard__title { text-decoration: line-through; color: var(--aui-muted, #737373); }
.fx-rcard--note {
  border-color: color-mix(in srgb, var(--aui-amber, #e8b000) 35%, transparent);
  background: color-mix(in srgb, var(--aui-amber, #e8b000) 16%, var(--aui-surface, #ffffff));
}
.fx-rcard__note { flex: 1; min-height: 0; overflow: hidden; white-space: pre-wrap; overflow-wrap: anywhere; }
.fx-rcard[data-mode="list"] .fx-rcard__note { overflow: visible; }
.fx-rcard__edit { display: flex; flex-direction: column; gap: 6px; flex: 1; min-height: 0; }
.fx-rcard__textarea {
  flex: 1;
  min-height: 72px;
  width: 100%;
  resize: none;
  padding: 6px 8px;
  border: 1px solid var(--aui-border-strong, #d4d4d8);
  border-radius: var(--aui-radius-sm, 7px);
  background: var(--aui-surface, #ffffff);
  color: var(--aui-ink, #171717);
  font: inherit;
}
.fx-rcard__textarea:focus-visible, .fx-rarea__input:focus-visible { outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7)); outline-offset: 1px; }
.fx-rarea { display: flex; align-items: center; gap: 8px; min-width: 0; flex: 1; }
.fx-rarea__title { font-weight: 600; font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
.fx-rarea[data-mode="list"] .fx-rarea__title { font-size: 14px; }
.fx-rarea__edit { display: flex; align-items: center; gap: 6px; flex: 1; min-width: 0; }
.fx-rarea__input {
  flex: 1;
  min-width: 0;
  height: 28px;
  padding: 0 8px;
  border: 1px solid var(--aui-border-strong, #d4d4d8);
  border-radius: var(--aui-radius-sm, 7px);
  background: var(--aui-surface, #ffffff);
  color: var(--aui-ink, #171717);
  font: inherit;
}

/* The chat */
.fx-refine__chat { display: flex; flex-direction: column; gap: 10px; flex: 1; min-height: 0; }
.fx-refine__thread { list-style: none; margin: 0; padding: 0; flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 10px; }
.fx-refine__hint { color: var(--aui-muted, #737373); font-size: 13px; }
.fx-refine__msgrow { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; }
.fx-refine__msgrow[data-owner] { align-items: flex-end; }
.fx-refine__round { align-self: center; font-size: 11.5px; color: var(--aui-muted, #737373); text-transform: uppercase; letter-spacing: 0.04em; }
.fx-refine__msg { max-width: 88%; display: flex; flex-direction: column; gap: 2px; }
.fx-refine__msgtext {
  padding: 8px 12px;
  border-radius: 14px 14px 14px 4px;
  background: var(--aui-subtle, #f0f0f0);
  color: var(--aui-ink, #171717);
  font-size: 13.5px;
  line-height: 19px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.fx-refine__msgrow[data-owner] .fx-refine__msgtext {
  border-radius: 14px 14px 4px 14px;
  background: var(--aui-primary, #171717);
  color: var(--aui-on-primary, #ffffff);
}
.fx-refine__msgrow[data-owner] .fx-refine__msgtext .fx-ref { text-decoration-color: currentColor; }
.fx-refine__msgmeta { font-size: 11.5px; color: var(--aui-muted, #737373); padding: 0 4px; }
.fx-refine__msgrow[data-owner] .fx-refine__msgmeta { text-align: right; }
.fx-refine__working { display: inline-flex; align-items: center; gap: 8px; font-size: 12.5px; color: var(--aui-muted, #737373); }

/* Decisions */
.fx-refine__decisions { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
.fx-refine__decision { display: flex; flex-direction: column; gap: 4px; padding: 12px 0; border-bottom: 1px solid var(--aui-border, #e5e5e5); }
.fx-refine__decision:first-child { padding-top: 0; }
.fx-refine__decision:last-child { border-bottom: 0; }
.fx-refine__decision[data-superseded] .fx-refine__da { text-decoration: line-through; color: var(--aui-muted, #737373); }

:where(.dark, [data-theme="dark"]) :is(.fx-refine__board, .fx-refine__dock, .fx-rcard) { border-color: var(--aui-border, #2a2a2e); }
:where(.dark, [data-theme="dark"]) :is(.fx-refine__board, .fx-refine__dock, .fx-rcard, .fx-rcard__textarea, .fx-rarea__input) { background-color: var(--aui-surface, #19191b); }
:where(.dark, [data-theme="dark"]) .fx-rcard--note { background: color-mix(in srgb, var(--aui-amber, #e6c24d) 14%, var(--aui-surface, #19191b)); }
:where(.dark, [data-theme="dark"]) .fx-refine__msgtext { background: var(--aui-subtle, #111113); }
`

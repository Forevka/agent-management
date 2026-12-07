import { Component, memo, useEffect, useMemo, useState, type ReactNode } from 'react'
import { Link, useLocation, useSearchParams, type To } from 'react-router-dom'
import { Button } from '@/components/ui/button'
import { CodeBlock } from '@/components/ui/code-block'
import { Dialog } from '@/components/ui/dialog'
import { SegmentedControl } from '@/components/ui/segmented-control'
import type { Attachment } from '../../api'
import { SignIn, useApi } from '../../ui'
import { DownloadIcon, ExternalIcon } from './icons'
import { Markdown } from './markdown'

/*
 * The attachment viewer: a file a task produced, read here instead of downloaded. It opens over
 * whatever page is showing from `?attachment=A-12` (a file's title in a task's list, an `A-12`
 * anywhere), so it is a URL like everything else, and closing it takes the parameter away.
 * Download stays, in the viewer and beside every file.
 *
 * Nothing an agent made may run as a page of this origin, where the owner's session can approve
 * plans and change the fleet. So the viewer reads a file's bytes and shows them itself, or lets
 * the orchestrator serve the two kinds a browser shows safely (`api::attachment_file`, `?view`):
 * - Text (UTF-8, or UTF-16 with its mark) is text: Markdown rendered as React elements (see
 *   `fx/markdown`), JSON indented, CSV as a table, and anything as its source in affectUI's Code
 *   Block. HTML is shown as its source, never run.
 * - A raster image, and an SVG (served sandboxed, drawn in an `<img>`, where its scripts never
 *   run), is a picture.
 * - A PDF is framed from its `?view` URL, which the orchestrator serves as a PDF only when its
 *   bytes are one (`pdf` in the details says so first, so a frame never turns into a download).
 * - Anything else, or anything too big to read here, says so and offers the download.
 */

export const VIEW_PARAM = 'attachment'

/** A file's size as people read it. */
export function size(n: number | null | undefined): string {
  const b = n ?? 0
  if (b < 1024) return `${b} B`
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`
  return `${(b / 1024 / 1024).toFixed(1)} MB`
}

/** This page, with `ref` (`A-12`) open in the viewer: other parameters kept. */
export function useViewLink() {
  const [params] = useSearchParams()
  const { pathname } = useLocation()
  return (ref: string): To => {
    const next = new URLSearchParams(params)
    next.set(VIEW_PARAM, ref)
    return { pathname, search: `?${next}` }
  }
}

/** Saves a file under its own name, as the link beside it does. */
function download(a: Attachment) {
  if (!a.download) return
  const link = document.createElement('a')
  link.href = a.download
  link.download = a.file_name ?? a.ref
  document.body.append(link)
  link.click()
  link.remove()
}

type Shown = { attachment: Attachment; task: { id: string; key: string; title: string } | null; pdf: boolean }

/** Mounted once, in the shell: opens on `?attachment=`. */
export function AttachmentViewer() {
  const [params, setParams] = useSearchParams()
  const raw = params.get(VIEW_PARAM)
  // Only an attachment's code goes into the request; anything else says it is not one.
  const ref = raw && /^A-\d+$/i.test(raw.trim()) ? raw.trim().toUpperCase() : null
  const state = useApi<Shown>(ref ? `/api/attachments/${ref}` : null)
  if (raw === null) return null
  const close = () => {
    const next = new URLSearchParams(params)
    next.delete(VIEW_PARAM)
    setParams(next, { replace: true })
  }
  const d = state.data
  const a = d?.attachment
  let body: ReactNode
  if (!ref) body = <p className="fx-viewer__note">{raw} is not an attachment (they are named like A-12).</p>
  else if (state.expired) body = <SignIn />
  else if (!d && state.error && !state.loading) {
    body = (
      <p className="fx-viewer__note" data-tone="danger">
        {state.error}
      </p>
    )
  } else if (!d || !a) body = <p className="fx-viewer__note">Loading…</p>
  else if (a.kind !== 'file') {
    body = (
      <p className="fx-viewer__note">
        A link:{' '}
        {a.url && /^https?:\/\//i.test(a.url) ? (
          <a href={a.url} target="_blank" rel="noopener noreferrer" className="fx-link">
            {a.url}
          </a>
        ) : (
          a.url
        )}
      </p>
    )
  } else {
    body = (
      <Shield key={a.id} a={a}>
        <Preview a={a} pdf={d.pdf} />
      </Shield>
    )
  }
  return (
    <Dialog
      open
      onOpenChange={(open) => !open && close()}
      title={a?.title ?? raw}
      description={
        a ? (
          <>
            {a.ref} · {a.file_name ?? a.url} {a.kind === 'file' && `· ${size(a.size)}`} · by {a.added_by}
            {d?.task && (
              <>
                {' '}
                ·{' '}
                {/* The task's own page: its panel would open behind this dialog. */}
                <Link to={`/tasks/${encodeURIComponent(d.task.id)}`} className="fx-link">
                  {d.task.key}
                </Link>
              </>
            )}
          </>
        ) : undefined
      }
      width="min(1100px, 100%)"
      footer={
        a?.kind === 'file' ? (
          <>
            {d?.pdf && a.download && (
              <a className="fx-viewer__open" href={`${a.download}?view`} target="_blank" rel="noopener noreferrer">
                <ExternalIcon /> Open in a new tab
              </a>
            )}
            <Button variant="secondary" icon={<DownloadIcon />} onClick={() => download(a)}>
              Download
            </Button>
          </>
        ) : undefined
      }
    >
      <style href="fx-viewer" precedence="default">
        {css}
      </style>
      {body}
    </Dialog>
  )
}

/** A file this page cannot show (a parser that gave up, a browser that refused) says so instead
 *  of taking the whole page down with it: the viewer is in the URL, and a reload would repeat it. */
class Shield extends Component<{ a: Attachment; children: ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  render() {
    if (!this.state.failed) return this.props.children
    return <p className="fx-viewer__note">{this.props.a.file_name} could not be shown here. Download it to open it.</p>
  }
}

const RASTER = ['image/png', 'image/jpeg', 'image/gif', 'image/webp']
/** The most read into the page to show as text; a bigger file is only downloaded. */
const TEXT_MAX = 5 * 1024 * 1024
/** The most handed to the browser's PDF viewer. */
const PDF_MAX = 50 * 1024 * 1024
/** The most text given to the Code Block, which colours it line by line. */
const SOURCE_MAX = 400_000
/** The longest Markdown rendered as a document. */
const RENDER_MAX = 1_000_000

const extOf = (a: Attachment) => (a.file_name ?? '').toLowerCase().match(/\.([a-z0-9]+)$/)?.[1] ?? ''

function Preview({ a, pdf }: { a: Attachment; pdf: boolean }) {
  if (a.mime && RASTER.includes(a.mime)) {
    return (
      <div className="fx-viewer__image">
        <img src={a.download ?? ''} alt={a.title} />
      </div>
    )
  }
  if (a.mime === 'application/pdf') {
    if ((a.size ?? 0) > PDF_MAX) return <TooBig a={a} what="show" />
    if (!pdf) return <p className="fx-viewer__note">{a.file_name} is named a PDF but is not one. Download it to look inside.</p>
    return <iframe className="fx-viewer__pdf" src={`${a.download}?view`} title={a.title} />
  }
  return <Readable a={a} svg={a.mime === 'image/svg+xml'} />
}

function TooBig({ a, what }: { a: Attachment; what: string }) {
  return (
    <p className="fx-viewer__note">
      {a.file_name} is {size(a.size)}, too big to {what} here. Download it to open it.
    </p>
  )
}

/** The bytes as text, or null when they are not text: UTF-16 only with its byte order mark,
 *  else strict UTF-8 with no NUL in it. */
function decode(bytes: Uint8Array): string | null {
  try {
    if (bytes[0] === 0xff && bytes[1] === 0xfe) return new TextDecoder('utf-16le', { fatal: true }).decode(bytes.subarray(2))
    if (bytes[0] === 0xfe && bytes[1] === 0xff) return new TextDecoder('utf-16be', { fatal: true }).decode(bytes.subarray(2))
    if (bytes.includes(0)) return null
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  } catch {
    return null
  }
}

type Got = { text: string | null } | { error: string } | null

/** The file as text (null when it is not), read once per file. */
function useText(a: Attachment): Got {
  const [got, setGot] = useState<Got>(null)
  useEffect(() => {
    if (!a.download || (a.size ?? 0) > TEXT_MAX) return
    const stop = new AbortController()
    fetch(a.download, { credentials: 'same-origin', signal: stop.signal })
      .then(async (r) => {
        if (!r.ok) throw new Error(`The file did not load (${r.status})`)
        setGot({ text: decode(new Uint8Array(await r.arrayBuffer())) })
      })
      .catch((e: unknown) => {
        if (!stop.signal.aborted) setGot({ error: e instanceof Error ? e.message : String(e) })
      })
    return () => stop.abort()
  }, [a.download, a.size])
  return got
}

type View = 'rendered' | 'pretty' | 'table' | 'picture' | 'source'

const LANGUAGES: Record<string, string> = {
  ts: 'ts', tsx: 'tsx', js: 'js', jsx: 'jsx', mjs: 'js', cjs: 'js', json: 'json', jsonl: 'json',
  sh: 'bash', bash: 'bash', zsh: 'bash', ps1: 'bash', py: 'python',
}

/** Parsed once per text, not on every render of the dialog (a long document takes a while). */
const Rendered = memo(function Rendered({ text }: { text: string }) {
  return <Markdown text={text} />
})

function Readable({ a, svg }: { a: Attachment; svg: boolean }) {
  const got = useText(a)
  const text = got && 'text' in got ? got.text : null
  const ext = extOf(a)
  const json = useMemo(() => {
    if (text === null || ext !== 'json') return null
    try {
      return JSON.stringify(JSON.parse(text), null, 2)
    } catch {
      return null
    }
  }, [text, ext])
  const views: { value: View; label: string }[] = []
  if (svg) views.push({ value: 'picture', label: 'Picture' })
  // Rendering a document is a parse of all of it, seconds past a megabyte: a bigger one is shown
  // as its source.
  if (['md', 'markdown', 'mdx'].includes(ext) && (text === null || text.length <= RENDER_MAX)) {
    views.push({ value: 'rendered', label: 'Rendered' })
  }
  if (json !== null) views.push({ value: 'pretty', label: 'Indented' })
  if (['csv', 'tsv'].includes(ext)) views.push({ value: 'table', label: 'Table' })
  views.push({ value: 'source', label: 'Source' })
  // Null until the owner picks one: what can be shown is known only once the file has loaded (an
  // indented JSON needs it to parse), and the first view is the default.
  const [view, setView] = useState<View | null>(null)
  const shown = view !== null && views.some((v) => v.value === view) ? view : views[0].value

  // A picture needs no text: the orchestrator serves an SVG to draw, sandboxed.
  if (shown === 'picture') {
    return (
      <div className="fx-viewer">
        <SegmentedControl<View> size="sm" aria-label="How to show it" value={shown} onChange={setView} options={views} />
        <div className="fx-viewer__image">
          <img src={`${a.download}?view`} alt={a.title} />
        </div>
      </div>
    )
  }
  if ((a.size ?? 0) > TEXT_MAX) return <TooBig a={a} what="read" />
  if (!got) return <p className="fx-viewer__note">Loading…</p>
  if ('error' in got) {
    return (
      <p className="fx-viewer__note" data-tone="danger">
        {got.error}
      </p>
    )
  }
  if (text === null) {
    return (
      <p className="fx-viewer__note">
        {a.file_name} is not text this page can show{a.mime ? ` (${a.mime})` : ''}. Download it to open it.
      </p>
    )
  }
  let body: ReactNode
  if (shown === 'rendered') body = <Rendered text={text} />
  else if (shown === 'table') body = <Table text={text} tab={ext === 'tsv'} />
  else {
    const code = shown === 'pretty' && json !== null ? json : text
    const cut = code.length > SOURCE_MAX
    body = (
      <>
        {cut && (
          <p className="fx-viewer__note">
            The first {Math.round(SOURCE_MAX / 1000)} thousand characters of {Math.round(code.length / 1000)} thousand. Download it for the
            rest.
          </p>
        )}
        <CodeBlock
          code={cut ? code.slice(0, SOURCE_MAX) : code}
          language={LANGUAGES[ext]}
          filename={a.file_name ?? undefined}
          showLineNumbers
          wrap={!LANGUAGES[ext]}
        />
      </>
    )
  }
  return (
    <div className="fx-viewer">
      {views.length > 1 && (
        <SegmentedControl<View> size="sm" aria-label="How to show it" value={shown} onChange={setView} options={views} />
      )}
      {body}
    </div>
  )
}

/** Rows of a CSV (or TSV): fields split at the separator, quotes as RFC 4180 has them. Reading
 *  stops after `maxRows`, so a huge file costs only what is shown. */
function parseCsv(text: string, sep: string, maxRows: number): { rows: string[][]; more: boolean } {
  const rows: string[][] = []
  let row: string[] = []
  let field = ''
  let quoted = false
  for (let i = 0; i < text.length; i++) {
    const c = text[i]
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') {
        field += '"'
        i++
      } else if (c === '"') quoted = false
      else field += c
    } else if (c === '"' && field === '') quoted = true
    else if (c === sep) {
      row.push(field)
      field = ''
    } else if (c === '\n' || c === '\r') {
      if (c === '\r' && text[i + 1] === '\n') i++
      row.push(field)
      rows.push(row)
      row = []
      field = ''
      if (rows.length > maxRows) return { rows, more: i + 1 < text.length }
    } else field += c
  }
  if (field !== '' || row.length) {
    row.push(field)
    rows.push(row)
  }
  return { rows, more: false }
}

const TABLE_ROWS = 1000
const TABLE_COLS = 60

function Table({ text, tab }: { text: string; tab: boolean }) {
  const { rows, more } = useMemo(() => {
    const nl = text.indexOf('\n')
    const first = nl < 0 ? text : text.slice(0, nl)
    // A semicolon-separated export (a spreadsheet's in many locales) is still a CSV.
    const sep = tab ? '\t' : (first.match(/;/g)?.length ?? 0) > (first.match(/,/g)?.length ?? 0) ? ';' : ','
    return parseCsv(text, sep, TABLE_ROWS)
  }, [text, tab])
  if (!rows.length) return <p className="fx-viewer__note">It is empty.</p>
  const [head, ...body] = rows
  const wide = Math.max(...rows.map((r) => r.length))
  const width = Math.min(wide, TABLE_COLS)
  const shownRows = body.slice(0, TABLE_ROWS)
  return (
    <>
      {(more || body.length > TABLE_ROWS || wide > TABLE_COLS) && (
        <p className="fx-viewer__note">
          The first {shownRows.length} rows{more ? '' : ` of ${body.length}`} and {width} columns of {wide}. Download it for the rest.
        </p>
      )}
      <div className="fx-viewer__table">
        <table>
          <thead>
            <tr>
              {Array.from({ length: width }, (_, x) => (
                <th key={x}>{head[x] ?? ''}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {shownRows.map((r, y) => (
              <tr key={y}>
                {Array.from({ length: width }, (_, x) => (
                  <td key={x}>{r[x] ?? ''}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  )
}

const css = /* css */ `
.fx-viewer { display: flex; flex-direction: column; gap: 12px; min-width: 0; }
.fx-viewer__note { margin: 0; font-size: 13px; line-height: 20px; color: var(--aui-muted, #737373); }
.fx-viewer__note[data-tone='danger'] { color: var(--aui-danger, #c4320a); }
.fx-viewer__image { display: grid; place-items: center; padding: 12px; border-radius: var(--aui-radius, 10px); background: repeating-conic-gradient(var(--aui-subtle, #f4f4f5) 0 25%, transparent 0 50%) 0 0 / 16px 16px; }
.fx-viewer__image > img { display: block; max-width: 100%; max-height: 72vh; height: auto; }
.fx-viewer__pdf { display: block; width: 100%; height: 75vh; border: 0; border-radius: var(--aui-radius, 10px); background: var(--aui-subtle, #f4f4f5); }
.fx-viewer__table { overflow: auto; max-height: 70vh; border: 1px solid var(--aui-border, #e6e6e8); border-radius: var(--aui-radius, 10px); }
.fx-viewer__table table { border-collapse: collapse; font-size: 12.5px; font-variant-numeric: tabular-nums; }
.fx-viewer__table :where(th, td) { padding: 5px 10px; border-bottom: 1px solid var(--aui-border, #e6e6e8); text-align: left; vertical-align: top; white-space: pre-wrap; max-width: 420px; overflow-wrap: anywhere; }
.fx-viewer__table th { position: sticky; top: 0; background: var(--aui-subtle, #f4f4f5); font-weight: 600; }
.fx-viewer__open { display: inline-flex; align-items: center; gap: 6px; margin-right: auto; font-size: 13px; color: var(--aui-ink, #171717); text-decoration: underline; text-underline-offset: 2px; text-decoration-color: var(--aui-border-strong, #d4d4d8); }
`

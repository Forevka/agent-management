import type { ReactNode } from 'react'
import { CodeBlock } from '@/components/ui/code-block'

/*
 * Markdown, read: the text an agent wrote (a reply draft, a plan, notes) shown as a document.
 *
 * Ours, to the contract in DESIGN.md: one file, styles beside it, colours from `--aui-*` tokens.
 * The text is untrusted, so it only ever becomes React elements, never HTML: a tag in it is shown
 * as text, a link works only when it is http(s) or mailto (and opens in a new tab), and an image
 * is a link to it, never fetched (the page loads nothing from the internet). Fenced code goes to
 * affectUI's Code Block.
 *
 * What it reads is the common part of CommonMark and GitHub's: headings, paragraphs, lists (nested
 * by indent, with task boxes), quotes, fenced code, tables, rules, and inline code, emphasis,
 * strikethrough, links and bare URLs. Anything else stays as the text it is.
 */

export function Markdown({ text }: { text: string }) {
  const lines = text.replace(/\r\n?/g, '\n').split('\n')
  return (
    <div className="fx-md">
      <style href="fx-md" precedence="default">
        {css}
      </style>
      {blocks(lines, 'b')}
    </div>
  )
}

// The text is an agent's, so it may be hostile: every pattern below runs in time linear in its
// line (none has two quantifiers that can take the same characters), a line longer than
// `MAX_LINE` is shown as it is without being parsed, nesting stops at `MAX_DEPTH`, and a table
// shows at most `MAX_ROWS` by `MAX_COLS`. One file must not be able to hang or blank the page.
const MAX_LINE = 4000
const MAX_DEPTH = 16
const MAX_ROWS = 1000
const MAX_COLS = 60

const FENCE = /^ {0,3}(`{3,}|~{3,})[ \t]*([\w+#.-]*)/
const HEADING = /^ {0,3}(#{1,6})(?:[ \t]+(.*))?$/
const ITEM = /^([ \t]*)([-*+]|\d{1,9}[.)])[ \t]+(.*)$/
const QUOTE = /^ {0,3}>[ \t]?(.*)$/

const blank = (l: string) => l.trim() === ''
const indentOf = (l: string) => l.length - l.trimStart().length
const long = (l: string) => l.length > MAX_LINE

/** A heading's text without its closing `#`s, which close it only after a space (`C#` stays). */
function headingText(s: string): string {
  const t = s.trimEnd()
  let end = t.length
  while (end > 0 && t[end - 1] === '#') end--
  return (end === 0 ? '' : end < t.length && (t[end - 1] === ' ' || t[end - 1] === '\t') ? t.slice(0, end) : t).trim()
}

/** `---`, `***` or `___` (three or more, spaces between allowed). */
function rule(l: string): boolean {
  if (indentOf(l) > 3) return false
  const t = l.trim()
  const c = t[0]
  if (c !== '-' && c !== '*' && c !== '_') return false
  let n = 0
  for (const ch of t) {
    if (ch === c) n++
    else if (ch !== ' ' && ch !== '\t') return false
  }
  return n >= 3
}

/** A table's delimiter row (`|---|:--:|`), with as many cells as its header. */
function tableAt(head: string, sep: string | undefined): boolean {
  if (sep === undefined || !head.includes('|') || !sep.includes('-') || long(head) || long(sep)) return false
  const parts = cells(sep)
  return parts.length === cells(head).length && parts.every((c) => /^:?-+:?$/.test(c))
}

/** A line that starts a block of its own, so a paragraph stops before it. */
function starts(l: string, next?: string): boolean {
  if (long(l)) return false
  return FENCE.test(l) || HEADING.test(l) || rule(l) || QUOTE.test(l) || ITEM.test(l) || tableAt(l, next)
}

function blocks(lines: string[], key: string, depth = 0): ReactNode[] {
  // Nested past reason (quotes in quotes, lists in lists): the rest is shown as it is.
  if (depth > MAX_DEPTH) return [<p key={key}>{lines.join('\n')}</p>]
  const out: ReactNode[] = []
  let i = 0
  while (i < lines.length) {
    const l = lines[i]
    const k = `${key}.${i}`
    if (blank(l)) {
      i++
      continue
    }
    if (long(l)) {
      out.push(<p key={k}>{l}</p>)
      i++
      continue
    }
    const fence = FENCE.exec(l)
    if (fence) {
      const close = closer(fence[1])
      const body: string[] = []
      i++
      while (i < lines.length && !close(lines[i])) body.push(lines[i++])
      i++
      out.push(<CodeBlock key={k} code={body.join('\n')} language={fence[2] || undefined} className="fx-md__code" />)
      continue
    }
    const heading = HEADING.exec(l)
    if (heading) {
      const Tag = `h${heading[1].length}` as 'h1'
      out.push(<Tag key={k}>{inline(headingText(heading[2] ?? ''), k)}</Tag>)
      i++
      continue
    }
    if (rule(l)) {
      out.push(<hr key={k} />)
      i++
      continue
    }
    if (QUOTE.test(l)) {
      const body: string[] = []
      while (i < lines.length && !blank(lines[i])) {
        const q = long(lines[i]) ? null : QUOTE.exec(lines[i])
        body.push(q ? q[1] : lines[i])
        i++
      }
      out.push(<blockquote key={k}>{blocks(body, k, depth + 1)}</blockquote>)
      continue
    }
    if (ITEM.test(l)) {
      const [node, next] = list(lines, i, k, depth)
      out.push(node)
      i = next
      continue
    }
    if (tableAt(l, lines[i + 1])) {
      const rows: string[] = [l]
      i += 2
      while (i < lines.length && !blank(lines[i]) && lines[i].includes('|')) rows.push(lines[i++])
      out.push(table(rows, k))
      continue
    }
    const para: string[] = [l]
    i++
    while (i < lines.length && !blank(lines[i]) && !starts(lines[i], lines[i + 1])) para.push(lines[i++])
    out.push(<p key={k}>{paragraph(para, k)}</p>)
  }
  return out
}

/** What closes a fence opened with `mark`: the same character, at least as many. */
function closer(mark: string): (l: string) => boolean {
  return (l) => {
    const t = l.trim()
    return indentOf(l) <= 3 && t.length >= mark.length && [...t].every((c) => c === mark[0])
  }
}

/** A list from line `at`: its items, each with what belongs to it (its continuation lines and
 *  whatever is indented past its marker, a nested list or a fence included). */
function list(lines: string[], at: number, key: string, depth: number): [ReactNode, number] {
  const first = ITEM.exec(lines[at])!
  const base = first[1].length
  const ordered = /\d/.test(first[2])
  const sameList = (l: string | undefined) => {
    const m = l === undefined || long(l) ? null : ITEM.exec(l)
    return !!m && m[1].length === base && /\d/.test(m[2]) === ordered
  }
  const items: { body: string[]; check: boolean | null }[] = []
  let i = at
  while (i < lines.length && sameList(lines[i])) {
    const m = ITEM.exec(lines[i])!
    const pad = base + m[2].length + 1
    let text = m[3]
    let check: boolean | null = null
    const box = /^\[([ xX])\][ \t]+(.*)$/.exec(text)
    if (box) {
      check = box[1] !== ' '
      text = box[2]
    }
    const body = [text]
    i++
    // A fence inside the item runs to its close whatever is in it (a `# comment`, a `- x`).
    let fence: ((l: string) => boolean) | null = FENCE.test(text) ? closer(FENCE.exec(text)![1]) : null
    while (i < lines.length) {
      const l = lines[i]
      const own = l.slice(Math.min(pad, indentOf(l)))
      if (fence) {
        body.push(own)
        if (fence(own)) fence = null
        i++
        continue
      }
      if (blank(l)) {
        // A blank line ends the item; what follows indented into it is still the item's, and an
        // item of the same list after it continues the list.
        if (i + 1 < lines.length && indentOf(lines[i + 1]) > base && !blank(lines[i + 1])) {
          body.push('')
          i++
          continue
        }
        if (sameList(lines[i + 1])) i++
        break
      }
      if (indentOf(l) > base) {
        body.push(own)
        if (!long(own) && FENCE.test(own)) fence = closer(FENCE.exec(own)![1])
      } else if (sameList(l) || starts(l, lines[i + 1])) break
      else body.push(l.trimStart()) // a lazy continuation of the item's text
      i++
    }
    items.push({ body, check })
  }
  const children = items.map((it, n) => {
    const k = `${key}.${n}`
    // An item of one line reads as a line, not as a paragraph with margins.
    const tight = it.body.length === 1 && !long(it.body[0])
    return (
      <li key={k} data-task={it.check === null ? undefined : it.check ? 'done' : 'open'}>
        {it.check !== null && (
          <span className="fx-md__box" aria-label={it.check ? 'done' : 'not done'}>
            {it.check ? '☑' : '☐'}
          </span>
        )}
        {tight ? inline(it.body[0], k) : blocks(it.body, k, depth + 1)}
      </li>
    )
  })
  const startAt = ordered ? Number.parseInt(first[2], 10) : 1
  return [
    ordered ? (
      <ol key={key} start={startAt !== 1 ? startAt : undefined}>
        {children}
      </ol>
    ) : (
      <ul key={key}>{children}</ul>
    ),
    i,
  ]
}

function cells(row: string): string[] {
  let r = row.trim()
  if (r.startsWith('|')) r = r.slice(1)
  if (r.endsWith('|') && !r.endsWith('\\|')) r = r.slice(0, -1)
  // `\|` is a pipe inside a cell.
  return r.split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, '|'))
}

function table(rows: string[], key: string): ReactNode {
  const [whole, ...body] = rows.map(cells)
  const head = whole.slice(0, MAX_COLS)
  return (
    <div key={key} className="fx-md__table">
      {(body.length > MAX_ROWS || whole.length > MAX_COLS) && (
        <p className="fx-md__cut">
          The first {Math.min(body.length, MAX_ROWS)} rows and {head.length} columns of {body.length} by {whole.length}.
        </p>
      )}
      <table>
        <thead>
          <tr>
            {head.map((c, n) => (
              <th key={n}>{inline(c, `${key}.h${n}`)}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {body.slice(0, MAX_ROWS).map((r, y) => (
            <tr key={y}>
              {head.map((_, x) => (
                <td key={x}>{inline(r[x] ?? '', `${key}.${y}.${x}`)}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

/** A paragraph's lines: joined as one text, with a hard break where a line ends in two spaces
 *  or a backslash. */
function paragraph(lines: string[], key: string): ReactNode[] {
  const out: ReactNode[] = []
  lines.forEach((l, n) => {
    const hard = (l.endsWith('  ') || l.endsWith('\\')) && n < lines.length - 1
    const text = (l.endsWith('\\') ? l.slice(0, -1) : l).trim()
    out.push(...(long(text) ? [text] : inline(text, `${key}.${n}`)))
    if (n < lines.length - 1) out.push(hard ? <br key={`${key}.${n}br`} /> : ' ')
  })
  return out
}

const SAFE_URL = /^(https?:\/\/|mailto:)/i

function link(href: string, children: ReactNode, key: string): ReactNode {
  const url = href.trim().replace(/^<|>$/g, '')
  if (!SAFE_URL.test(url)) return <span key={key}>{children}</span>
  return (
    <a key={key} href={url} target="_blank" rel="noopener noreferrer" className="fx-link">
      {children}
    </a>
  )
}

/** Whether `c` may open or close emphasis made of `_`: not inside a word, so snake_case stays. */
const word = (c: string | undefined) => c !== undefined && /[\p{L}\p{N}]/u.test(c)

/** Inline text: code, links, images (as links), bare URLs, emphasis, strikethrough. */
function inline(s: string, key: string): ReactNode[] {
  const out: ReactNode[] = []
  let text = ''
  const flush = () => {
    if (text) out.push(text)
    text = ''
  }
  let i = 0
  let n = 0
  const k = () => `${key}.${n++}`
  while (i < s.length) {
    const c = s[i]
    // An escaped character is itself.
    if (c === '\\' && i + 1 < s.length && /[\\`*_{}[\]()#+\-.!|~<>]/.test(s[i + 1])) {
      text += s[i + 1]
      i += 2
      continue
    }
    if (c === '`') {
      const ticks = /^`+/.exec(s.slice(i))![0]
      const end = s.indexOf(ticks, i + ticks.length)
      if (end > 0) {
        flush()
        out.push(<code key={k()}>{s.slice(i + ticks.length, end).trim()}</code>)
        i = end + ticks.length
        continue
      }
    }
    const image = c === '!' && s[i + 1] === '[' ? /^!\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/.exec(s.slice(i)) : null
    if (image) {
      flush()
      out.push(link(image[2], `Image: ${image[1] || image[2]}`, k()))
      i += image[0].length
      continue
    }
    const anchor = c === '[' ? /^\[((?:[^[\]]|\[[^\]]*\])*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/.exec(s.slice(i)) : null
    if (anchor) {
      flush()
      const id = k()
      out.push(link(anchor[2], inline(anchor[1], id), id))
      i += anchor[0].length
      continue
    }
    const auto = c === '<' ? /^<((?:https?:\/\/|mailto:)[^>\s]+)>/i.exec(s.slice(i)) : null
    if (auto) {
      flush()
      out.push(link(auto[1], auto[1], k()))
      i += auto[0].length
      continue
    }
    const bare = (c === 'h' || c === 'H') && !word(s[i - 1]) ? /^https?:\/\/[^\s<>"')\]]+[^\s<>"')\].,;:!?]/i.exec(s.slice(i)) : null
    if (bare) {
      flush()
      out.push(link(bare[0], bare[0], k()))
      i += bare[0].length
      continue
    }
    if (c === '~' && s[i + 1] === '~') {
      const end = s.indexOf('~~', i + 2)
      if (end > i + 2 && s[i + 2] !== ' ') {
        flush()
        const id = k()
        out.push(<del key={id}>{inline(s.slice(i + 2, end), id)}</del>)
        i = end + 2
        continue
      }
    }
    if (c === '*' || c === '_') {
      const double = s[i + 1] === c
      const mark = double ? c + c : c
      const opens = s[i + mark.length] !== undefined && s[i + mark.length] !== ' ' && (c === '*' || !word(s[i - 1]))
      if (opens) {
        let end = s.indexOf(mark, i + mark.length + 1)
        // A single mark must not close on the first half of a double one.
        while (end > 0 && !double && s[end + 1] === c) end = s.indexOf(mark, end + 2)
        // Only the first closer is tried: looking on past one that does not close would make a
        // line of many marks quadratic.
        if (end > 0 && (s[end - 1] === ' ' || (c === '_' && word(s[end + mark.length])))) end = -1
        if (end > 0) {
          flush()
          const id = k()
          const inner = inline(s.slice(i + mark.length, end), id)
          out.push(double ? <strong key={id}>{inner}</strong> : <em key={id}>{inner}</em>)
          i = end + mark.length
          continue
        }
      }
    }
    text += c
    i++
  }
  flush()
  return out
}

const css = /* css */ `
.fx-md {
  --fx-md-ink: var(--aui-ink, #171717);
  --fx-md-muted: var(--aui-muted, #737373);
  --fx-md-line: var(--aui-border, #e6e6e8);
  --fx-md-subtle: var(--aui-subtle, #f4f4f5);
  color: var(--fx-md-ink);
  font-size: 14px;
  line-height: 1.6;
  overflow-wrap: anywhere;
}
:where(.dark, [data-theme='dark']) .fx-md {
  --fx-md-ink: var(--aui-ink, #ededed);
  --fx-md-muted: var(--aui-muted, #8b8b92);
  --fx-md-line: var(--aui-border, #2a2a2e);
  --fx-md-subtle: var(--aui-subtle, #111113);
}
.fx-md > :first-child { margin-top: 0; }
.fx-md > :last-child { margin-bottom: 0; }
.fx-md :where(p, ul, ol, blockquote, .fx-md__table, .fx-md__code, hr) { margin: 0 0 12px; }
.fx-md :where(h1, h2, h3, h4, h5, h6) { margin: 20px 0 8px; line-height: 1.3; font-weight: 600; letter-spacing: -0.01em; }
.fx-md h1 { font-size: 22px; }
.fx-md h2 { font-size: 18px; padding-bottom: 4px; border-bottom: 1px solid var(--fx-md-line); }
.fx-md h3 { font-size: 16px; }
.fx-md :where(h4, h5, h6) { font-size: 14px; }
.fx-md :where(ul, ol) { padding-left: 22px; }
.fx-md li { margin: 2px 0; }
.fx-md li > :where(p, ul, ol, .fx-md__code) { margin: 4px 0; }
.fx-md li[data-task] { list-style: none; margin-left: -18px; }
.fx-md__box { display: inline-block; width: 18px; color: var(--fx-md-muted); }
.fx-md li[data-task='done'] { color: var(--fx-md-muted); }
.fx-md blockquote { padding: 2px 0 2px 12px; border-left: 3px solid var(--fx-md-line); color: var(--fx-md-muted); }
.fx-md code { padding: 1px 5px; border-radius: 5px; background: var(--fx-md-subtle); font-family: var(--aui-font-mono, ui-monospace, SFMono-Regular, Menlo, monospace); font-size: 0.88em; }
.fx-md hr { border: 0; border-top: 1px solid var(--fx-md-line); }
.fx-md__table { overflow-x: auto; }
.fx-md table { border-collapse: collapse; font-size: 13px; }
.fx-md :where(th, td) { padding: 6px 10px; border: 1px solid var(--fx-md-line); text-align: left; vertical-align: top; }
.fx-md th { background: var(--fx-md-subtle); font-weight: 600; }
`

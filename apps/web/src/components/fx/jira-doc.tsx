import type { ReactNode } from 'react'
import { Badge, type BadgeTone } from '@/components/ui/badge'
import { CodeBlock } from '@/components/ui/code-block'

/*
 * JiraDoc – a Jira description laid out as Jira shows it: headings, lists, tables, code, panels,
 * links. The orchestrator reads it as Jira's own document format and cleans it into a small tree
 * first (`jira::adf_doc`: a fixed list of node types, http(s) links only, bounded); this checks
 * the same list again and builds React elements from it, so whatever a ticket says is shown as
 * text and nothing in it is ever markup. A node this does not know shows its text.
 *
 * Links open in a new tab and only when they are http(s). Attachments need Jira's login, so each
 * is a labelled chip that opens the ticket. Ours, to the `fx/` contract: one file, styles beside
 * it, `--aui-*` tokens, dark mode by ancestor.
 */

export type DocNode = {
  type: string
  content?: DocNode[]
  text?: string
  marks?: { type: string; href?: string }[]
  level?: number
  order?: number
  language?: string
  panelType?: string
  title?: string
  done?: boolean
  color?: string
  timestamp?: string
  label?: string
  colspan?: number
  rowspan?: number
}

/** An http(s) URL, checked again here: anything else is not a link. */
function safeHref(href: string | undefined): string | null {
  if (!href) return null
  try {
    const u = new URL(href)
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.href : null
  } catch {
    return null
  }
}

/** A merged cell's span, as the orchestrator bounded it; one is no span at all. */
const span = (n: number | undefined) => (n && n > 1 ? Math.min(100, Math.floor(n)) : undefined)

const STATUS_TONE: Record<string, BadgeTone> = {
  neutral: 'neutral',
  purple: 'purple',
  blue: 'info',
  red: 'danger',
  yellow: 'warning',
  green: 'success',
}

/** Plain text of a node and everything in it (a code block's code, say). */
function textOf(n: DocNode): string {
  if (n.type === 'text') return n.text ?? ''
  if (n.type === 'hardBreak') return '\n'
  return (n.content ?? []).map(textOf).join('')
}

function Marked({ node }: { node: DocNode }) {
  let out: ReactNode = node.text ?? ''
  let href: string | null = null
  for (const m of node.marks ?? []) {
    switch (m.type) {
      case 'strong':
        out = <strong>{out}</strong>
        break
      case 'em':
        out = <em>{out}</em>
        break
      case 'code':
        out = <code className="fx-jdoc__code">{out}</code>
        break
      case 'strike':
        out = <s>{out}</s>
        break
      case 'underline':
        out = <u>{out}</u>
        break
      case 'link':
        href = safeHref(m.href)
        break
    }
  }
  return href ? (
    <a href={href} target="_blank" rel="noopener noreferrer nofollow" className="fx-jdoc__link">
      {out}
    </a>
  ) : (
    <>{out}</>
  )
}

function Nodes({ nodes, issueUrl }: { nodes?: DocNode[]; issueUrl?: string }) {
  return <>{(nodes ?? []).map((n, i) => <Node key={i} n={n} issueUrl={issueUrl} />)}</>
}

function Node({ n, issueUrl }: { n: DocNode; issueUrl?: string }): ReactNode {
  const kids = <Nodes nodes={n.content} issueUrl={issueUrl} />
  switch (n.type) {
    case 'text':
      return <Marked node={n} />
    case 'hardBreak':
      return <br />
    case 'paragraph':
      return <p className="fx-jdoc__p">{kids}</p>
    case 'heading': {
      const level = Math.min(6, Math.max(1, n.level ?? 3))
      return (
        <p className="fx-jdoc__h" data-level={level} role="heading" aria-level={level}>
          {kids}
        </p>
      )
    }
    case 'bulletList':
      return <ul className="fx-jdoc__list">{kids}</ul>
    case 'orderedList':
      return (
        <ol className="fx-jdoc__list" start={n.order && n.order > 1 ? n.order : undefined}>
          {kids}
        </ol>
      )
    case 'listItem':
      return <li>{kids}</li>
    case 'taskList':
      return <ul className="fx-jdoc__list fx-jdoc__tasks">{kids}</ul>
    case 'taskItem':
      return (
        <li data-done={n.done ? '' : undefined}>
          <span className="fx-jdoc__box" role="img" aria-label={n.done ? 'done' : 'not done'}>
            {n.done ? '✓' : ''}
          </span>
          {/* A task holds its words directly: one box beside them, not a column per run. */}
          <span className="fx-jdoc__task">{kids}</span>
        </li>
      )
    case 'blockquote':
      return <blockquote className="fx-jdoc__quote">{kids}</blockquote>
    case 'rule':
      return <hr className="fx-jdoc__rule" />
    case 'codeBlock':
      return <CodeBlock code={textOf(n)} language={n.language || undefined} wrap maxHeight={360} copyable />
    case 'panel':
      return (
        <div className="fx-jdoc__panel" data-kind={n.panelType ?? 'info'}>
          {kids}
        </div>
      )
    case 'expand':
      return (
        <details className="fx-jdoc__expand">
          <summary>{n.title || 'More'}</summary>
          {kids}
        </details>
      )
    case 'table':
      return (
        <div className="fx-jdoc__table">
          <table>
            <tbody>{kids}</tbody>
          </table>
        </div>
      )
    case 'tableRow':
      return <tr>{kids}</tr>
    case 'tableHeader':
      return (
        <th colSpan={span(n.colspan)} rowSpan={span(n.rowspan)}>
          {kids}
        </th>
      )
    case 'tableCell':
      return (
        <td colSpan={span(n.colspan)} rowSpan={span(n.rowspan)}>
          {kids}
        </td>
      )
    case 'status':
      return (
        <Badge tone={STATUS_TONE[n.color ?? ''] ?? 'neutral'} size="sm">
          {n.text}
        </Badge>
      )
    case 'date': {
      const d = new Date(Number(n.timestamp))
      // A Jira date is a day, stored as its UTC midnight: read in UTC, it is the same day anywhere.
      return <>{Number.isNaN(d.getTime()) ? '' : d.toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC' })}</>
    }
    case 'media':
      return issueUrl ? (
        <a href={issueUrl} target="_blank" rel="noopener noreferrer nofollow" className="fx-jdoc__media" title="Open the ticket in Jira to see it">
          {n.label || 'Attachment'}
        </a>
      ) : (
        <span className="fx-jdoc__media">{n.label || 'Attachment'}</span>
      )
    case 'truncated':
      return <p className="fx-jdoc__cut">The rest is in Jira.</p>
    case 'doc':
      return kids
    default:
      // A node the page does not know: its text, never anything else.
      return n.text ? <>{n.text}</> : kids
  }
}

export function JiraDoc({ doc, issueUrl, className }: { doc: DocNode; issueUrl?: string; className?: string }) {
  return (
    <div className={['fx-jdoc', className].filter(Boolean).join(' ')}>
      <style href="fx-jira-doc" precedence="default">
        {css}
      </style>
      <Nodes nodes={doc.content} issueUrl={safeHref(issueUrl) ?? undefined} />
    </div>
  )
}

const css = /* css */ `
.fx-jdoc { display: flex; flex-direction: column; gap: 8px; min-width: 0; font-size: 13.5px; line-height: 1.55; color: var(--aui-ink, #171717); overflow-wrap: anywhere; }
.fx-jdoc :where(p, ul, ol, blockquote, table) { margin: 0; }
.fx-jdoc__h { margin: 4px 0 0; font-weight: 600; color: var(--aui-ink, #171717); }
.fx-jdoc__h[data-level='1'] { font-size: 17px; }
.fx-jdoc__h[data-level='2'] { font-size: 15.5px; }
.fx-jdoc__h[data-level='3'] { font-size: 14.5px; }
.fx-jdoc__h:is([data-level='4'], [data-level='5'], [data-level='6']) { font-size: 13.5px; }
.fx-jdoc__list { padding-left: 22px; display: flex; flex-direction: column; gap: 2px; }
.fx-jdoc__list li > .fx-jdoc__p { display: inline; }
.fx-jdoc__list li > .fx-jdoc__p + .fx-jdoc__p { display: block; }
.fx-jdoc__tasks { list-style: none; padding-left: 2px; }
.fx-jdoc__tasks li { display: flex; gap: 8px; align-items: baseline; }
.fx-jdoc__task { min-width: 0; }
.fx-jdoc__tasks .fx-jdoc__tasks { padding-left: 22px; }
.fx-jdoc__tasks li[data-done] { color: var(--aui-muted, #737373); text-decoration: line-through; }
.fx-jdoc__box { flex: none; display: inline-grid; place-items: center; width: 14px; height: 14px; border-radius: 4px; box-shadow: inset 0 0 0 1px var(--aui-border-strong, #d4d4d8); font-size: 10px; line-height: 1; text-decoration: none; }
.fx-jdoc__code { padding: 1px 5px; border-radius: 5px; background: var(--aui-subtle, #f4f4f5); font-family: var(--aui-font-mono, ui-monospace, SFMono-Regular, Menlo, monospace); font-size: 0.92em; }
.fx-jdoc__link { color: inherit; text-decoration: underline; text-underline-offset: 2px; text-decoration-color: var(--aui-border-strong, #d4d4d8); }
.fx-jdoc__link:hover { text-decoration-color: currentColor; }
.fx-jdoc__quote { padding: 2px 0 2px 12px; border-left: 2px solid var(--aui-border-strong, #d4d4d8); color: var(--aui-muted, #737373); }
.fx-jdoc__rule { width: 100%; height: 0; margin: 4px 0; border: 0; border-top: 1px solid var(--aui-border, #e6e6e8); }
.fx-jdoc__panel { display: flex; flex-direction: column; gap: 6px; padding: 10px 12px; border-radius: var(--aui-radius, 10px); background: var(--aui-info-soft, #eaf1ff); border: 1px solid color-mix(in srgb, var(--aui-info, #2456d6) 22%, transparent); }
.fx-jdoc__panel[data-kind='warning'], .fx-jdoc__panel[data-kind='note'] { background: var(--aui-warning-soft, #fff1e0); border-color: color-mix(in srgb, var(--aui-warning, #b25e00) 22%, transparent); }
.fx-jdoc__panel[data-kind='error'] { background: var(--aui-danger-soft, #fdecea); border-color: color-mix(in srgb, var(--aui-danger, #c4320a) 22%, transparent); }
.fx-jdoc__panel:is([data-kind='success'], [data-kind='tip']) { background: var(--aui-success-soft, #e6f6ed); border-color: color-mix(in srgb, var(--aui-success, #1e8a4f) 22%, transparent); }
.fx-jdoc__expand { padding: 6px 10px; border-radius: var(--aui-radius, 10px); box-shadow: inset 0 0 0 1px var(--aui-border, #e6e6e8); }
.fx-jdoc__expand > summary { cursor: pointer; font-weight: 500; }
.fx-jdoc__expand[open] > summary { margin-bottom: 6px; }
.fx-jdoc__table { overflow-x: auto; border-radius: var(--aui-radius, 10px); box-shadow: inset 0 0 0 1px var(--aui-border, #e6e6e8); scrollbar-width: thin; }
.fx-jdoc__table table { border-collapse: collapse; min-width: 100%; font-size: 12.5px; }
.fx-jdoc__table :where(th, td) { padding: 6px 10px; border-bottom: 1px solid var(--aui-border, #e6e6e8); text-align: left; vertical-align: top; }
.fx-jdoc__table :where(th, td) + :where(th, td) { border-left: 1px solid var(--aui-border, #e6e6e8); }
.fx-jdoc__table tr:last-child > * { border-bottom: 0; }
.fx-jdoc__table th { background: var(--aui-subtle, #f4f4f5); font-weight: 600; }
.fx-jdoc__media { display: inline-flex; align-items: center; height: 22px; padding: 0 8px; border-radius: 6px; background: var(--aui-subtle, #f4f4f5); color: var(--aui-muted, #737373); font-size: 12px; text-decoration: none; }
a.fx-jdoc__media:hover { color: var(--aui-ink, #171717); }
.fx-jdoc__media { align-self: flex-start; }
.fx-jdoc__cut { color: var(--aui-muted, #737373); font-size: 12.5px; font-style: italic; }
`

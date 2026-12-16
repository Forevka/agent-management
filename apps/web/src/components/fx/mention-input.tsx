import { useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import { TextArea } from '@/components/ui/text-area'

/*
 * Mention input – a message box where `@` names something on the page: typing `@` opens a list
 * of what can be named (a board's cards), narrowed as one types; the arrow keys and Enter or Tab
 * pick, Escape closes it; picking writes the thing's code (`A-27`, `BIOINS-6250`, `note:12`) in
 * place of what was typed. Enter sends, Shift+Enter starts a new line.
 *
 * The code is all that is written: the reader (an agent) looks it up with its own tools, so
 * nothing is inlined and nothing it may not read is handed to it.
 *
 * Ours, to the `fx/` contract, around affectUI's Text Area: one file, styles injected beside it,
 * colour from `--aui-*` tokens, dark mode by ancestor, reduced motion honoured. The list is an
 * ARIA combobox's listbox, so a screen reader hears the option the keys are on.
 */

export type Mention = {
  /** What is written: `A-27`, `BIOINS-6250`, `D-3`, `Q-304`, `note:12`. */
  code: string
  /** What it is, to find it by: a title, a note's first line. */
  label: string
  /** A word for its kind, shown beside it: "ticket", "file". */
  kind?: string
}

export type MentionInputProps = {
  value: string
  onChange: (value: string) => void
  mentions: Mention[]
  /** Enter without Shift; the text as it is. */
  onSend: (text: string) => void
  label?: ReactNode
  placeholder?: string
  hint?: ReactNode
  disabled?: boolean
  minRows?: number
  maxRows?: number
  className?: string
}

/** How many choices the list shows at once: enough to pick from, few enough to read. */
const SHOWN = 8

/** The `@` being typed right before the caret, and what follows it so far. */
function typing(text: string, caret: number): { at: number; query: string } | null {
  const m = /(^|\s)@([^\s@]*)$/.exec(text.slice(0, caret))
  if (!m) return null
  return { at: caret - m[2].length - 1, query: m[2] }
}

export function MentionInput({
  value,
  onChange,
  mentions,
  onSend,
  label,
  placeholder,
  hint,
  disabled,
  minRows = 2,
  maxRows = 8,
  className,
}: MentionInputProps) {
  const area = useRef<HTMLTextAreaElement | null>(null)
  const listId = useId()
  const [open, setOpen] = useState<{ at: number; query: string } | null>(null)
  const [active, setActive] = useState(0)

  const q = open?.query.toLowerCase() ?? ''
  const choices = open
    ? mentions.filter((m) => !q || m.code.toLowerCase().includes(q) || m.label.toLowerCase().includes(q)).slice(0, SHOWN)
    : []
  const shown = open !== null && choices.length > 0
  const current = Math.min(active, Math.max(0, choices.length - 1))

  const follow = (el: HTMLTextAreaElement) => {
    const next = typing(el.value, el.selectionStart ?? el.value.length)
    // A new `@` starts at the top of the list; typing on narrows it from where it was.
    if (!next || open?.at !== next.at) setActive(0)
    setOpen(next)
  }

  const pick = (m: Mention) => {
    const el = area.current
    if (!el || !open) return
    const caret = el.selectionStart ?? value.length
    const before = value.slice(0, open.at)
    const after = value.slice(caret)
    const insert = `${m.code}${after.startsWith(' ') ? '' : ' '}`
    onChange(before + insert + after)
    setOpen(null)
    const to = before.length + insert.length
    // After React has put the new text in: the caret goes right after what was picked.
    requestAnimationFrame(() => {
      el.focus()
      el.setSelectionRange(to, to)
    })
  }

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing) return
    if (shown) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault()
        const n = choices.length
        setActive((current + (e.key === 'ArrowDown' ? 1 : n - 1)) % n)
        return
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault()
        pick(choices[current])
        return
      }
    }
    if (open && e.key === 'Escape') {
      // Only the list closes: a sheet or dialog around the box stays open.
      e.preventDefault()
      setOpen(null)
      return
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault()
      if (value.trim() && !disabled) onSend(value)
    }
  }

  return (
    <div className={['fx-mention', className].filter(Boolean).join(' ')}>
      <style href="fx-mention" precedence="default">
        {css}
      </style>
      {shown && (
        <ul className="fx-mention__list" id={listId} role="listbox" aria-label="Cards to name">
          {choices.map((m, i) => (
            <li
              key={m.code}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === current}
              className="fx-mention__option"
              data-active={i === current || undefined}
              // The box keeps the focus, and with it the caret the code goes in at.
              onMouseDown={(e) => {
                e.preventDefault()
                pick(m)
              }}
              onMouseEnter={() => setActive(i)}
            >
              <span className="fx-mention__code">{m.code}</span>
              <span className="fx-mention__label">{m.label}</span>
              {m.kind && <span className="fx-mention__kind">{m.kind}</span>}
            </li>
          ))}
        </ul>
      )}
      <TextArea
        ref={area}
        label={label}
        hint={hint}
        placeholder={placeholder}
        disabled={disabled}
        minRows={minRows}
        maxRows={maxRows}
        value={value}
        role="combobox"
        aria-expanded={shown}
        aria-controls={shown ? listId : undefined}
        aria-activedescendant={shown ? `${listId}-${current}` : undefined}
        aria-autocomplete="list"
        onChange={(e) => {
          onChange(e.currentTarget.value)
          follow(e.currentTarget)
        }}
        onSelect={(e) => follow(e.currentTarget)}
        onBlur={() => setOpen(null)}
        onKeyDown={onKeyDown}
      />
    </div>
  )
}

const css = /* css */ `
.fx-mention {
  --fx-mention-ink: var(--aui-ink, #171717);
  --fx-mention-muted: var(--aui-muted, #737373);
  --fx-mention-line: var(--aui-border, #e5e5e5);
  --fx-mention-pop: var(--aui-overlay, #ffffff);
  --fx-mention-hot: var(--aui-subtle, #f0f0f0);
  position: relative;
  min-width: 0;
}
:where(.dark, [data-theme="dark"]) .fx-mention {
  --fx-mention-ink: var(--aui-ink, #ededed);
  --fx-mention-muted: var(--aui-muted, #8b8b92);
  --fx-mention-line: var(--aui-border, #2a2a2e);
  --fx-mention-pop: var(--aui-overlay, #19191b);
  --fx-mention-hot: var(--aui-subtle, #111113);
}
.fx-mention__list {
  position: absolute;
  left: 0;
  right: 0;
  bottom: calc(100% + 6px);
  z-index: 20;
  margin: 0;
  padding: 4px;
  list-style: none;
  max-height: 280px;
  overflow-y: auto;
  border-radius: var(--aui-radius, 10px);
  background: var(--fx-mention-pop);
  box-shadow: var(--aui-shadow-popover, 0 0 0 1px rgba(0, 0, 0, 0.06), 0 12px 32px rgba(0, 0, 0, 0.12));
  animation: fx-mention-in 140ms var(--aui-ease, ease);
}
@keyframes fx-mention-in { from { opacity: 0; transform: translateY(4px); } }
.fx-mention__option {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
  padding: 6px 8px;
  border-radius: 7px;
  font-size: 13px;
  color: var(--fx-mention-ink);
  cursor: pointer;
}
.fx-mention__option[data-active] { background: var(--fx-mention-hot); }
.fx-mention__code {
  flex: none;
  font-family: var(--aui-font-mono, ui-monospace, Menlo, Consolas, monospace);
  font-size: 12px;
  font-weight: 500;
}
.fx-mention__label { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.fx-mention__kind { flex: none; font-size: 11.5px; color: var(--fx-mention-muted); }
@media (prefers-reduced-motion: reduce) { .fx-mention__list { animation: none; } }
`

import { useEffect, useRef, type ReactNode } from 'react'
import { createPortal } from 'react-dom'

/*
 * Sheet – a panel that slides in over the right edge of the window with the details of whatever
 * was picked on the page (a ticket on the roadmap), so reading them neither leaves the page nor
 * reflows it. affectUI has none outside its App Shell's work area, which narrows the page it sits
 * beside; this is ours, to the same contract: one file, styles injected beside it, colours from
 * `--aui-*` tokens, dark mode by ancestor, reduced motion honoured.
 *
 * It does not take the focus when it opens: the page keeps it, so moving through a list with the
 * keyboard updates what the sheet shows. Escape or its × closes it.
 */

export type SheetProps = {
  /** Its accessible name, e.g. "Ticket details". */
  label: string
  /** The head's first line, e.g. a ticket's key. */
  title: ReactNode
  /** Beside the title, e.g. its type. */
  meta?: ReactNode
  onClose: () => void
  /** Pinned to the bottom, e.g. what can be done with it. */
  footer?: ReactNode
  children: ReactNode
}

export function Sheet({ label, title, meta, onClose, footer, children }: SheetProps) {
  const close = useRef(onClose)
  close.current = onClose
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      // A menu or an editor that handled its own Escape keeps the sheet open.
      if (e.key === 'Escape' && !e.defaultPrevented) close.current()
    }
    window.addEventListener('keydown', key)
    return () => window.removeEventListener('keydown', key)
  }, [])
  return createPortal(
    <aside className="fx-sheet" aria-label={label}>
      <style href="fx-sheet" precedence="default">
        {css}
      </style>
      <header className="fx-sheet__head">
        <div className="fx-sheet__title">
          {title}
          {meta && <span className="fx-sheet__meta">{meta}</span>}
        </div>
        <button type="button" className="fx-sheet__close" aria-label={`Close ${label.toLowerCase()}`} title="Close · Esc" onClick={onClose}>
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
            <path d="m4.5 4.5 7 7m0-7-7 7" />
          </svg>
        </button>
      </header>
      <div className="fx-sheet__body">{children}</div>
      {footer && <footer className="fx-sheet__foot">{footer}</footer>}
    </aside>,
    document.body,
  )
}

const css = /* css */ `
.fx-sheet {
  position: fixed;
  top: 12px;
  right: 12px;
  bottom: 12px;
  z-index: 60;
  display: flex;
  flex-direction: column;
  box-sizing: border-box;
  width: min(440px, calc(100vw - 24px));
  border-radius: calc(var(--aui-radius-lg, 12px) + 4px);
  background: var(--aui-overlay, #ffffff);
  box-shadow: var(--aui-shadow-popover, 0 0 0 1px rgba(0, 0, 0, 0.06), 0 18px 40px -12px rgba(0, 0, 0, 0.18));
  color: var(--aui-ink, #171717);
  font-size: 13px;
  line-height: 20px;
  animation: fx-sheet-in 200ms var(--aui-ease, cubic-bezier(0.22, 1, 0.36, 1));
}
:where(.dark, [data-theme='dark']) .fx-sheet {
  background: var(--aui-overlay, #19191b);
  color: var(--aui-ink, #ededed);
}
@keyframes fx-sheet-in { from { opacity: 0; transform: translateX(16px); } }
.fx-sheet *, .fx-sheet *::before, .fx-sheet *::after { box-sizing: border-box; }
.fx-sheet__head { display: flex; align-items: flex-start; gap: 12px; padding: 14px 12px 10px 16px; border-bottom: 1px solid var(--aui-border, #e6e6e8); }
.fx-sheet__title { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; flex: 1; min-width: 0; padding-top: 2px; font-size: 13px; font-weight: 600; }
.fx-sheet__meta { font-size: 12px; font-weight: 400; color: var(--aui-muted, #737373); }
.fx-sheet__close { display: grid; place-items: center; flex: none; width: 28px; height: 28px; margin: 0; padding: 0; border: 0; border-radius: 8px; background: none; color: var(--aui-muted, #737373); cursor: pointer; }
.fx-sheet__close:hover { background: var(--aui-subtle, #f4f4f5); color: var(--aui-ink, #171717); }
.fx-sheet__close:focus-visible { outline: 2px solid var(--aui-focus, rgba(0, 96, 226, 0.7)); outline-offset: 1px; }
.fx-sheet__close > svg { width: 16px; height: 16px; }
.fx-sheet__body { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; padding: 14px 16px 16px; scrollbar-width: thin; }
.fx-sheet__foot { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 12px 16px 14px; border-top: 1px solid var(--aui-border, #e6e6e8); }
@media (prefers-reduced-motion: reduce) { .fx-sheet { animation: none; } }
`

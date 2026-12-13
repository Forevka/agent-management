import type { TaskAccount } from '../../api'

/*
 * Which Claude account a task runs under (the orchestrator's `accounts`): a soft tag in the
 * account's hue, the way a project's colour marks its work, with a small key so it never reads as
 * a project. "· fallback" when the task runs under its project's fallback because the primary is
 * out. The hue comes from the same `--fx-hue-*` tokens as the projects (DESIGN.md's one
 * exception, extended to accounts at the owner's request), and text stays ink.
 */

const TONES = [
  'sky', 'blue', 'indigo', 'violet', 'pink', 'rose', 'orange', 'amber', 'lime', 'green', 'teal', 'slate',
]

export function AccountTag({
  account,
  compact,
}: {
  account: TaskAccount | null | undefined
  /** Without the word "fallback", for a tight card: the dashed edge still says it. */
  compact?: boolean
}) {
  if (!account) return null
  const color = TONES.includes(account.color) ? account.color : 'slate'
  const title =
    account.run === 'next'
      ? `No run yet: its first one signs in with the Claude account ${account.label}`
      : account.run === 'before'
        ? `Its last run came before Claude accounts, on the node's own login (${account.label})`
        : account.run === 'removed'
          ? 'Its last run used a Claude account that has been removed since'
          : account.fallback
            ? `Runs under ${account.label}, its project's fallback Claude account (the primary is out)`
            : `Runs under the Claude account ${account.label}`
  return (
    <>
      <style href="fx-account" precedence="default">
        {css}
      </style>
      <span
        className="fx-account"
        data-project={color}
        data-fallback={account.fallback || undefined}
        data-run={account.run}
        title={title}
        aria-label={title}
      >
        <svg className="fx-account__key" viewBox="0 0 16 16" aria-hidden="true">
          <circle cx="5" cy="8" r="2.75" />
          <path d="M7.75 8H14M11.5 8v2.5M13.5 8v1.75" />
        </svg>
        <span className="fx-account__label">{account.label}</span>
        {account.fallback && !compact ? <span className="fx-account__note">· fallback</span> : null}
      </span>
    </>
  )
}

const css = /* css */ `
.fx-account {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  max-width: 100%;
  padding: 0 7px 0 5px;
  border: 1px solid transparent;
  border-radius: 999px;
  background: var(--fx-project-soft, var(--aui-subtle, #f4f4f5));
  color: var(--aui-ink, #171717);
  font-size: 11.5px;
  font-weight: 500;
  line-height: 18px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.fx-account[data-fallback] {
  border-color: var(--fx-project, var(--aui-border-strong, #d4d4d4));
  border-style: dashed;
}
/* Not a run's account: none yet, one before accounts, or one removed since. */
.fx-account:is([data-run='next'], [data-run='before'], [data-run='removed']) .fx-account__label {
  color: var(--aui-muted, #737373);
}
.fx-account[data-run='removed'] .fx-account__label { font-style: italic; }
.fx-account__key {
  flex: none;
  width: 12px;
  height: 12px;
  fill: none;
  stroke: var(--fx-project, var(--aui-muted, #737373));
  stroke-width: 1.6;
  stroke-linecap: round;
}
.fx-account__label {
  overflow: hidden;
  text-overflow: ellipsis;
}
.fx-account__note {
  color: var(--aui-muted, #737373);
  font-weight: 400;
}
`

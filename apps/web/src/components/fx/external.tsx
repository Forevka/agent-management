import { useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Select } from '@/components/ui/select'
import { TextField } from '@/components/ui/text-field'
import { Row, Stack, Text } from '@/components/fx/layout'

/*
 * External – what an open task waits on outside the fleet, from someone who is not the owner
 * (`external.rs`): a teammate's code review, a business analyst, a tester, a reply.
 * `ExternalBadge` is the short label a board card carries ("On CR", "BA needed"), with whom and
 * what for on hover; `ExternalEditor` is the owner's own word for it. Ours, to the `fx/` contract:
 * library components only, so it needs no styles of its own.
 */

export type ExternalData = {
  kind: string
  label: string
  note: string
  /** `owner`, `orchestrator` or an agent's id; `null` when inferred. */
  by: string | null
  since: string
  inferred: boolean
}

export type ExternalKindData = { kind: string; label: string; hint: string }

/** Who said it waits, as a person reads it. */
export function externalSource(x: ExternalData): string {
  if (x.inferred) return 'inferred: a merge request is out and no agent is on it'
  if (x.by === 'owner') return 'set by you'
  if (x.by === 'orchestrator') return 'set by the orchestrator'
  return `set by ${x.by ?? 'an agent'}`
}

/** The label, with the note and who said so on hover. */
export function ExternalBadge({ external: x }: { external: ExternalData }) {
  return (
    <Badge tone="info" size="sm" title={x.note ? `${x.note}\n${externalSource(x)}` : externalSource(x)}>
      {x.label}
    </Badge>
  )
}

/**
 * The owner's word for what a task waits on: a kind from the server's list, and a line for whom
 * and what for. `onSave` reports whether it was saved, so the form stays open with the draft
 * when it was not.
 */
export function ExternalEditor({
  kinds,
  initial,
  onSave,
  onCancel,
}: {
  kinds: ExternalKindData[]
  initial?: { kind: string; note: string } | null
  onSave: (kind: string, note: string) => Promise<boolean>
  onCancel: () => void
}) {
  const [kind, setKind] = useState(initial?.kind ?? kinds[0]?.kind ?? 'cr')
  const [note, setNote] = useState(initial?.note ?? '')
  const [busy, setBusy] = useState(false)
  const hint = kinds.find((k) => k.kind === kind)?.hint
  // "Blocked" says nothing by itself: the note is what the team reads.
  const needsNote = kind === 'other' && !note.trim()
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        if (busy || needsNote) return
        setBusy(true)
        void onSave(kind, note).finally(() => setBusy(false))
      }}
    >
      <Stack gap="2">
        <Row gap="2" align="end">
          <Select
            label="Label"
            size="sm"
            value={kind}
            onChange={setKind}
            options={kinds.map((k) => ({ value: k.kind, label: k.label }))}
          />
          <div style={{ flexGrow: 1, minWidth: '12rem' }}>
            <TextField
              size="sm"
              label="Whom, and what for"
              placeholder="!940, Alice reviews"
              value={note}
              maxLength={300}
              onChange={(e) => setNote(e.currentTarget.value)}
            />
          </div>
        </Row>
        {hint && (
          <Text size="1" tone="muted">
            {hint[0].toUpperCase() + hint.slice(1)}.
          </Text>
        )}
        <Row gap="2">
          <Button type="submit" size="sm" loading={busy} disabled={needsNote}>
            Save
          </Button>
          <Button type="button" size="sm" variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        </Row>
      </Stack>
    </form>
  )
}

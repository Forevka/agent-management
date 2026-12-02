import { useState } from 'react'
import { Link } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent, CardFooter, CardHeader } from '@/components/ui/card'
import { EmptyState } from '@/components/ui/empty-state'
import { Select } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { TextArea } from '@/components/ui/text-area'
import { Page, PageHeader, Row, Section, Stack, Text } from '@/components/fx/layout'
import { ProjectTag } from '@/components/fx/project'
import { RefText } from '@/components/fx/refs'
import * as api from '../api'
import type { Triage as TriageT, TriageItem } from '../api'
import { ActionButton, ErrorNote, Loaded, When, useApi } from '../ui'

const PATH = '/api/triage'
const EVERY = ''

function ItemRow({ i }: { i: TriageItem }) {
  return (
    <Stack gap="1">
      <Row gap="2" align="start">
        <Link to={`/items/${i.id}`} className="fx-link">
          Q-{i.id}
        </Link>
        <Badge>{i.kind}</Badge>
        {i.project && <ProjectTag slug={i.project}>{i.project}</ProjectTag>}
        <When at={i.created_at} />
        {i.carded_at && <Badge tone="warning">with you</Badge>}
      </Row>
      <Text size="2" breakAll>
        <RefText text={i.summary} />
      </Text>
      {i.reason && (
        <Text size="1" tone="muted" breakAll>
          Why: {i.reason}
        </Text>
      )}
    </Stack>
  )
}

/// The owner's standing orders for one scope: what triage may settle without them.
function Orders({ d, reload }: { d: TriageT; reload: () => void }) {
  const [scope, setScope] = useState(EVERY)
  // Orders saved empty count as not written: triage follows the default then, so it is shown.
  const current = d.orders.find((o) => o.scope === scope && o.text.trim() !== '')
  const [text, setText] = useState<string | null>(null)
  const shown = text ?? current?.text ?? (scope === EVERY ? d.default_orders.replace(/^\[every project\] /, '') : '')
  return (
    <Card>
      <CardHeader
        title="Standing orders"
        description="What triage may settle without you, in your words. It follows the ones for every project and the request's own project's. Whatever they say, a reply in your name, the fleet's setup, starting work, a result handed to you and anything touching credentials stay yours."
      />
      <CardContent>
        <Stack gap="3">
          <Select
            label="For"
            size="sm"
            value={scope}
            onChange={(v) => {
              setScope(v)
              setText(null)
            }}
            options={[{ value: EVERY, label: 'Every project' }, ...d.projects.map((p) => ({ value: p, label: p }))]}
          />
          <TextArea
            label={current ? `Last changed by ${current.updated_by}` : 'Not written yet: triage follows the narrow default'}
            value={shown}
            onChange={(e) => setText(e.currentTarget.value)}
            minRows={5}
            maxLength={d.max_orders}
          />
        </Stack>
      </CardContent>
      <CardFooter>
        <ActionButton
          op="orders"
          path={PATH}
          body={{ scope, text: shown }}
          variant="primary"
          onDone={() => {
            setText(null)
            reload()
          }}
        >
          Save
        </ActionButton>
      </CardFooter>
    </Card>
  )
}

/// Triage: what of the agents' requests needs the owner. Its switch, the owner's standing orders,
/// what it holds now, its cards, and what it settled lately and why.
export default function Triage() {
  const state = useApi<TriageT>(PATH)
  const reload = () => void state.reload()
  const [error, setError] = useState<string | null>(null)

  return (
    <Page>
      <PageHeader
        title="Triage"
        description="Agents' plans, questions, permission prompts and drafts come here first. Triage settles what your standing orders cover, sends back what misses the brief, and puts the rest to you, on its own cards. Anything it has not decided in time is shown to you anyway."
      />
      {error && <ErrorNote>{error}</ErrorNote>}
      <Loaded state={state}>
        {(d) => (
          <Stack gap="4">
            <Card>
              <CardHeader
                title={d.enabled ? (d.runnable ? 'On' : 'On, but cannot run now') : 'Off'}
                description={
                  d.enabled
                    ? d.runnable
                      ? 'Agents’ requests go to triage first.'
                      : 'No node on this release can run it yet (usually right after a release): requests come straight to you until one can.'
                    : 'Every request comes straight to you, as before.'
                }
                action={
                  <Switch
                    size="sm"
                    checked={d.enabled}
                    aria-label="Triage on"
                    onChange={async (e) => {
                      setError(null)
                      try {
                        await api.act(PATH, 'switch', { on: e.currentTarget.checked })
                        reload()
                      } catch (err) {
                        setError(err instanceof Error ? err.message : String(err))
                      }
                    }}
                  />
                }
              />
              <CardFooter>
                <ActionButton
                  op="reset"
                  path={PATH}
                  confirm="Start triage on a fresh session? What it decided stays on the record."
                  onDone={reload}
                >
                  Fresh session
                </ActionButton>
              </CardFooter>
            </Card>

            <Orders d={d} reload={reload} />

            <Section title="Held now">
              {d.held.length === 0 ? (
                <EmptyState title="Nothing waiting" text="Requests triage holds show here until it decides them." />
              ) : (
                <Card>
                  <CardContent>
                    <Stack gap="3">
                      {d.held.map((i) => (
                        <ItemRow key={i.id} i={i} />
                      ))}
                    </Stack>
                  </CardContent>
                </Card>
              )}
            </Section>

            <Section title="Cards">
              {d.cards.length === 0 ? (
                <EmptyState title="No cards lately" text="When requests belong together, triage puts them to you on one card." />
              ) : (
                <Card>
                  <CardContent>
                    <Stack gap="3">
                      {d.cards.map((c) => (
                        <Stack key={c.id} gap="1">
                          <Row gap="2">
                            <Text size="2" weight="medium" mono>
                              C-{c.id}
                            </Text>
                            <ProjectTag slug={c.project}>{c.project}</ProjectTag>
                            <Badge tone={c.state === 'open' ? 'warning' : 'neutral'}>{c.state}</Badge>
                            <When at={c.created_at} />
                          </Row>
                          {c.text && (
                            <Text size="2" breakAll>
                              {c.text}
                            </Text>
                          )}
                          <Text size="1" tone="muted">
                            <RefText text={c.items.map((i) => `Q-${i}`).join(', ')} />
                            {c.chose ? ` · you chose: ${c.chose}` : ''}
                          </Text>
                        </Stack>
                      ))}
                    </Stack>
                  </CardContent>
                </Card>
              )}
            </Section>

            <Section title="Settled by triage">
              {d.settled.length === 0 ? (
                <EmptyState title="Nothing settled yet" text="What triage decides on your standing orders shows here, with why." />
              ) : (
                <Card>
                  <CardContent>
                    <Stack gap="3">
                      {d.settled.map((i) => (
                        <ItemRow key={i.id} i={i} />
                      ))}
                    </Stack>
                  </CardContent>
                </Card>
              )}
            </Section>
          </Stack>
        )}
      </Loaded>
    </Page>
  )
}

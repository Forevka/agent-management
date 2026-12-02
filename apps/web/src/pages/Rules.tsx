import { useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent, CardFooter, CardHeader } from '@/components/ui/card'
import { EmptyState } from '@/components/ui/empty-state'
import { Select } from '@/components/ui/select'
import { TextArea } from '@/components/ui/text-area'
import { Page, PageHeader, Row, Section, Stack, Text } from '@/components/fx/layout'
import { ProjectTag } from '@/components/fx/project'
import type { Rule, Rules as RulesT } from '../api'
import { ActionButton, Loaded, When, useApi } from '../ui'

const EVERY = ''

/// Who set a rule, in words.
function setBy(r: Rule): string {
  switch (r.added_by) {
    case 'owner':
      return 'you, here'
    case 'owner (via brain)':
      return 'the orchestrator, from your message'
    case 'owner (approved)':
      return "you, on the orchestrator's proposal"
    default:
      return r.added_by
  }
}

function RuleCard({ r, reload }: { r: Rule; reload: () => void }) {
  const gone = r.removed_at !== null
  return (
    <Card>
      <CardHeader
        title={r.text}
        action={
          <Row gap="2" justify="end">
            {r.project ? <ProjectTag slug={r.project}>{r.project}</ProjectTag> : <Badge>every project</Badge>}
            {gone && <Badge tone="neutral">removed</Badge>}
          </Row>
        }
      />
      <CardContent>
        <Stack gap="1">
          <Row gap="2">
            <Text size="1" tone="muted" mono>
              #{r.id}
            </Text>
            <Text size="1" tone="muted">
              set by {setBy(r)}
            </Text>
            <When at={r.created_at} />
            {gone && (
              <>
                <Text size="1" tone="muted">
                  · removed
                </Text>
                <When at={r.removed_at} />
              </>
            )}
          </Row>
          {r.source && (
            <Text size="1" tone="muted" breakAll>
              Your words: “{r.source}”
            </Text>
          )}
        </Stack>
      </CardContent>
      {!gone && (
        <CardFooter>
          <ActionButton
            op="remove"
            path="/api/rules"
            body={{ id: r.id }}
            variant="destructive"
            confirm={`Remove rule #${r.id}? Agents are no longer given it from their next start.`}
            onDone={reload}
          >
            Remove
          </ActionButton>
        </CardFooter>
      )}
    </Card>
  )
}

/// The owner's standing rules: how agents work all the time, for one project or every project.
/// Every agent session is given its project's rules and the fleet-wide ones in its instructions.
export default function Rules() {
  const state = useApi<RulesT>('/api/rules')
  const reload = () => void state.reload()
  const [project, setProject] = useState(EVERY)
  const [text, setText] = useState('')

  return (
    <Page>
      <PageHeader
        title="Rules"
        description="How you want agents to work, all the time. Every agent session of the project (or of every project) is given these in its instructions, from its next start. A habit is for work on a schedule; a rule is how the work is done."
      />
      <Loaded state={state}>
        {(d) => {
          const live = d.rules.filter((r) => r.removed_at === null)
          const removed = d.rules.filter((r) => r.removed_at !== null)
          return (
            <Stack gap="4">
              <Card>
                <CardHeader title="Add a rule" description="Say it the way an agent should read it." />
                <CardContent>
                  <Stack gap="3">
                    <Select
                      label="For"
                      size="sm"
                      value={project}
                      onChange={setProject}
                      options={[
                        { value: EVERY, label: 'Every project' },
                        ...d.projects.map((p) => ({ value: p, label: p })),
                      ]}
                    />
                    <TextArea
                      label="Rule"
                      value={text}
                      onChange={(e) => setText(e.currentTarget.value)}
                      minRows={2}
                      maxLength={d.max_text}
                      placeholder="Always resolve the MR threads you finished, with a line on what you changed."
                    />
                  </Stack>
                </CardContent>
                <CardFooter>
                  <ActionButton
                    op="add"
                    path="/api/rules"
                    body={{ project: project === EVERY ? null : project, text }}
                    variant="primary"
                    disabled={!text.trim()}
                    onDone={() => {
                      setText('')
                      reload()
                    }}
                  >
                    Add rule
                  </ActionButton>
                </CardFooter>
              </Card>

              {live.length === 0 ? (
                <EmptyState
                  title="No rules yet"
                  text="Tell the orchestrator how you want something done (“always …”), or add one here."
                />
              ) : (
                <Stack gap="3">
                  {live.map((r) => (
                    <RuleCard key={r.id} r={r} reload={reload} />
                  ))}
                </Stack>
              )}

              {removed.length > 0 && (
                <Section title="Removed lately">
                  <Stack gap="3">
                    {removed.map((r) => (
                      <RuleCard key={r.id} r={r} reload={reload} />
                    ))}
                  </Stack>
                </Section>
              )}
            </Stack>
          )
        }}
      </Loaded>
    </Page>
  )
}

import { useState } from 'react'
import { Link } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Select } from '@/components/ui/select'
import { TextField } from '@/components/ui/text-field'
import { Page, PageHeader, Row, Stack, Text } from '@/components/fx/layout'
import { Table } from '@/components/fx/table'
import * as api from '../api'
import type { Agents as AgentsT } from '../api'
import { Loaded, useApi } from '../ui'

/// One agent's model and effort. Kept as its own component so each row holds its own draft
/// state and saving one does not disturb the others.
function RunsWith({
  agent,
  efforts,
  defaultModel,
  suggested,
  onSaved,
}: {
  agent: AgentsT['agents'][number]
  efforts: string[]
  defaultModel: string
  suggested: string[]
  onSaved: () => void
}) {
  const [model, setModel] = useState(agent.model ?? '')
  const [effort, setEffort] = useState(agent.effort ?? '')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const save = async () => {
    setBusy(true)
    setError(null)
    try {
      await api.act('/api/agents', 'settings', { agent: agent.id, model, effort })
      onSaved()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Stack gap="1">
      <Row gap="2" align="end">
        <div style={{ width: '11rem' }}>
          <TextField
            size="sm"
            value={model}
            placeholder={defaultModel}
            list={`models-${agent.id}`}
            aria-label={`Model for ${agent.name}`}
            onChange={(e) => setModel(e.currentTarget.value)}
          />
          <datalist id={`models-${agent.id}`}>
            {suggested.map((m) => (
              <option key={m} value={m} />
            ))}
          </datalist>
        </div>
        <div style={{ width: '9.5rem' }}>
          <Select
            size="sm"
            aria-label={`Effort for ${agent.name}`}
            value={effort || 'default'}
            onChange={(v) => setEffort(v === 'default' ? '' : v)}
            options={[
              { value: 'default', label: 'default effort' },
              ...efforts.map((e) => ({ value: e, label: e })),
            ]}
          />
        </div>
        <Button size="sm" variant="secondary" onClick={() => void save()} loading={busy}>
          Save
        </Button>
      </Row>
      {error && (
        <Text size="1" tone="danger">
          {error}
        </Text>
      )}
    </Stack>
  )
}

/// The agents and what each runs with, shared by this page and a project's own Agents
/// (`/projects/<slug>/agents`), which passes `project` to show only the ones bound to it.
export function AgentTable({
  data: d,
  loading,
  onSaved,
  project,
}: {
  data: AgentsT
  loading?: boolean
  onSaved: () => void
  project?: string
}) {
  const rows = project === undefined ? d.agents : d.agents.filter((a) => a.project === project)
  return (
    <Table
      rows={rows}
      rowKey={(a) => a.id}
      loading={loading}
      empty={project === undefined ? 'No agent yet' : 'No agent works on this project yet'}
      columns={[
        {
          key: 'agent',
          header: 'Agent',
          cell: (a) => (
            <Stack gap="1">
              <Text weight="medium">{a.name}</Text>
              <Text size="1" tone="muted" mono>
                {a.id}
              </Text>
            </Stack>
          ),
        },
        { key: 'role', header: 'Role', cell: (a) => <Badge>{a.role}</Badge> },
        // In a project's own list every row is that project.
        ...(project === undefined
          ? [
              {
                key: 'project',
                header: 'Project',
                secondary: true,
                cell: (a: AgentsT['agents'][number]) =>
                  a.project ? (
                    <Link to={`/projects/${a.project}`} className="fx-link">
                      {a.project}
                    </Link>
                  ) : (
                    <Text size="1" tone="muted">
                      any
                    </Text>
                  ),
              },
            ]
          : []),
        {
          key: 'runs',
          header: 'Runs with',
          width: '28rem',
          cell: (a) => (
            <RunsWith
              agent={a}
              efforts={d.efforts}
              defaultModel={d.default_model}
              suggested={d.suggested_models}
              onSaved={onSaved}
            />
          ),
        },
      ]}
    />
  )
}

export default function Agents() {
  const state = useApi<AgentsT>('/api/agents')

  return (
    <Page>
      <PageHeader title="Agents" description="Who the fleet can put on a task, and what each one runs with." />
      <Loaded state={state}>
        {(d) => <AgentTable data={d} loading={state.loading} onSaved={() => void state.reload()} />}
      </Loaded>
    </Page>
  )
}

import { useState } from 'react'
import { Link, useSearchParams } from 'react-router-dom'
import type { IconSvgElement } from '@hugeicons/react'
import {
  BrainCircuitIcon,
  Calendar01Icon,
  GitBranchIcon,
  GithubIcon,
  GitlabIcon,
  GoogleIcon,
  McpServerIcon,
  SlackIcon,
  TelegramIcon,
  Ticket01Icon,
} from '@hugeicons/core-free-icons'
import { Icon, SearchField, Tabs } from '@/components/ui/app-shell'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { EmptyState } from '@/components/ui/empty-state'
import { TextField } from '@/components/ui/text-field'
import { Page, PageHeader, Row, Stack, Text } from '@/components/fx/layout'
import { Note } from '@/components/fx/note'
import { ProjectColorPicker, ProjectTag } from '@/components/fx/project'
import { AccountTag } from '@/components/fx/account'
import { Select } from '@/components/ui/select'
import * as api from '../api'
import type { Integration, Integrations as IntegrationsT } from '../api'
import { Loaded, When, useApi } from '../ui'

/*
 * Integrations – every third-party access the fleet has, in the layout of affectUI's Integrations
 * screen: a bar with the categories and a search that stays at the top while the list scrolls,
 * then a section per category with the integrations in two columns. A row says what the service
 * is, how it stands now and what it is connected as; "Manage" opens its credential below it.
 *
 * Credentials are write-only: the page shows which keys are set, never a value, and a value typed
 * here is sent once and forgotten. Telegram and Hindsight are set in deploy/.env and only shown.
 */

const PATH = '/api/integrations'

const CATEGORIES: { tab: string; id: string; title: string }[] = [
  { tab: 'Claude', id: 'claude', title: 'Claude accounts' },
  { tab: 'Messaging', id: 'messaging', title: 'Messaging' },
  { tab: 'Trackers', id: 'trackers', title: 'Trackers' },
  { tab: 'Calendar', id: 'calendar', title: 'Calendar' },
  { tab: 'Code', id: 'code', title: 'Code' },
  { tab: 'Memory', id: 'memory', title: 'Memory' },
  { tab: 'MCP', id: 'mcp', title: 'MCP servers' },
]

const STATE: Record<string, { label: string; tone: 'neutral' | 'info' | 'success' | 'warning' | 'danger' }> = {
  connected: { label: 'connected', tone: 'success' },
  // Started; only a source that reports its connection says more.
  running: { label: 'running', tone: 'info' },
  ok: { label: 'working', tone: 'success' },
  idle: { label: 'not used yet', tone: 'neutral' },
  starting: { label: 'starting', tone: 'info' },
  unused: { label: 'no project uses it', tone: 'neutral' },
  off: { label: 'off', tone: 'neutral' },
  not_configured: { label: 'not set up', tone: 'neutral' },
  disconnected: { label: 'disconnected', tone: 'warning' },
  stopped: { label: 'stopped', tone: 'danger' },
  error: { label: 'failing', tone: 'danger' },
}

function iconOf(i: Integration): IconSvgElement {
  switch (i.kind) {
    case 'slack':
      return SlackIcon
    case 'gchat':
      return GoogleIcon
    case 'gcal':
      return Calendar01Icon
    case 'telegram':
      return TelegramIcon
    case 'jira':
      return Ticket01Icon
    case 'hindsight':
      return BrainCircuitIcon
    case 'mcp':
      return McpServerIcon
    case 'repo':
      return i.description.includes('github.com') ? GithubIcon : i.description.includes('gitlab') ? GitlabIcon : GitBranchIcon
    default:
      return GitBranchIcon
  }
}

export default function Integrations() {
  const [params, setParams] = useSearchParams()
  const tab = params.get('category') ?? 'All'
  const q = params.get('q') ?? ''
  const open = params.get('open')
  const state = useApi<IntegrationsT>(PATH, 20_000, { keepPrevious: true })

  const set = (key: string, value: string | null) => {
    const next = new URLSearchParams(params)
    if (value) next.set(key, value)
    else next.delete(key)
    setParams(next, { replace: true })
  }

  return (
    <Page>
      <style href="fx-integrations" precedence="default">
        {css}
      </style>
      <PageHeader
        title="Integrations"
        description="Every third-party access the fleet has: what each is connected as, whether it works right now, and its credential, which you set here and never see again."
      />
      {/* Stays at the top while the list scrolls away under it. */}
      <div className="fx-int-bar">
        <Tabs
          items={['All', ...CATEGORIES.map((c) => c.tab)]}
          value={tab}
          onChange={(v) => set('category', v === 'All' ? null : v)}
        />
        <SearchField placeholder="Search integrations" width={240} value={q} onChange={(v) => set('q', v || null)} />
      </div>
      <Loaded state={state}>
        {(d) => {
          const words = q.trim().toLowerCase()
          const keep = (i: Integration) =>
            !words ||
            `${i.name} ${i.description} ${i.folder ?? ''} ${(i.meta.projects ?? []).map((p) => `${p.slug} ${p.key}`).join(' ')}`
              .toLowerCase()
              .includes(words)
          const sections = CATEGORIES.filter((c) => c.id !== 'claude' && (tab === 'All' || c.tab === tab))
            .map((c) => ({ ...c, items: d.integrations.filter((i) => i.category === c.id && keep(i)) }))
            .filter((s) => s.items.length > 0)
          const claude = (tab === 'All' || tab === 'Claude') && (!words || 'claude account subscription token api key'.includes(words))
          if (sections.length === 0 && !claude) {
            return <EmptyState title="No integration matches" text="Try another name, or another category." />
          }
          return (
            <Stack gap="6">
              {claude && <ClaudeAccounts open={open} set={set} />}
              {sections.map((s) => (
                <section key={s.id} className="fx-int-section">
                  <h2 className="fx-int-section__title">{s.title}</h2>
                  <div className="fx-int-grid">
                    {s.items.map((i) => (
                      <IntegrationRow
                        key={i.id}
                        i={i}
                        open={open === i.id}
                        onToggle={() => set('open', open === i.id ? null : i.id)}
                        reload={() => void state.reload()}
                      />
                    ))}
                  </div>
                </section>
              ))}
            </Stack>
          )
        }}
      </Loaded>
    </Page>
  )
}

/*
 * Claude accounts (the orchestrator's `accounts`): the subscriptions a project's work may run
 * under. Personal is each node's own login; another is a `claude setup-token` token or an API key,
 * set here once and never shown again. A project picks its primary and fallback on its settings
 * page. Owner only: the orchestrator cannot add, change or read one.
 */
const ACCOUNTS = '/api/accounts'

function accountState(a: api.ClaudeAccount): { label: string; tone: 'neutral' | 'info' | 'success' | 'warning' | 'danger' } {
  if (a.state === 'disabled') return { label: 'disabled', tone: 'neutral' }
  if (a.state === 'failing') return { label: 'refused', tone: 'danger' }
  if (a.limited_until) return { label: a.limited_why === 'credit' ? 'out of credit' : 'out of usage', tone: 'warning' }
  if (a.kind === 'personal') return { label: "nodes' own login", tone: 'success' }
  return { label: 'ready', tone: 'success' }
}

function ClaudeAccounts({ open, set }: { open: string | null; set: (key: string, value: string | null) => void }) {
  const state = useApi<api.ClaudeAccounts>(ACCOUNTS, 20_000, { keepPrevious: true })
  const [adding, setAdding] = useState(false)
  return (
    <section className="fx-int-section">
      <Row gap="3" justify="between">
        <h2 className="fx-int-section__title">Claude accounts</h2>
        <Button size="sm" variant={adding ? 'secondary' : 'primary'} onClick={() => setAdding(!adding)}>
          {adding ? 'Cancel' : 'Add an account'}
        </Button>
      </Row>
      <Text size="1" tone="muted">
        The subscriptions a project's work may run under: a project picks a primary and a fallback on its settings page,
        and its work switches between them as their limits come and go. The orchestrator, triage and the secretary always
        use each node's own login.
      </Text>
      {adding && (
        <AddAccount
          done={() => {
            setAdding(false)
            void state.reload()
          }}
        />
      )}
      <Loaded state={state}>
        {(d) => (
          <div className="fx-int-grid">
            {d.accounts.map((a) => {
              const s = accountState(a)
              const key = `account-${a.id}`
              const uses = [
                ...a.primary_of.map((p) => `${p} (primary)`),
                ...a.fallback_of.map((p) => `${p} (fallback)`),
              ]
              return (
                <div key={a.id} className="fx-int-row" data-open={open === key || undefined}>
                  <div className="fx-int-row__main">
                    <span className="fx-int-logo" aria-hidden="true">
                      <Icon icon={BrainCircuitIcon} size={18} />
                    </span>
                    <span className="fx-int-row__text">
                      <span className="fx-int-row__name">
                        <AccountTag account={{ name: a.name, label: a.label, color: a.color, fallback: false }} />
                      </span>
                      <span className="fx-int-row__desc">
                        {a.kind === 'personal'
                          ? "Each node's own claude login"
                          : `${a.kind === 'api_key' ? 'API key' : 'Subscription token'} · ${uses.length ? uses.join(', ') : 'no project uses it'}`}
                      </span>
                      <Row gap="2">
                        <Badge tone={s.tone} dot>
                          {s.label}
                        </Badge>
                        {a.limited_until && (
                          <Text size="1" tone="muted">
                            until <When at={a.limited_until} />
                          </Text>
                        )}
                        {a.five_hour != null && (
                          <Text size="1" tone="muted">
                            5h {Math.round(a.five_hour * 100)}%{a.seven_day != null ? ` · week ${Math.round(a.seven_day * 100)}%` : ''}
                          </Text>
                        )}
                      </Row>
                    </span>
                    <Button
                      size="sm"
                      variant="secondary"
                      aria-expanded={open === key}
                      onClick={() => set('open', open === key ? null : key)}
                    >
                      Manage
                    </Button>
                  </div>
                  {open === key && <ManageAccount a={a} reload={() => void state.reload()} />}
                </div>
              )
            })}
          </div>
        )}
      </Loaded>
    </section>
  )
}

function AddAccount({ done }: { done: () => void }) {
  const [kind, setKind] = useState<'token' | 'api_key'>('token')
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState<string | null>(null)
  return (
    <form
      className="fx-int-manage"
      onSubmit={(e) => {
        e.preventDefault()
        const f = new FormData(e.currentTarget)
        setBusy(true)
        setFailed(null)
        api
          .act(ACCOUNTS, 'create', {
            name: f.get('name'),
            kind,
            secret: f.get('secret'),
            label: f.get('label'),
          })
          .then(done, (err) => setFailed(err instanceof Error ? err.message : String(err)))
          .finally(() => setBusy(false))
      }}
    >
      <Row gap="3" align="end">
        <div style={{ width: '12rem' }}>
          <TextField name="name" label="Name" placeholder="Work" size="sm" required />
        </div>
        <div style={{ width: '12rem' }}>
          <Select
            size="sm"
            label="Kind"
            value={kind}
            onChange={(v) => setKind(v === 'api_key' ? 'api_key' : 'token')}
            options={[
              { value: 'token', label: 'Subscription token', description: 'From claude setup-token' },
              { value: 'api_key', label: 'API key', description: 'sk-ant-…, billed per use' },
            ]}
          />
        </div>
        <div style={{ width: '10rem' }}>
          <TextField name="label" label="Label" placeholder="On cards" size="sm" optional />
        </div>
      </Row>
      <TextField
        name="secret"
        label={kind === 'api_key' ? 'API key' : 'Token'}
        type="password"
        autoComplete="off"
        size="sm"
        required
        hint="Sent once, kept sealed, never shown again. Run claude setup-token signed in to that subscription to get a token."
      />
      {failed && (
        <Text size="1" tone="danger">
          {failed}
        </Text>
      )}
      <Row>
        <Button type="submit" size="sm" loading={busy}>
          Add
        </Button>
      </Row>
    </form>
  )
}

function ManageAccount({ a, reload }: { a: api.ClaudeAccount; reload: () => void }) {
  const [busy, setBusy] = useState<string | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const [test, setTest] = useState<{ result: string; detail?: string; node?: string; source?: string | null } | null>(null)
  const run = async (key: string, f: () => Promise<unknown>) => {
    setBusy(key)
    setFailed(null)
    try {
      await f()
      reload()
    } catch (e) {
      setFailed(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(null)
    }
  }
  const update = (body: Record<string, unknown>) => api.act(ACCOUNTS, 'update', { id: a.id, ...body })
  return (
    <div className="fx-int-manage">
      {a.last_error && a.state === 'failing' && <Note tone="danger">{a.last_error}</Note>}
      <ProjectColorPicker
        name={`account-color-${a.id}`}
        key={a.color}
        value={a.color}
        busy={busy === 'color'}
        onPick={(color) => void run('color', () => update({ color }))}
      />
      <form
        onSubmit={(e) => {
          e.preventDefault()
          const f = new FormData(e.currentTarget)
          void run('save', () =>
            update({
              label: f.get('label'),
              // Personal's windows are the fleet's own roadmap settings, not the account's.
              ...(a.kind !== 'personal'
                ? { sessions: f.get('sessions'), window_minutes: Number(f.get('window_minutes') || 0) }
                : {}),
              ...(a.kind !== 'personal' && String(f.get('secret') ?? '').trim()
                ? { secret: f.get('secret') }
                : {}),
            }),
          )
        }}
      >
        <Stack gap="2">
          <Row gap="3" align="end">
            <div style={{ width: '10rem' }}>
              <TextField name="label" label="Label" defaultValue={a.label} size="sm" />
            </div>
            {/* Personal plans in the fleet's own windows (FLEET_ROADMAP_SESSIONS): fields here
                would be ignored, so there are none. */}
            {a.kind !== 'personal' && (
              <>
                <div style={{ width: '12rem' }}>
                  <TextField
                    name="sessions"
                    label="Roadmap windows"
                    placeholder="07:00,12:00,17:00"
                    defaultValue={a.sessions ?? ''}
                    size="sm"
                    optional
                  />
                </div>
                <div style={{ width: '8rem' }}>
                  <TextField
                    name="window_minutes"
                    label="Minutes each"
                    placeholder="300"
                    defaultValue={a.window_minutes ? String(a.window_minutes) : ''}
                    size="sm"
                    optional
                  />
                </div>
              </>
            )}
          </Row>
          {a.kind !== 'personal' && (
            <TextField
              name="secret"
              label={a.kind === 'api_key' ? 'Replace the API key' : 'Replace the token'}
              type="password"
              autoComplete="off"
              size="sm"
              optional
            />
          )}
          <Row gap="2">
            <Button type="submit" size="sm" variant="secondary" loading={busy === 'save'}>
              Save
            </Button>
            {a.kind !== 'personal' && (
              <>
                <Button
                  size="sm"
                  variant="secondary"
                  loading={busy === 'test'}
                  onClick={() =>
                    void run('test', async () => setTest(await api.act(ACCOUNTS, 'test', { id: a.id })))
                  }
                >
                  Test
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  loading={busy === 'state'}
                  onClick={() => void run('state', () => update({ disabled: a.state !== 'disabled' }))}
                >
                  {a.state === 'disabled' ? 'Enable' : 'Disable'}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  loading={busy === 'delete'}
                  onClick={() => void run('delete', () => api.act(ACCOUNTS, 'delete', { id: a.id }))}
                >
                  Remove
                </Button>
              </>
            )}
          </Row>
        </Stack>
      </form>
      {test && (
        <Note tone={test.result === 'ok' ? 'success' : 'danger'}>
          {test.result === 'ok' ? 'It works' : 'It failed'}
          {test.node ? ` on ${test.node}` : ''}
          {test.source ? ` (signed in with ${test.source})` : ''}
          {test.detail ? `: ${test.detail}` : ''}
        </Note>
      )}
      {failed && (
        <Text size="1" tone="danger">
          {failed}
        </Text>
      )}
    </div>
  )
}

function IntegrationRow({
  i,
  open,
  onToggle,
  reload,
}: {
  i: Integration
  open: boolean
  onToggle: () => void
  reload: () => void
}) {
  const s = STATE[i.status.state] ?? { label: i.status.state, tone: 'neutral' as const }
  const link = i.meta.link
  return (
    <div className="fx-int-row" data-open={open || undefined}>
      <div className="fx-int-row__main">
        <span className="fx-int-logo" aria-hidden="true">
          <Icon icon={iconOf(i)} size={18} />
        </span>
        <span className="fx-int-row__text">
          <span className="fx-int-row__name">{i.name}</span>
          <span className="fx-int-row__desc" title={i.description}>
            {i.description}
          </span>
          <Row gap="2">
            <Badge tone={s.tone} dot>
              {s.label}
            </Badge>
            <Summary i={i} />
          </Row>
        </span>
        {i.editable ? (
          <Button size="sm" variant={i.configured ? 'secondary' : 'primary'} aria-expanded={open} onClick={onToggle}>
            {i.configured ? 'Manage' : 'Set up'}
          </Button>
        ) : link ? (
          <Link to={link} className="fx-link">
            <Text size="1">Open</Text>
          </Link>
        ) : null}
      </div>
      {open && i.editable && <Manage i={i} reload={reload} />}
    </div>
  )
}

/** One line of what it is connected as, or why it is not working. */
function Summary({ i }: { i: Integration }) {
  const m = i.meta
  if (i.bound) {
    return (
      <Text size="1" tone="warning">
        Its folder is handed to a project's agents, so it is managed on the Secrets page.
      </Text>
    )
  }
  if (i.status.detail && ['error', 'stopped', 'disconnected'].includes(i.status.state)) {
    return (
      <Text size="1" tone="danger" breakAll>
        {i.status.detail}
      </Text>
    )
  }
  const parts: React.ReactNode[] = []
  if (m.account) parts.push(`as ${m.account}`)
  if (m.mode) parts.push(m.mode)
  if (m.last_message) parts.push(<span key="lm">last message <When at={m.last_message} /></span>)
  if (m.last_read) parts.push(<span key="lr">read <When at={m.last_read} /></span>)
  if (typeof m.installed === 'number' && typeof m.nodes === 'number') parts.push(`installed on ${m.installed} of ${m.nodes} nodes`)
  if (parts.length === 0) return null
  return (
    <Text size="1" tone="muted">
      {parts.map((p, k) => (
        <span key={k}>
          {k > 0 ? ' · ' : ''}
          {p}
        </span>
      ))}
    </Text>
  )
}

function Manage({ i, reload }: { i: Integration; reload: () => void }) {
  const [test, setTest] = useState<{ ok: boolean; detail: string } | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const run = async (key: string, f: () => Promise<unknown>) => {
    setBusy(key)
    setFailed(null)
    try {
      await f()
    } catch (e) {
      setFailed(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(null)
    }
  }
  return (
    <div className="fx-int-manage">
      {i.meta.projects && i.meta.projects.length > 0 && (
        <Row gap="2">
          <Text size="1" tone="muted">
            Used by
          </Text>
          {i.meta.projects.map((p) => (
            <ProjectTag key={p.slug} slug={p.slug}>
              {p.name} · {p.key}
            </ProjectTag>
          ))}
        </Row>
      )}
      <Text size="1" tone="muted">
        Kept in the secret folder <code>{i.folder}</code>. A value is sent once and never shown again.
      </Text>
      <Stack gap="2">
        {i.keys.map((k) => (
          <KeyField key={k.key} i={i} k={k} busy={busy} run={run} reload={reload} />
        ))}
      </Stack>
      <Row gap="2">
        <Button
          size="sm"
          variant="secondary"
          loading={busy === 'test'}
          disabled={!i.configured}
          onClick={() =>
            void run('test', async () => {
              setTest(await api.act<{ ok: boolean; detail: string }>(PATH, 'test', { id: i.id }))
            })
          }
        >
          Test
        </Button>
        {!i.configured && (
          <Text size="1" tone="muted">
            Set the keys marked required first.
          </Text>
        )}
      </Row>
      {failed && <Note tone="danger">{failed}</Note>}
      {test && (
        <Note tone={test.ok ? 'success' : 'danger'} title={test.ok ? 'It works' : 'It does not work'}>
          {test.detail}
        </Note>
      )}
    </div>
  )
}

function KeyField({
  i,
  k,
  busy,
  run,
  reload,
}: {
  i: Integration
  k: Integration['keys'][number]
  busy: string | null
  run: (key: string, f: () => Promise<unknown>) => Promise<void>
  reload: () => void
}) {
  const [value, setValue] = useState('')
  const [error, setError] = useState<string | null>(null)
  const save = () =>
    run(`set:${k.key}`, async () => {
      try {
        await api.act(PATH, 'set', { id: i.id, key: k.key, value })
        setValue('')
        setError(null)
        reload()
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e))
      }
    })
  return (
    <form
      className="fx-int-key"
      onSubmit={(e) => {
        e.preventDefault()
        if (value.trim()) void save()
      }}
    >
      <div className="fx-int-key__field">
        <TextField
          size="sm"
          type="password"
          autoComplete="new-password"
          label={
            <Row gap="2">
              <code>{k.key}</code>
              <Badge tone={k.set ? 'success' : k.required ? 'warning' : 'neutral'}>
                {k.set ? 'set' : k.required ? 'required' : 'optional'}
              </Badge>
            </Row>
          }
          placeholder={k.set ? 'Type a new value to replace it' : 'Paste the value'}
          value={value}
          error={error ?? undefined}
          onChange={(e) => setValue(e.target.value)}
        />
      </div>
      <Button type="submit" size="sm" disabled={!value.trim()} loading={busy === `set:${k.key}`}>
        Save
      </Button>
      {k.set && (
        <Button
          type="button"
          size="sm"
          variant="ghost"
          loading={busy === `unset:${k.key}`}
          onClick={() => {
            if (!window.confirm(`Remove ${k.key}? ${i.name} stops working until it is set again.`)) return
            void run(`unset:${k.key}`, async () => {
              await api.act(PATH, 'unset', { id: i.id, key: k.key })
              reload()
            })
          }}
        >
          Remove
        </Button>
      )}
    </form>
  )
}

const css = /* css */ `
.fx-int-bar {
  position: sticky;
  top: 0;
  z-index: 5;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin: 0 -16px 8px;
  padding: 12px 16px;
  /* The shell's own panel colour, so the bar is the page and not a box on it. */
  background: var(--panel, var(--aui-surface, #ffffff));
}
/* A soft fade under the bar, so rows dissolve instead of being cut by a line. */
.fx-int-bar::after {
  content: "";
  position: absolute;
  left: 0;
  right: 0;
  top: 100%;
  height: 24px;
  background: linear-gradient(to bottom, var(--panel, var(--aui-surface, #ffffff)), transparent);
  pointer-events: none;
}
.fx-int-section__title {
  margin: 0 0 10px;
  font-size: 15px;
  line-height: 20px;
  font-weight: 500;
  color: var(--aui-ink, #171717);
}
.fx-int-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  column-gap: 32px;
}
@media (max-width: 720px) {
  .fx-int-grid { grid-template-columns: minmax(0, 1fr); }
}
.fx-int-row {
  border-bottom: 1px solid var(--aui-border, #e5e5e5);
  min-width: 0;
}
/* An open row takes the whole width, so its credential has room. */
.fx-int-row[data-open] {
  grid-column: 1 / -1;
}
.fx-int-row__main {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px 0;
  min-width: 0;
}
.fx-int-logo {
  display: grid;
  place-items: center;
  flex: none;
  width: 34px;
  height: 34px;
  border-radius: var(--aui-radius-sm, 8px);
  background: var(--aui-subtle, #f4f4f5);
  color: var(--aui-ink, #171717);
  box-shadow: inset 0 0 0 1px var(--aui-border, #e5e5e5);
}
.fx-int-row__text {
  display: flex;
  flex-direction: column;
  gap: 3px;
  flex: 1;
  min-width: 0;
}
.fx-int-row__name {
  font-size: 14px;
  font-weight: 500;
  color: var(--aui-ink, #171717);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.fx-int-row__desc {
  font-size: 12.5px;
  color: var(--aui-muted, #737373);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.fx-int-manage {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 4px 0 16px 46px;
}
.fx-int-key {
  display: flex;
  align-items: flex-end;
  flex-wrap: wrap;
  gap: 8px;
}
.fx-int-key__field {
  flex: 1;
  min-width: 14rem;
}
.fx-int-manage code {
  font-family: var(--aui-font-mono, ui-monospace, monospace);
  font-size: 12px;
}
`
